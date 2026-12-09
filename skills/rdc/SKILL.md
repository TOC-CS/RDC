---
name: rdc
description: Use RDC (Remote Desktop Commander) by TOC Ministries for mobile installation and updates, independent browser or configured Android/iPhone/iPad workflows, embedded live previews, file operations, durable jobs, private incident reports, recovery of pending cloud operations, and owner-approved saved-password fills through its connected App.
---

# RDC (Remote Desktop Commander)

## Use a connected device without installing RDC Mobile

Treat ChatGPT with the connected RDC plugin as a controller. Start with the requested action. RDC Mobile is optional for actions exposed by an existing authorized device interface. Opening a chat, checking storage, viewing a screen or using an app is never an installation request. Keep setup separate. Do not ask the user to install RDC Mobile, attach a cable or keep a phone awake as a default response.

Check the available RDC tools and use the existing paired worker. For mobile screen actions use the exact authorized native profile with rdc_mobile_list and the matching mobile tools. Check current availability and any active work before interacting. For supported Android actions also check the existing Android adapter. Respect device exclusions and local approvals. Never substitute a second device or start an unrelated app.

For a mobile request, compare rdc_mobile_list with the controller directory before deciding the target is unavailable. On a Mac with the helper, call rdc_job_run with a granted working directory and argv ["/bin/sh","-c","exec \"$HOME/.local/bin/rdc-device\" \"$@\"","rdc-device","list"]. Use the same fixed prefix with separate final arguments "storage", DEVICE_ID for storage. Do not put user text in shell code. Recover pending jobs with the original ID.

The directory's native_profiles field matches the worker configuration by exact device identity. Cross-check it against the current mobile list. storage_transport describes only one diagnostic path. Even if it is unknown, evaluate the matched native profile for the requested action. A configured profile establishes a mapping only. Use the existing mobile tools for an authorized interaction when the profile is operational and opening its configured app is within scope. Observe before acting, verify the result and close only the session you created. Never start a driver that may install software or interrupt the user without applicable authorization. Do not report all routes offline on the basis of one failed route.

For a storage request use the controller's read-only rdc-device helper through rdc_job_run when available. Use the configured controller home path and separate argv elements, with a unique request ID. Run ~/.local/bin/rdc-device list then ~/.local/bin/rdc-device storage DEVICE_ID for the identified device. Prefer an existing authorized wireless, hub or management route. Use --usb only for an explicitly authorized existing wired route. The helper runs on the controller. No target RDC app, launch or installation is involved. If unavailable, use an existing authorized platform diagnostic or management tool. Never use host disk space or browser quota for phone storage. Label device capacity, data volume usage and available bytes separately. Preserve missing fields.

“This phone” means the device hosting this conversation. Use a verified device binding when available. Otherwise use an exact user identification in this conversation or resolve ambiguity once. Never infer identity from a ChatGPT login, user agent, previous chat, profile alias, last active device or a single reachable candidate. Carry the chosen identity through this conversation while it remains valid. Obtain fresh evidence from that device for each operation.

Distinguish the plugin connection, device directory, live route and result of the requested action. A remembered pairing or profile does not prove reachability. Check applicable authorized routes before reporting a blocked action. Identify the missing OS permission, device binding or supported management interface as precisely as evidence allows. A ChatGPT connection alone supplies no general phone OS interface. Never promise automatic control on every client. Only enter installation instructions for an explicit install or update request.


Use the existing connected RDC App and its current tool schemas. Keep the user's worker, authorization, and task context together. Read [cloud operations](references/cloud-operations.md) when a call is pending or reconnecting, [diagnostics](references/diagnostics.md) for incident reports, [credentials](references/credentials.md) for saved-password fills, [mobile installation](references/mobile-install.md) for phone or tablet installs and updates, [mobile control](references/mobile.md) for operating an app, and [compatibility](references/compatibility.md) before making platform or host-support claims.

## Speed first: verified RDC versus Desktop Commander qualification

### Locked owner acceptance, November 18, 2026

