# Windows x64 offline qualification kit

The existing Rust pure Windows/Linux host-observation parser and planner
remain authoritative for compatibility selection. A new read-only Windows
native probe emits that planner's host shape plus interpreter observations.
It uses Microsoft's IsWow64Process2 and GlobalMemoryStatusEx, fixed local
drive observation, and cross-checks Python's version observations. It
rejects translated processes, unknown architecture, conflicting versions
and unsupported/free-threaded interpreters. IsWow64Process2 requires
a supported Windows 10-era or newer API; older OS detection needs its own
qualification. A version observation is not a feature or support guarantee.
Official references:
https://learn.microsoft.com/en-us/windows/win32/api/wow64apiset/nf-wow64apiset-iswow64process2
https://learn.microsoft.com/windows/win32/api/sysinfoapi/ns-sysinfoapi-memorystatusex
https://docs.python.org/3/library/sys.html#sys.getwindowsversion

The exact Windows x64 core+v2 wheel closure was verified again using the
existing public-wheel metadata and target markers, including pywin32 311.
The ZIP contains 31 runtime wheels, the independently verified portable
pip 26.2.1 bootstrap, exact hash lock, native probe, original host planner
manifest and documentation. All archived bytes and shared readback were
checked. No native Windows API invocation, installation, binary execution,
signed EXE/MSI generation or final integrated release has occurred.

No Windows machine or Windows linker/installer builder is currently
available in the coordinated engineering environment. The next gate uses
an actual authorized Windows host with independently observed exact OS and
Python facts, non-admin private staging, actual offline dependency
installation and local stdio qualification, original result recovery,
upgrade/rollback, explicit uninstall and signature/trust checks. This ZIP
is a development qualification kit only and confers no installation or
production authority. Keep the existing one shared RDC package and
all 32 host/76 device planning records. No duplicate agent or gateway.
