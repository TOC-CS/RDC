import { createHash } from "node:crypto";
import { lstat, readFile, stat } from "node:fs/promises";
import path from "node:path";

const FIXED_INPUTS = [
  "build.mjs",
  "build-provenance.mjs",
  "verify-build.mjs",
  "package.json",
  "package-lock.json",
  "src/app.js",
  "src/index.html",
  "src/styles.css",
  "../assets/rdc-icon-192.png"
];
const OUTPUT_PATHS = [
  "preview.html",
  "THIRD_PARTY_NOTICES.txt",
  "preview-metafile.json"
];
const SHARED_LOGO = "../assets/rdc-icon-192.png";
const GENERATED_INPUTS = new Set([...OUTPUT_PATHS, "preview-build.json"]);
const VERSION = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;

function fail(message) {
  throw new Error(message);
}

function compareCodePoints(a, b) {
  const left = Array.from(a);
  const right = Array.from(b);
  const length = Math.min(left.length, right.length);
  for (let i = 0; i < length; i += 1) {
    const difference = left[i].codePointAt(0) - right[i].codePointAt(0);
    if (difference !== 0) return difference;
  }
  return left.length - right.length;
}

function isRecord(value) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return false;
  const prototype = Object.getPrototypeOf(value);
  return prototype === Object.prototype || prototype === null;
}

function hasExactKeys(value, keys) {
  const actual = Object.keys(value);
  if (actual.length !== keys.length) return false;
  const expected = new Set(keys);
  return actual.every((key) => expected.has(key));
}

function validBytes(value) {
  return Number.isSafeInteger(value) && value >= 0;
}

function validHash(value) {
  return typeof value === "string" && /^[0-9a-f]{64}$/.test(value);
}

function isPortablePath(value, allowSharedLogo = false) {
  if (typeof value !== "string" || value.length === 0) return false;
  if (allowSharedLogo && value === SHARED_LOGO) return true;
  if (value.includes("\\") || /[\0-\x1f]/.test(value)) return false;
  for (const segment of value.split("/")) {
    if (
      segment === "" ||
      segment === "." ||
      segment === ".." ||
      segment.includes(":")
    ) {
      return false;
    }
  }
  return true;
}

function hasNodeModulesSegment(value) {
  return value.split("/").includes("node_modules");
}

function packageNameForRoot(root) {
  const parts = root.split("/");
  const index = parts.lastIndexOf("node_modules");
  if (index < 0) return null;
  const tail = parts.slice(index + 1);
  if (tail.length === 1 && !tail[0].startsWith("@")) return tail[0];
  if (
    tail.length === 2 &&
    tail[0].startsWith("@") &&
    tail[0].length > 1 &&
    !tail[1].startsWith("@")
  ) {
    return `${tail[0]}/${tail[1]}`;
  }
  return null;
}

export function stableJson(value) {
  const keys = new Set();
  const seen = new Set();

  function collect(current) {
    if (current === null || typeof current !== "object" || seen.has(current)) return;
    seen.add(current);
    if (Array.isArray(current)) {
      for (const item of current) collect(item);
      return;
    }
    for (const key of Object.keys(current)) {
      keys.add(key);
      collect(current[key]);
    }
  }

  collect(value);
  const propertyList = [...keys].sort(compareCodePoints);
  return JSON.stringify(value, propertyList, 2) + "\n";
}

export function packageRootForInput(input) {
  if (!isPortablePath(input, true)) fail("invalid portable input path");
  if (input === SHARED_LOGO) return null;

  const parts = input.split("/");
  const index = parts.lastIndexOf("node_modules");
  if (index < 0) return null;

  const tail = parts.slice(index + 1);
  if (tail.length === 0) return null;
  if (tail[0].startsWith("@")) {
    if (tail.length < 2) return null;
    return parts.slice(0, index + 3).join("/");
  }
  return parts.slice(0, index + 2).join("/");
}