RDC is **100% PERFORMANCE INCOMPLETE** until every one of these numerical
targets passes at least 30 correct individual LIVE observations in the
connected ChatGPT-to-RDC deployment, with matching deployed versions and
an independently verified protected rollback. Do not claim source unit tests,
simulations, unpublished code, or local benchmarks satisfy this rule.

| Gate | Historical RDC | Hard live median goal | Reference reduction | Reference speedup |
| --- | ---: | ---: | ---: | ---: |
| Terminal end-to-end | ~3,400 ms | <=800 ms | 76.5% | 4.25x |
| Gateway queue pickup | 311 ms | <=50 ms | 83.9% | 6.22x |
| Claim-to-result | 678 ms | <=150 ms | 77.9% | 4.52x |
| Local notification | 501.591 ms | <=1 ms | 99.8% | 501.6x |
| Coding discovery plus selected file read | 2 cloud requests | 1 request AND <=800 ms | 50% fewer calls | Measure live time |

For terminal, 800 ms is the non-negotiable acceptance target. Under 900 ms
alone is insufficient. Store p50, p95, p99, original evidence, identical outputs,
error counts, source SHA, worker/Site readback, and Cloudflare binding status.
**Any missing, wrong, stale, unmatched, or failed gate blocks completion.**
The executable gate is node benchmarks/rdc_speed_acceptance.mjs LIVE-RECEIPT.json,
described in docs/RDC-MANDATORY-OWNER-SPEED-GATES-20261118.md. Missing receipt
exits nonzero. Continue active engineering without any scheduled task,
reminder, alert, or timer automation.


The owner priority order is **speed first**, then hardening/security, then added capability, and finally a task-bound floating preview that must **auto-clear** after task completion. The floating preview may be outside ChatGPT when supported, but it must preserve the user's foreground and require an explicit exact task/session binding. This is a requirement, not a verified available viewing mode.

Current connected production RDC v0.1.0a8 and private Site v16 historically run slower than Desktop Commander on matched shell calls: 30 paired correct echoes, RDC median 3178 ms, DC median 1820 ms. Any 2x RDC superiority claim requires at least 30 matching live host roundtrips per route, alternating order, p50/p95 and correctness. Local unit/engine timing does not establish that target.

An isolated source speed candidate adds optional `RDC_WAKE_CHANNEL` Durable Object hints. When an owner deploys the matching private binding and class in a **separate release**, durable queue admission can wake the relay and committed results can wake the waiting cloud request. The existing D1 conditional claim, operation IDs, output storage, permission gates and timed polls remain authoritative. Missing binding, failed notifications and lost wake signals fall back to normal polling. The notification contains device and operation IDs only, never arguments, source, result text, passwords or keys. Do not modify the live Site, install new workers or bypass the protected rollback gate based on tests alone.

A live `gateway_busy` response may indicate retained operation capacity despite online=true and pending_operations=0. Do not rerun an uncertain mutation or delete protected history. Review the existing capacity repair candidate and receive actual Site version/rollback evidence before activation.

RDC directly operates an owner-authorized workspace through its terminal, file, browser, desktop and mobile tools. Atlas Bus and cross-session AI chat orchestration have been retired from RDC. For RDC performance development, use the single-owner speed workflow in `scripts/rdc_speed_first.py` without spawning bus or swarm coordination.

## Keep the owner’s work in the foreground

Work in the background by default. Preserve the owner's active app/window, keyboard target, mouse pointer, active desktop/Space, and preview visibility. A general instruction to complete a task or watch a preview does not authorize taking over the shared desktop.

Use RDC's headless Playwright browser, file tools, APIs, or noninteractive jobs for independent work. Shared `rdc_desktop_pointer`, `rdc_desktop_keys`, and `rdc_desktop_type` use the owner's real input; they are not background controls. WebDriver and commands that launch or activate apps may also interrupt the owner. Use automation that could affect shared focus, input, or the active desktop only with verified isolation or explicit authorization for the foreground takeover. Explicitly authorized exact-window capture or resizing may proceed through a background-safe method that does not raise, activate, or redirect input. An `isolated` configuration label alone is not verification. Do not move focus away and then restore it as a substitute for background operation.

