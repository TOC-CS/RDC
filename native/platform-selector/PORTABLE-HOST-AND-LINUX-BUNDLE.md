# Windows/Linux host observations and native Linux development package

The existing Rust planner accepts exact host facts. Its additive
portable_host_probe module parses Linux machine/kernel/libc/memory/disk
facts and Windows native-machine/version/memory/disk facts, rejects
unknown ABI, architecture/width conflicts and malformed numbers, and
returns the unchanged planning schema. These are pure observation
parsers, not native Windows API probes. Windows observations must be
obtained from trusted native OS interfaces, not process environment
strings. PowerPC endian and actual emulation/native execution remain
separate package qualification gates. No unsupported legacy OS claim.

The existing offline development staging wrapper additionally supports
the exact observed Ubuntu x86_64 fixture. It checks native CPython,
non-free-threaded ABI, architecture, distribution ID/version, actual
kernel release and glibc version. It requires a nonroot fixture on Linux.
This is not a general Linux installer or musl/ARM runtime qualification.
Current tested host: Ubuntu 26.04, kernel 7.0.0-38-generic, glibc 2.43,
CPython 3.14.4. The earlier cross-target closure is revalidated for that
interpreter and tested with real offline pip installation.

The first Debian data archive extracted correctly but Ubuntu's bundled
pip 25.1.1 failed parsing the existing RDC media-extra marker. The
corrected pinned manifest includes an independently verified official
pip 26.2.1 wheel; the staging wrapper upgrades only that fresh isolated
venv, using the exact locked wheel and no-index/no-deps/hash checks,
then verifies the bootstrap version before normal resolution. The final
installation checks all locked versions (30 runtime wheels plus pip).
Earlier Mac locks without a pip entry retain their original behavior.
No global pip, apt or dpkg installation or configuration change.

The corrected portable archive and native amd64 Debian data package
contain the reviewed pinned bundle. The Debian package has no maintainer
scripts, system service, permissions grant or automatic activation.
The gate uses dpkg-deb to build, inspect and extract into a private
unprivileged test directory, verifies all 36 members, and runs the
existing staging wrapper from those exact extracted bytes. It then
launches two fresh local stdio MCP processes against the same isolated
state, verifies terminal output and file readback, and recovers the first
original job after restart. Device identity, configuration and the
70-tool catalogue remain intact. The system package database and live
gateway were not modified. No production signing, full upgrade/rollback,
native acceleration, optional browser/media, final Core integration or
other Linux distribution compatibility claim is established.

Package archive/manifest/source pins and qualification evidence are in
the independent engineering record. The original failed staging fixture
and receipt remain preserved. The earlier Mac development archives and
five cross-target dependency payloads remain byte-identical. Windows
native detection, actual EXE/MSI or portable wrapper tests, Linux ARM64
and musl physical tests, legacy secure dependency closure, signed
production release and full unified product adoption remain outstanding.
