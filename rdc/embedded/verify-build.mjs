#!/usr/bin/env node
import { dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { verifyBuild } from "./build-provenance.mjs";

const args = process.argv.slice(2);
const valid =
  args.length === 0 ||
  (args.length === 1 && args[0] === "--artifacts-only");

if (!valid) {
  console.error("usage: node verify-build.mjs [--artifacts-only]");
  process.exitCode = 2;
} else {
  try {
    const root = dirname(fileURLToPath(import.meta.url));
    const result = await verifyBuild(root, {
      artifactsOnly: args.length === 1
    });
    console.log(JSON.stringify(result));
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    console.error(`verify-build: ${message}`);
    process.exitCode = 1;
  }
}