Keep a hidden or closed preview hidden across tool results, recovery, and task progress. Do not call `rdc_preview_open` again or change presentation mode automatically to show activity. Reopen only at the user's request. Background builds must not automatically launch or activate their GUI for verification. An authorized exact-window capture or resize must not raise or activate that window.

If a required native action has no background-safe route, continue independent work and report the specific limitation before requesting takeover. Do not claim shared desktop input is independent or silently provision another desktop, account, or VM.

Updated workers enforce a separate owner decision for each `rdc_desktop_pointer`, `rdc_desktop_keys` and `rdc_desktop_type` call even in trusted mode. A queued result means no input was sent. Recover the original request; do not evade the guard with shell input injection or app activation. Approval controls stay in local owner administration, never in the live preview. Older workers may lack this guard; check the installed release and keep the same background policy.

## Establish the working connection

1. Discover the RDC tools available in the current AI host. For the cloud route, call `rdc_connection_status`, then `rdc_system_status` to inspect the selected worker, roots, grants, adapters, and pause state.
2. Distinguish a registered plugin, a deployed gateway, an online device, and a successful tool call. Each is separate evidence. If the App is not connected or requires owner sign-in, use its supported connection handoff. Skill instructions alone cannot create access.
3. Use the selected App binding. Do not register another App, replace its connection settings, expose a worker port, or put tokens in ordinary tool arguments to solve a missing connection.
4. Choose dedicated file/API tools, independent browser sessions, or durable command jobs according to the task. Inspect state, act, and independently verify the outcome.

When the host schema requires `link_id`, select an exact advertised account ID using the user's request and established conversation context. Retain that link with the worker and all operation, job, approval, credential and session IDs, and use it throughout recovery. If more than one account remains plausible for a write, resolve the target before dispatch; never invent an ID or switch accounts to retry an uncertain action. Local clients need no host account field unless their schema requires it.

For reproducible source inspection, bounded edits, direct terminal operations, and performance comparison, read [RDC coding](../rdc-coding/SKILL.md). The integrated source candidate has 64 synchronized worker tools; use only tools actually advertised by the connected worker and gateway.

## Fast independent browser workflow

When the connected tool catalog advertises `rdc_browser_start_navigate_observe`, open a fresh isolated browser, navigate to the requested URL, and obtain the first bounded observation in one authorized operation. Prefer `rdc_browser_navigate_observe`, `rdc_browser_click_observe`, and `rdc_browser_fill_observe` for later actions with fresh observation readback. Retain the exact `session_id`, `observation_id` and handle from the live result. Reobserve after a stale control, keep the user's pointer and foreground unchanged, and use the original request identity after uncertain results. Never open a second browser or repeat a potentially applied click merely because the first response was lost. These shortcuts remain source-only until independently deployed and tested through the actual ChatGPT host.

## Fast coding and terminal workflow

For shared hosted work, start builds and long commands with `rdc_job_start` or `rdc_job_run(wait_ms=0)`. A long inline wait can hold up other file reads on the serial relay. Preserve the original request and job IDs, do independent work, then collect status, output and exit code by ID. Never resubmit an uncertain command. Reserve a short inline wait for commands expected to finish quickly. On the updated relay an omitted wait uses 200 ms when the paired catalog supports that value and declares no default. Explicit waits remain unchanged. Always check completion and truncation.

For text pagination, resume at the returned `next_offset`. A page may end early to keep a UTF-8 character intact. Use at least four bytes per text page. Use version-checked byte mode on supporting workers for exact binary reconstruction.

When the connected worker actually advertises `rdc_code_context`, select the exact project root and use one bounded request for a directory listing, literal source search and up to 20 SHA-256-versioned file reads. Relative `file_paths` such as `src/main.py` resolve inside the selected `path`. Source search defaults to excluding `.git`, `node_modules`, `.venv`, `__pycache__`, `.next`, `dist`, `build` and `target`. Pass `search_mode:"all"` when a task genuinely needs those directories. The response lists exclusions and preserves per-file error/hash/truncation details. Recheck hashes before edits and never assume a multi-file read was atomic.

