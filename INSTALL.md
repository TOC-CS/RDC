# Set up RDC on your Mac

**TOC EQUIP by TOC Ministries** · [Overview](README.md) · [Alpha 21 downloads](https://github.com/TOC-CS/RDC/releases/tag/v0.1.0a21)

**Using RDC in ChatGPT for browser tasks?** Follow the [ChatGPT browser guide](browser/). You can skip this desktop installation.

RDC includes Core Connect. The installer checks your Mac, downloads the matching package, verifies it and builds one app. It leaves your existing RDC connection in place.

## What you need

| Mac | Minimum system |
| --- | --- |
| Apple silicon | macOS 26 |
| Intel | macOS 12 |

This development preview needs Python 3.11 or newer, Apple's Command Line Tools for Xcode and an internet connection. The current browser changes were tested on Apple silicon. Intel packaging retains the prior native components. Physical Intel testing remains open.

## Install the app

### Download and run setup

1. [Download the setup files](https://github.com/TOC-CS/RDC/releases/download/v0.1.0a21/RDC-Mac-Alpha21.zip) and open the ZIP in Downloads. Leave the folder named **RDC-Mac-Alpha21**.
2. Open Terminal. Paste these two lines and press Return.

```sh
cd "$HOME/Downloads/RDC-Mac-Alpha21" &&
python3 macos/install.py
```

If you have several Python versions, use `python3.14` in place of `python3`. The setup stops if the version folder already exists. Keep that folder if you have work in progress. The app uses a separate folder for your settings and job history.

### Open RDC

In Finder, choose **Go**, then **Home**. Open **RDC-Alpha21** and double-click **RDC**. Keep the app in this folder.

When you see **RDC is ready on this Mac**, choose **Open workspace**. Put a sample file called `hello.txt` in that folder. If you already have a folder named **RDC-Workspace** in your home folder, review its contents before connecting an assistant.

## Browser setup

These steps apply only to the optional Mac worker. For a dedicated Chromium session, install the browser extra in the app runtime and download the Chromium headless shell. On a compatible Mac, run the following after setup.

```sh
runtime="$HOME/RDC-Alpha21/RDC.app/Contents/Resources/runtime/bin/python"
"$runtime" -IB -m pip install "playwright>=1.55,<2" &&
"$runtime" -IB -m playwright install chromium --only-shell
```

Start a browser session, observe the intended page, and send `Meta+t` or `Control+t` with the current observation ID. Use the new session ID to navigate the second tab. Check the list for popups. Tabs within that context share the site session. An independent browser start creates a fresh context.

The workspace installer uses local standard input and output. In the native worker mode, existing Chrome tabs require the paired macOS service, the native Rust selector and a time-limited owner grant. They remain unavailable in the workspace profile. Keep passwords, cookies and private profile files on the device.

## Connect your assistant

Choose **Copy assistant settings** in RDC. Add the **rdc** entry to your assistant's local MCP settings. MCP is how a compatible assistant asks RDC to work on your Mac. Keep the settings for any other tools you use. The same settings are in **MCP.json** next to the app.

Ask your assistant to list the workspace and read `hello.txt`. You can close the window after setup. The assistant starts the same app when it needs a connection. Command access starts off.

## Checking a paired computer in ChatGPT

Keep your existing private RDC connection. Ask ChatGPT which computer and version are active and whether device-specific tasks are available. Your local app and the computer connected to ChatGPT can run different versions. A successful check in the window only confirms the local installation.

The desktop setup leaves the shared connection and any running jobs alone. Never post pairing codes or connection settings in a public issue.

## Optional features

Browser tasks require a supported browser. Interacting with a phone screen requires a configured device adapter and permission on the phone. This package runs on your Mac. It does not install anything on your phone.

## For developers

The [Mac installer](macos/) selects one [release package](https://github.com/TOC-CS/RDC/releases/tag/v0.1.0a21). The files ending in `.whl` contain the desktop runtime, the compiled Rust Core Connect component and device controls. For an existing Python environment, choose `arm64` for Apple silicon or `x86_64` for Intel and check the file against **SHA256SUMS**. The installer checks this automatically.

The [desktop source](rdc/) and [tests](tests/) show how to follow tasks on the same computer. Read [Permissions and privacy](SECURITY.md) before allowing commands or screen input.
