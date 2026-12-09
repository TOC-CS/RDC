# Controller recognition during unified RDC setup

Owner requirement: a user can ask an AI client to operate a supported TV,
projector, receiver or other device through the remote interface designed for
that device. Examples include selecting channel 2, navigating menus, changing
picture/audio settings, launching or installing apps, removing apps, and
clearing app cache. Support each function wherever it is actually exposed and
qualified. Do not infer full television OS access merely from remote keys.

The existing installer branch adds a pure Rust controller setup matcher
(consumes structured observations, not network traffic). The 29 proposed
rules reference the existing unified-device profiles. Actual OS, model,
firmware, service/interface and evidence source must be observed; unknown
facts and unapproved scope are blocked. Normalize device classes in the shared
Connect Core observation contract before matching; do not create a second
discovery implementation. A match intersects observed and planned commands,
received events and readable states separately. Feedback cannot be stronger
than either the observation or the rule. All recognition results are review
only and deny install, pairing, operation and automatic replay authority.

The typed action planning contract in
plans/unified-device-packaging-v1/controller-action-contract.json records
channel tuning, settings, app management and cache/storage actions, exact
target and argument requirements, permission boundaries and expected readback.
It is not an executable MCP tool schema or proof of a vendor implementation.

The qualified RDC Connect adapter must translate the common semantic action
to the actual device's supported protocol. Prefer documented direct APIs;
when an authorized device exposes a qualified fresh visual/menu observation,
use the real UI workflow with bounded steps and readback. A physical remote
key sequence is a separate route; never presume a navigation key grants a
direct management API. Report dispatch-only feedback honestly. Roku ECP
restrictions and developer-only ADB/VDA/webOS routes remain enforced.
Fire OS and Vega OS stay distinct. App install follows supported distribution
and store/account prompts; removal targets the exact app and requires
appropriate confirmation. Cache is distinct from application data. Never
silently clear data, reset the device or bypass parental, privacy, account,
security, DRM or permission protections.

The installer will bundle or recommend qualified adapters and companion setup
within the one shared RDC package. ChatGPT uses the existing RDC MCP contract
and device-specific grants at operation time, not an independent tool or
gateway per television brand. Connect Core owns live discovery, pairing,
remote event decoding, protocol translation, typed bounds, actual commands
and fresh feedback. The current matcher is development-only; no connected
device is discovered, controlled, enrolled or physically qualified by these
tests. Real model/firmware compatibility, signed packages and operation tests
are separate acceptance gates. Preserve the desktop/Intel installation
lifecycle work, 32 host targets and 37 device package profiles.