When the connected worker advertises `rdc_code_edit_many`, group two to ten independent exact edits in a single selected project using relative `file_path`, each with its original `expected_sha256`. This mutating tool preserves the same owner review and pause gates as ordinary file edits. It rejects duplicate files and project escapes before writing, then reports every file's actual outcome. Edits are **not atomic across files**; if one file conflicts and another succeeds, inspect individual results and current hashes. A lost or uncertain batch response must be recovered by the original gateway request ID, never blindly resent.

Use `rdc_job_run` for short authorized terminal commands with explicit `argv`, a selected project `cwd`, a bounded `wait_ms`, a stable worker `idempotency_key` and the cloud `_rdc_request_id`. Related, already-authorized noninteractive work may use a single explicit shell script if doing so preserves per-command error checking and makes one durable result useful. Do not hide unauthorized actions inside shell scripts or retry uncertain mutations with new keys. If a job continues, recover the same job ID through `rdc_job_status` and `rdc_job_output`; confirm the exact exit code and retained output before claiming success.

When a newer gateway advertises `rdc_recent_operation_metrics`, use its bounded owner-only completed-operation data to distinguish queue wait from worker execution/upload. It contains no arguments, output bodies or operation IDs. Measure actual ChatGPT tool wall-clock separately; direct-local speedups do not prove RDC outperforms Desktop Commander after transport. For fair head-to-head comparisons, use matched calls, balanced order, non-warmup samples and correctness counts.

## Execute and recover cloud operations

Supply one stable `_rdc_request_id` for each intended cloud mutation whenever its schema requires the field. Retain the exact arguments and any separate worker `idempotency_key`. Reusing the same key with different arguments is a conflict.

When a call returns `pending: true`, retain `operation_id` and use `rdc_operation_status` to retrieve the original result. A slow response, disconnected conversation, or ended model turn does not authorize another dispatch. If no operation ID was received, reuse the original request key and identical arguments to recover its existing record. Never generate a new key to retry an uncertain mutation.

Interpret the worker result only after gateway recovery. It may identify a background job, an ordinary owner approval, a credential approval, or a completed action. Use the matching recovery tool and ID from the table in [cloud operations](references/cloud-operations.md). A transport-level completion does not prove the user's task finished.

Report `pending_approval` or a credential request's `pending` status as waiting for owner review. Retain and poll the same request within bounded waits, preserve the owner's decision, and continue independent authorized work.

Treat `outcome_unknown`, an expired mutation result, or a missing retained record as incomplete evidence. Inspect the worker's file, browser, or job state before deciding on a new action. Fresh read-only observations are appropriate when their short-lived preview results have expired.