function metafileInputPaths(metafile) {
  if (
    !isRecord(metafile) ||
    !isRecord(metafile.inputs) ||
    !isRecord(metafile.outputs)
  ) {
    fail("invalid metafile");
  }

  for (const output of Object.values(metafile.outputs)) {
    if (!isRecord(output)) fail("invalid metafile output");
    if (Object.hasOwn(output, "entryPoint") &&
        (!isPortablePath(output.entryPoint, true) ||
         !Object.hasOwn(metafile.inputs, output.entryPoint))) {
      fail("unlisted metafile entry point");
    }
    if (Object.hasOwn(output, "bytes") && !validBytes(output.bytes)) {
      fail("invalid metafile output bytes");
    }
    if (Object.hasOwn(output, "inputs")) {
      if (!isRecord(output.inputs)) fail("invalid metafile output inputs");
      for (const [inputPath, info] of Object.entries(output.inputs)) {
        if (!isPortablePath(inputPath, true)) {
          fail("unsafe metafile output input path");
        }
        if (GENERATED_INPUTS.has(inputPath)) {
          fail("generated output used as metafile output input");
        }
        if (!Object.hasOwn(metafile.inputs, inputPath)) {
          fail("unlisted metafile output input");
        }
        if (!isRecord(info)) fail("invalid metafile output input");
        if (
          Object.hasOwn(info, "bytesInOutput") &&
          !validBytes(info.bytesInOutput)
        ) {
          fail("invalid metafile output input bytes");
        }
      }
    }
  }

  const inputPaths = Object.keys(metafile.inputs);
  for (const inputPath of inputPaths) {
    if (!isPortablePath(inputPath, true)) fail("unsafe metafile input path");
    if (GENERATED_INPUTS.has(inputPath)) {
      fail("generated output used as metafile input");
    }

    const entry = metafile.inputs[inputPath];
    if (
      !isRecord(entry) ||
      !validBytes(entry.bytes) ||
      !Array.isArray(entry.imports)
    ) {
      fail("invalid metafile input entry");
    }

    for (const item of entry.imports) {
      if (
        !isRecord(item) ||
        !isPortablePath(item.path, true) ||
        typeof item.kind !== "string"
      ) {
        fail("invalid metafile import");
      }
      if (
        Object.hasOwn(item, "external") &&
        typeof item.external !== "boolean"
      ) {
        fail("invalid metafile import external flag");
      }
      if (item.external !== true && !Object.hasOwn(metafile.inputs, item.path)) {
        fail("unlisted resolved metafile import");
      }
    }
  }
  return inputPaths;
}

function validatePackageRecord(pkg) {
  if (
    !isRecord(pkg) ||
    !hasExactKeys(pkg, ["root", "name", "version", "license"])
  ) {
    fail("invalid package record");
  }
  if (typeof pkg.root !== "string" || !isPortablePath(pkg.root)) {
    fail("invalid package root");
  }
  if (typeof pkg.name !== "string" || pkg.name.length === 0) {
    fail("invalid package name");
  }
  if (typeof pkg.version !== "string" || pkg.version.length === 0) {
    fail("invalid package version");
  }
  if (typeof pkg.license !== "string" || !isPortablePath(pkg.license)) {
    fail("invalid package license path");
  }
}

export function requiredInputs(metafile, packages) {
  const metafilePaths = metafileInputPaths(metafile);
  if (!Array.isArray(packages)) fail("invalid packages");

  const packagesByRoot = new Map();
  for (const pkg of packages) {
    validatePackageRecord(pkg);
    if (packagesByRoot.has(pkg.root)) fail("duplicate package root");

    const expectedName = packageNameForRoot(pkg.root);
    if (
      packageRootForInput(pkg.root) !== pkg.root ||
      expectedName === null ||
      pkg.name !== expectedName
    ) {
      fail("package identity does not match its root");
    }
    packagesByRoot.set(pkg.root, pkg);
  }

  const owners = new Set();
  for (const inputPath of metafilePaths) {
    const root = packageRootForInput(inputPath);
    if (root === null) {
      if (hasNodeModulesSegment(inputPath)) {
        fail("invalid node_modules input");
      }
    } else {
      owners.add(root);
    }
  }

  if (owners.size !== packagesByRoot.size) fail("package coverage mismatch");
  for (const root of owners) {
    if (!packagesByRoot.has(root)) fail("missing package record");
  }
  for (const root of packagesByRoot.keys()) {
    if (!owners.has(root)) fail("unknown extra package");
  }

  const required = new Set(FIXED_INPUTS);
  for (const inputPath of metafilePaths) required.add(inputPath);
  for (const pkg of packagesByRoot.values()) {
    required.add(`${pkg.root}/package.json`);
    required.add(`${pkg.root}/${pkg.license}`);
  }
  return [...required].sort(compareCodePoints);
}

function validateEvidenceRecord(record) {
  if (
    !isRecord(record) ||
    !hasExactKeys(record, ["path", "bytes", "sha256"])
  ) {
    fail("invalid file record");
  }
  if (!isPortablePath(record.path, true)) fail("unsafe evidence path");
  if (!validBytes(record.bytes)) fail("invalid byte count");
  if (!validHash(record.sha256)) fail("invalid sha256");
}

