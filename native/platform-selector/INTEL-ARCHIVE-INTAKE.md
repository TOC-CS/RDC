# Intel macOS direct offline archive intake kit

**Prepared development candidate. Native direct-intake QA is pending.**
The exact previous Intel archive is preserved, with its original 32 wheel
and lock files and the reviewed ABI and atomic receipt wrappers. Both
baseline and native release selections pass portable read-only review.
The earlier native Intel lifecycle qualification remains separate evidence.

The matching host is Monterey 12.7.6, native x86_64, standard 64-bit
CPython 3.14.10. The existing interpreter and venv support must already be
available. Each release contains 29 runtime distributions and 30 selected
wheel/lock files. This is core-only, not the optional v2 feature set or
the newly integrated Connect Core release.

Obtain and verify the independent kit digest and checksum manifest before
unpacking the outer ZIP into a private local directory. The hashes supplied
inside the same ZIP are not publisher trust. Keep the reviewed scripts
together and use an existing matching interpreter. Do not run as root.

From the private local unpacked kit directory, portable read-only review
of both selections is:

    python3.14 -E -s -B qualify-intel-direct-intake.py --kit-root "$PWD"

This verifies all original archive members, the independent archive and
manifest pins, the reviewed scripts and exact release inventory. It does
not establish native execution or installation qualification.

Only after the existing directed Intel assignment and fresh resource
admission, run the native QA driver in a new owner-private, empty local
fixture outside the kit directory:

    FIXTURE="$HOME/rdc-runtime-fixture-intel-direct-qa"
    mkdir -m 700 "$FIXTURE"
    python3.14 -E -s -B qualify-intel-direct-intake.py --kit-root "$PWD" --stage --fixture-root "$FIXTURE"

Use absolute non-symlink paths, the exact native interpreter, the existing
supervised admission and at least 50 GiB internal free space. The driver
also checks the native host, private directory, load and exact input hashes
before writing. The expected gate is 18 contract tests (ten archive intake
and eight atomic receipt), native staging of both releases, invalid pin
and duplicate-destination rejection, receipt preservation, and the existing
native opt-in helper identity check. Save the actual exit status, native
observations, original operation identity, and logs in the reviewed receipt.
No new assignment, native dispatch, or completion is implied by this kit.

Retain the existing pending atomic receipt QA input and any interrupted
attempt. Never replay an uncertain operation or overwrite a staged fixture.
No production install, system service, credentials, publisher verification,
fresh stdio/rollback, power-loss guarantee, or release authorization follows.