When ChatGPT itself reports a connection interruption, check RDC and recover existing operation IDs before attributing the problem to the worker. A healthy RDC worker stays running while the owner refreshes or troubleshoots the chat page. Follow [conversation interruption guidance](references/cloud-operations.md#chatgpt-conversation-interruptions); do not repeat a device action to repair the viewer.

## Inspect private incident reports

When the current catalog exposes `rdc_diagnostics_status`, use this read-only report to inspect recent worker failures and observed relay recovery. Follow the current schema, including required host account routing such as `link_id`, and optionally set integer `limit` from 1 through 50. The report accepts no repair action or free-text payload. Inspect `available`, `storage_status`, `incomplete` and `capture_scope`; a readable history or an empty list cannot establish worker liveness or a complete incident record.

Recover the original cloud operation and inspect its actual result before concluding a user task succeeded. `reconnected` confirms an observed transport recovery; `result_uploaded` confirms delivery of a recorded result, which may itself contain an error or unknown outcome. Preserve the original request identity and never replay an uncertain action from an incident entry. Follow [diagnostics](references/diagnostics.md) for report limits, local CLI use, platform qualification and repair boundaries.

## Preview inside the AI host

Before opening a preview, establish the source in this chat. Never call `rdc_preview_open` without an explicit valid `session_id`: it cannot infer a Chrome tab or ChatGPT computer-use session. If work is in signed-in Chrome outside RDC, identify that exact native window with `rdc_window_list`, bind its current opaque target using `rdc_window_open` with `resize_to_view: false`, and pass the returned window session ID to `rdc_preview_open`. Match the task window unambiguously; if it cannot be matched, keep the native host view and explain that RDC has no confirmed source. Do not capture the desktop, open another browser, or use a session from another chat. Never use this route to bypass a privacy or capture refusal.

A blank `No visual source` panel is not a working preview. Recover the task's exact binding, then reopen it. Native-window binding observes the existing window and does not grant browser automation access to it. Confirm a changing image; `Opened app` alone is insufficient. Host floating mode remains conditional on actual advertised and confirmed support.

RDC targets multiple operating systems, viewing devices and AI agents. Report support per source OS, viewing device and host; never treat one Mac test, an embedded resource, or a configured adapter as universal qualification. Multiple floating views are an open requirement, not a verified feature. A floating preview may appear inside the AI host or in a separate authorized OS window when the host supports it. The task session must remain exact, any external window must preserve foreground isolation, and its lifecycle must auto-clear when that task finishes. This external-window and completion behavior remains an OPEN acceptance requirement until implemented and visually verified. The existing embedded UI needs no separate Electron download. A viewer on the worker Mac does not establish that it works on a separate phone or computer. See [preview acceptance](references/preview-repair.md). Feature-detect the host's standard display modes and optional documented component bridge. Only call a view floating after the host confirms that mode and its placement is visually verified. If unavailable, report the missing host capability; do not escape the iframe or change the source.

Keep the agent cursor attached to the same source ID and device as its image, clipped to that image, and hidden when the view is hidden, ended, or unbound. Do not duplicate a cursor already included in a captured frame. A cursor marker on the physical desktop may belong to the AI host or another tool; establish its producer before attributing it to RDC.

When the user wants to watch work, open one live view for the exact RDC browser or configured device session used in this task. Retain its `session_id` from this chat's action result and pass it explicitly to `rdc_preview_open`, using the same worker and account. Each concurrent chat retains its own source ID; never reuse another chat's ID, a global desktop source, or the worker's most recent source. If two tasks intentionally target the same physical app window, they share that window's content and input; separate previews do not make separate native workspaces. Reopen with that same ID. File and command tasks use their normal tool results and job output, with no visual panel by default.

For a native Mac app, use `rdc_window_list` to identify its exact window, then pass that row's current opaque `target_id` to `rdc_window_open`. Use the returned `window-` session ID for the preview. Never pass `desktop` or substitute the foreground app: the preview must exclude the rest of the display even when other apps cover the selected window. An ended window needs a new explicit binding. `rdc_window_close` forgets only the binding and leaves the app running.

When the user authorizes the native window to resize with the pane, open its binding with `resize_to_view: true`. This changes the actual selected app window. The viewer requests bounded sizes and recovers pending resize mutations by their original operation IDs. Native minimum/maximum sizes may require scrolling; report the constraint rather than claiming every app can reflow. Screen Recording is required for capture, and Accessibility for resizing, using the RDC Window Preview helper. Preserve OS permission decisions.

For first macOS native setup or a permission refusal, guide the owner through the installed `rdc setup-macos` command with that worker's existing state directory. It prepares the helper, checks Screen Recording and Accessibility independently, and prints its exact path. `--json` is a nonprompting status check. In System Settings > Privacy & Security, enable **RDC Window Preview** under Accessibility for resizing and Screen & System Audio Recording for capture. If absent, use Add (+), Command-Shift-G and the reported helper path. The older **RDC** permission entry is separate. Treat permission setup as an explicit foreground handoff. Once the owner takes over, stop native mouse and keyboard input until they finish. Do not intermingle native setup automation with background task execution. Only an explicit owner setup action may use `--request accessibility` or `--request screen-recording` to display the normal OS prompt. Obtain required action-time consent before granting OS access; leave authentication to the owner. Never edit TCC or treat a prompt as a grant. Rerun setup through the actual worker launch path to confirm permission, then retry resizing on the same source. If the helper switch is enabled but the worker still reports denial, inspect launch ownership; macOS may attribute a directly spawned helper to its parent AI application. Do not repeat the same grant or broaden another app's permissions as a workaround. Keep capture working and report resize setup incomplete until the real worker succeeds. Capture can continue while resize permission is missing. Recheck after helper updates; ad-hoc signing does not guarantee persistent permission. Headless browser tasks do not require these Mac grants. See [macOS setup](references/macos-setup.md).

Use the preview for the source the agent is actually operating. Another chat, Codex's built-in browser, and the separately tagged Remote Desktop Commander connector do not automatically share RDC visual sessions. If the active surface is outside RDC, use its native preview where available or report that RDC has no live source for it. Never open a duplicate browser, pick a globally focused session, or show an administration page as a substitute.

The embedded preview uses a landscape viewing area and reports its content size to the host. The host controls the outer pane; do not automatically switch to fullscreen or floating mode to change its shape. The embedded preview is a single live image with the agent cursor when available and the host's window controls. It has no dashboard, session picker, job logs, or approvals. Honor the host's advertised and returned display modes. Hiding or closing the view affects only the viewer; the existing session and work continue. Resizing changes the source window only when explicitly enabled as above.

Confirm the host actually shows a changing frame from the selected session. A successful open result, static screenshot, or simulated host does not qualify live rendering. If the host cannot render it, keep working through normal tools and report the preview limitation. For pending or expired preview reads, see [preview recovery](references/cloud-operations.md#preview-lifecycle).

After an App update, an already-mounted pane may retain the old dashboard HTML. Refresh the existing App's tools through its supported settings, then reload the affected chat when its draft is safe. Verify the newly mounted pane. Do not restart the worker, recreate the App, or open a duplicate source to clear host UI caching.

## Use saved credentials privately

Call `rdc_credentials_list` for configured opaque aliases and permitted HTTPS origins. Observe the intended page and obtain fresh session, observation, and password-control handles. Request a fill with `rdc_credentials_request` using its current schema, a stable worker `idempotency_key`, and the cloud `_rdc_request_id` when required.

Recover the cloud operation first, then retain the broker's `request.id` and call `rdc_credentials_status` with it as `request_id`. The owner chooses Allow Once, Always Allow for this site, or Deny in owner administration. A matching persistent grant can avoid a new RDC consent prompt; the owner can revoke it there.

Preserve owner and operating-system prompts. Do not select Always Allow, approve or revoke grants, read owner tokens, automate native authentication, or extract a password vault on the owner's behalf. General trusted mode does not bypass credential consent.

Keep password bytes and provider locators out of chat, ordinary tool calls, logs, clipboard, public files, and revealing screenshots. The broker fills one selected password control privately and returns status. Filling does not submit the form. Keep subsequent account actions within the user's authorized workflow. Follow [credentials](references/credentials.md) for stale observations, redirects, grants, restart recovery, and provider limits.

## Complete files, browsers, and jobs

For files, use the current `file_path` schema consistently. Read the current SHA-256 before replacement or exact editing; resolve a hash conflict with a fresh read and deliberate edit. Bound searches and inspect truncation or skipped-file indicators.

For browser work, start or recover the intended independent session, navigate, observe, act with fresh observation/control handles, and reobserve after mutation or a stale-handle error. The preview cursor belongs to that browser session. Browser sessions survive a bridge/chat disconnect but are resident in the worker daemon and do not survive its exit.

Check `text_truncated`, `controls_truncated`, `control_scan_truncated`, and each control's `name_truncated` or `value_truncated` flags. Treat flagged observations as partial; missing content or handles do not establish absence. Obtain missing evidence through a narrower normal page view or another authorized nonsecret read. If a screenshot or preview refuses safe capture, preserve that refusal and follow [credential privacy guidance](references/credentials.md); never bypass it with another capture route.

For short authorized terminal commands, inspect the actual tool catalog. If `rdc_job_run` is available from a matching deployed worker/gateway, prefer it over separate start/status/output calls: supply an argument vector, an explicit working directory, a stable command `idempotency_key`, bounded `wait_ms` (0 to 3000, default 1500) and an `output_limit`. A completed response includes the actual durable `job`, `output` and `complete` fields; verify the exact exit code and whether output was truncated. If `complete` is false, retain the same job ID and use `rdc_job_status` / `rdc_job_output` or `rdc_job_input` without dispatching the command again. The host cloud route still requires `_rdc_request_id` for that mutation. Never ask the owner to open Terminal or paste a command for a supported authorized RDC job; permission and OS restrictions remain in force. The source candidate alone does not establish that this tool is deployed or faster than another connector.

When wait_ms=0 or the bounded wait expires, output may be null; inspect complete and recover the same job ID rather than assuming the output is empty. For interactive jobs, use a zero inline wait or the original durable start route so the serialized gateway can process stdin and cancellation promptly.

For long commands, use `rdc_job_start` with an argument vector, explicit working directory, and stable idempotency key. Retain the job ID and recover it through status/output tools. Output offset zero starts at the beginning; carry `next_offset` forward. An exit code of zero does not make truncated or failed output capture complete evidence. Cancel only the intended authorized job.

Treat queued stdin as admission only. If delivery fails or becomes uncertain, retain the job and input IDs, inspect status/output, and never automatically resend the input or restart the command. Follow [cloud operations](references/cloud-operations.md) for recovery.

## Preserve owner control and report evidence

Use mobile tools only when the connected App advertises them and the selected worker supports them. For phones and tablets, choose an owner-configured profile with `rdc_mobile_list`, start or recover its `mobile-` session, and act through fresh observation IDs and handles. Never submit arbitrary driver endpoints, capabilities, scripts or locators. Physical-device input affects that device's user. Use a separate prepared emulator, simulator or dedicated device when the task must leave the owner's phone alone. Native secure fields require owner input; the browser credential broker does not fill native fields. Preserve screenshot refusals across capture routes. Follow [mobile](references/mobile.md) for lifecycle and uncertain-result recovery.

Honor pause, review, roots, and granted actions. Owner approvals remain outside the agent tool catalog. An authorized shell runs with the worker account's operating-system privileges; application file roots do not create an OS sandbox.

Use headless browser sessions for web work that leaves the user's pointer and focus alone. Native desktop control uses the selected desktop's pointer and focus unless a separate display, desktop, account, or VM is actually configured and verified. The `isolated` label does not provision that environment. Obtain a fresh native screenshot and use its coordinate-scale metadata before input.

Report actual observations separately from implemented adapters, fixtures, and planned support. Preserve authentication and permission boundaries on every platform. Do not claim that local Codex success proves production ChatGPT or Claude rendering, that WebKit proves Safari, or that a phone-sized web dashboard proves native phone control. Measure comparable workflows before asserting a speed advantage. Keep the user's existing working route until the replacement they need is verified.

## Install on any device through Core Connect

Use the existing paired controller for installation requests. Check the [installation guide](https://github.com/TOC-CS/RDC/blob/main/INSTALL.md) and current capabilities. If present, run `~/.local/bin/rdc-install discover` through an authorized job. Pass the returned JSON to `rdc-install resolve "my device name"`. Confirm ambiguous targets. Use Core route selection and the matching native provider. Keep the operation UUID, recover uncertain results without resubmitting and verify the installed version. Offer USB only as an explicit fallback. Discovery alone proves neither install authority nor support. Explain missing vendor approval or package availability precisely.

## Native mobile installation

For “install the latest RDC on my phone” or a tablet update, follow [mobile installation](references/mobile-install.md). Check the selected device for a supported wireless install or native download first. Use USB only if the owner explicitly chooses it. Keep device control setup separate.

## Continue authorized work in Chat

Keep authorized work in the current Chat using available RDC tools. Initiate
a Work or Codex handoff only when the owner explicitly requests it. Recover
unfinished operations and jobs by their original identifiers before starting
replacement work. A bounded wait returning a job ID is a progress state.
Continue bounded status/output recovery and other authorized useful work;
verify exit status, output and required cleanup before reporting completion.
Report a real blocker precisely if no authorized route remains. Never imply
work continues between chat turns unless a persistent job actually runs.

The fixed 100-check rule is retired. Preserve historical ledgers and select
tests needed for the actual change and remaining risk, with exact counts,
meaningful timeouts and safe cleanup. Stop optional testing once sufficient
evidence exists. Keep terminal and touch input as equal mobile priorities.