function validateInputInventory(inputs, required) {
  let previous = null;
  const seen = new Set();

  for (const record of inputs) {
    validateEvidenceRecord(record);
    if (GENERATED_INPUTS.has(record.path)) {
      fail("generated output used as input");
    }

    if (previous !== null) {
      const order = compareCodePoints(previous, record.path);
      if (order === 0) fail("duplicate input path");
      if (order > 0) fail("unsorted input inventory");
    }

    const root = packageRootForInput(record.path);
    if (root === null) {
      if (hasNodeModulesSegment(record.path)) fail("invalid package input");
    }
    // Extra selected build inputs are hashed without claiming they were bundled.

    seen.add(record.path);
    previous = record.path;
  }

  for (const inputPath of required) {
    if (!seen.has(inputPath)) fail(`missing required input: ${inputPath}`);
  }
}

function validatePackageInventory(packages) {
  let previous = null;
  for (const pkg of packages) {
    validatePackageRecord(pkg);
    if (previous !== null) {
      const order = compareCodePoints(previous, pkg.root);
      if (order === 0) fail("duplicate package root");
      if (order > 0) fail("unsorted package inventory");
    }
    previous = pkg.root;
  }
}

function validateOutputs(outputs) {
  if (!Array.isArray(outputs) || outputs.length !== OUTPUT_PATHS.length) {
    fail("output inventory must contain exactly three records");
  }
  const expected = new Set(OUTPUT_PATHS);
  for (const output of outputs) {
    validateEvidenceRecord(output);
    if (!expected.delete(output.path)) fail("output inventory mismatch");
  }
  if (expected.size !== 0) fail("output inventory mismatch");
}

function validateReceipt(receipt) {
  if (
    !isRecord(receipt) ||
    !hasExactKeys(receipt, [
      "schemaVersion",
      "tools",
      "inputs",
      "packages",
      "outputs"
    ])
  ) {
    fail("invalid receipt");
  }
  if (receipt.schemaVersion !== 1) fail("unsupported receipt schema");
  if (
    !isRecord(receipt.tools) ||
    !hasExactKeys(receipt.tools, ["node", "esbuild"]) ||
    typeof receipt.tools.node !== "string" ||
    !receipt.tools.node.startsWith("v") ||
    !VERSION.test(receipt.tools.node.slice(1)) ||
    typeof receipt.tools.esbuild !== "string" ||
    !VERSION.test(receipt.tools.esbuild)
  ) {
    fail("invalid receipt tools");
  }
  if (
    !Array.isArray(receipt.inputs) ||
    !Array.isArray(receipt.packages) ||
    !Array.isArray(receipt.outputs)
  ) {
    fail("invalid receipt inventories");
  }
}

async function trustedRoot(root) {
  if (typeof root !== "string" || root.length === 0) fail("invalid root");
  const base = path.resolve(root);
  let info;
  try {
    info = await stat(base);
  } catch {
    fail("root is not a directory");
  }
  if (!info.isDirectory()) fail("root is not a directory");
  return base;
}

function resolveInputPath(base, inputPath) {
  if (inputPath === SHARED_LOGO) {
    return path.resolve(base, "..", "assets", "rdc-icon-192.png");
  }
  return path.join(base, ...inputPath.split("/"));
}

async function checkedFile(base, segments, displayPath) {
  let current = base;
  for (let i = 0; i < segments.length; i += 1) {
    current = path.join(current, segments[i]);
    let info;
    try {
      info = await lstat(current);
    } catch {
      fail(`missing input: ${displayPath}`);
    }
    if (info.isSymbolicLink()) fail(`unsafe input: ${displayPath}`);
    if (i === segments.length - 1) {
      if (!info.isFile()) fail(`not a regular file: ${displayPath}`);
    } else if (!info.isDirectory()) {
      fail(`not a directory: ${displayPath}`);
    }
  }
  return current;
}

export async function snapshot(root, paths) {
  const base = await trustedRoot(root);
  if (!Array.isArray(paths)) fail("paths must be an array");

  const unique = new Set();
  for (const inputPath of paths) {
    if (!isPortablePath(inputPath, true)) fail("unsafe input path");
    if (unique.has(inputPath)) fail(`duplicate input path: ${inputPath}`);
    unique.add(inputPath);
  }

  const sorted = [...unique].sort(compareCodePoints);
  const records = [];
  for (const inputPath of sorted) {
    const shared = inputPath === SHARED_LOGO;
    const baseForFile = shared ? path.resolve(base, "..") : base;
    const segments = shared
      ? ["assets", "rdc-icon-192.png"]
      : inputPath.split("/");
    const file = await checkedFile(baseForFile, segments, inputPath);
    let data;
    try {
      data = await readFile(file);
    } catch {
      fail(`unreadable input: ${inputPath}`);
    }
    records.push({
      path: inputPath,
      bytes: data.length,
      sha256: createHash("sha256").update(data).digest("hex")
    });
  }
  return records;
}

