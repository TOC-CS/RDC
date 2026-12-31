# Browser access from ChatGPT

When RDC is installed in ChatGPT and ChatGPT has access to a browser, start in the chat. No RDC desktop installation, local service or native Chrome grant is required for this workflow.

> Open the RDC GitHub page in a new tab. Keep my current page open and tell me which page loaded.

For a signed-in account, use the browser connection that already has access to that account. For example, ChatGPT can reach an open tab through its authorized Chrome extension. A separate hosted browser uses its own sign-in. Installing a plugin does not grant access to a local profile. Availability and permissions can differ between a live chat and a scheduled run.

## How RDC chooses the tab

| Situation | Behavior |
| --- | --- |
| One matching tab | Claim that tab through ChatGPT Browser and verify its address again. |
| Several matches | Stop until the exact tab is clear. |
| A new tab is requested | Open one tab, navigate once and verify the result. |
| A reel is in use by another session | Leave the original alone. An explicitly permitted inspection can open one read-only copy of a verified public-format reel address in the same browser. |
| A website redirects to sign-in | Stop and verify the account before continuing. |
| A permission is denied | Respect the refusal. |
| A command times out | Check the original tab and outcome before considering further work. |

A link to a specific comment or reply must match exactly. The selector can ignore recognized tracking parameters only on generic numeric Facebook reel links. It checks both the selected address and the result. An inspection copy exposes only a snapshot, an address, a tab identifier and a way to close that copy.

## Checking a discussion

Confirm the active account, post and parent comment in a fresh view. Check for existing responses and unsent drafts. If the thread is still loading, wait for the original operation to settle. A partial list of comments cannot establish full coverage. Sending or moderating requires the user's authority. Confirm any completed action in the live thread before proceeding. Leave uncertain actions pending for review.

## Developer checks

[The selector](direct-browser.js) is the browser helper shipped in the RDC 1.0.12 ChatGPT plugin. The host supplies its authorized browser object. The helper contains no login, network client or background service. The plugin and the [optional Mac workspace](../INSTALL.md) have separate version numbers.

For an offline check with Node.js 22 or newer, run the following from the repository root.

```sh
node browser/direct-tests.cjs
```

The tests simulate browser responses without opening a profile, visiting a site or sending messages. End users do not need Node.js for the ChatGPT workflow.
