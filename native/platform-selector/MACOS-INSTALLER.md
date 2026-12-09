# Reuse the existing macOS worker installer

The existing owner-operated Intel Mac Mini installer and companion GUI are
the macOS implementation reference, rather than an unrelated second installer.
The worker recipe has a versioned runtime, an isolated per-user virtual
environment, separate persistent worker state/workspace, integrity checks,
owner-controlled initialization and a local MCP connection. It checks its
designated host and rejects root. The GUI uses the existing worker and its
status interface. Preserve both; a new architecture selector must not replace
the existing installation, duplicate a pairing, or change service grants.

Connect the planning stage to a later authenticated release catalog as follows:

1. Obtain actual host version, native CPU/bitness, RAM, available local disk,
   ABI and runtime observations. Do not infer native CPU from a translated
   process or use guessed values for missing facts.
2. Use the planner with the planned target matrix. Treat the result as a
   possible target only, never permission to install.
3. Associate that target with independently verified artifacts from the
   release catalog. Verify architecture slices, minimum OS, linked libraries,
   signatures, hashes, supported dependencies and applicable test evidence.
4. Reuse the existing macOS installation lifecycle: stage into a versioned
   per-user directory; maintain state and identity independently; validate
   local MCP, first launch, rollback and uninstall. Preserve owner review
   and existing optional capability grants. Keep local compiler targets off SMB.
5. Generalize the host-specific installer only in a separate release candidate.
   The existing Intel Mini installer depends on a compatible Python runtime
   and package repository. Bundled offline dependencies, native universal2
   helpers, older OS floors, notarization, updates and rollback remain gates.
   Its successful use is evidence for that installation, not all Macs.

The private installer reference, its exact package hashes and the actual
Intel worker receipt are retained with engineering checkpoints, outside
public source control. Use the same source with distinct native architecture
artifacts. No planned manifest entry authorizes a package.

## Fast Connect installed lifecycle

Use the [Fast Connect installer acceptance contract](FAST-CONNECT-INSTALLER.md)
and its pending acceptance matrix for the current Core milestone. Exact
Session 1 native-service handoff precedes integration; preserve all existing
installer packages, host coverage, signing identities and owner state.