async function readJsonFile(file, label) {
  let text;
  try {
    text = await readFile(file, "utf8");
  } catch {
    fail(`missing or unreadable: ${label}`);
  }
  try {
    return JSON.parse(text);
  } catch {
    fail(`invalid JSON: ${label}`);
  }
}

async function readRootJson(base, name) {
  const file = path.join(base, name);
  let info;
  try {
    info = await lstat(file);
  } catch {
    fail(`missing: ${name}`);
  }
  if (!info.isFile() || info.isSymbolicLink()) fail(`unsafe: ${name}`);
  return readJsonFile(file, name);
}

function readInputJson(base, inputPath) {
  return readJsonFile(resolveInputPath(base, inputPath), inputPath);
}

export async function assertUnchanged(root, records) {
  if (!Array.isArray(records)) fail("records must be an array");

  const expected = new Map();
  for (const record of records) {
    validateEvidenceRecord(record);
    if (expected.has(record.path)) fail("duplicate record path");
    expected.set(record.path, {
      bytes: record.bytes,
      sha256: record.sha256
    });
  }

  const actual = await snapshot(root, [...expected.keys()]);
  for (const record of actual) {
    const wanted = expected.get(record.path);
    if (
      record.bytes !== wanted.bytes ||
      record.sha256 !== wanted.sha256
    ) {
      fail(`changed evidence: ${record.path}`);
    }
  }
}

export async function verifyBuild(root, { artifactsOnly = false } = {}) {
  if (typeof artifactsOnly !== "boolean") fail("invalid verification scope");

  const base = await trustedRoot(root);
  const receipt = await readRootJson(base, "preview-build.json");
  validateReceipt(receipt);

  const metafile = await readRootJson(base, "preview-metafile.json");
  const required = requiredInputs(metafile, receipt.packages);
  validatePackageInventory(receipt.packages);
  validateInputInventory(receipt.inputs, required);
  const inputsByPath = new Map(receipt.inputs.map((input) => [input.path, input]));
  for (const [inputPath, info] of Object.entries(metafile.inputs)) {
    if (inputsByPath.get(inputPath)?.bytes !== info.bytes) {
      fail(`metafile byte count mismatch: ${inputPath}`);
    }
  }
  validateOutputs(receipt.outputs);

  const outputRecords = await snapshot(base, OUTPUT_PATHS);
  const outputsByPath = new Map(
    outputRecords.map((record) => [record.path, record])
  );
  for (const record of receipt.outputs) {
    const actual = outputsByPath.get(record.path);
    if (
      record.bytes !== actual.bytes ||
      record.sha256 !== actual.sha256
    ) {
      fail(`output changed: ${record.path}`);
    }
  }

  if (!artifactsOnly) {
    await assertUnchanged(base, receipt.inputs);

    const lock = await readInputJson(base, "package-lock.json");
    if (!isRecord(lock) || !isRecord(lock.packages)) {
      fail("invalid package lock");
    }
    const lockedCompiler = lock.packages["node_modules/esbuild"];
    if (!isRecord(lockedCompiler) || lockedCompiler.version !== receipt.tools.esbuild) {
      fail("esbuild version does not match package lock");
    }

    for (const pkg of receipt.packages) {
      const actualPackage = await readInputJson(
        base,
        `${pkg.root}/package.json`
      );
      if (!isRecord(actualPackage)) {
        fail(`invalid package metadata: ${pkg.root}`);
      }
      if (
        actualPackage.name !== pkg.name ||
        actualPackage.version !== pkg.version
      ) {
        fail(`package identity mismatch: ${pkg.root}`);
      }

      if (!Object.hasOwn(lock.packages, pkg.root)) {
        fail(`missing lock entry: ${pkg.root}`);
      }
      const locked = lock.packages[pkg.root];
      if (!isRecord(locked) || locked.version !== pkg.version) {
        fail(`lock identity mismatch: ${pkg.root}`);
      }
    }
  }

  return {
    ok: true,
    scope: artifactsOnly ? "artifacts-only" : "full-source",
    inputs: receipt.inputs.length,
    outputs: 3,
    packages: receipt.packages.length
  };
}
