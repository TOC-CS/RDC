# Get started with RDC

**TOC EQUIP by TOC Ministries** · [Overview](README.md) · [Download Alpha 16](https://github.com/TOC-CS/RDC/releases/tag/v0.1.0a16)

You need an Apple silicon Mac running macOS 26 or later, Python 3.11 or newer and a compatible AI assistant. We tested Python 3.14. This preview runs from your assistant or Terminal. It does not add a separate window to the Dock.

## Install RDC and Core Connect together

On the [release page](https://github.com/TOC-CS/RDC/releases/tag/v0.1.0a16), download the file ending in `.whl`. This one file contains RDC, Core Connect and the native device controls. Keep it in Downloads. The source ZIP is for reading the code.

For a new setup, open Terminal and paste this block. It checks the download, installs RDC in its own folder and creates a workspace for sample files. Internet access is required for Python dependencies.

```sh
(
  set -eu
  cd "$HOME/Downloads"
  file="rdc_agent_workspace-0.1.0a16-py3-none-macosx_26_0_arm64.whl"
  printf '%s  %s\n' 'bd13ba192a7db1d5e655465b08983671c12a09641f07718b00c82d8c3266e776' "$file" | shasum -a 256 -c -
  app="$HOME/RDC-Alpha16"
  test ! -e "$app" || { echo "RDC-Alpha16 already exists. Keep your current installation."; exit 1; }
  python3 -m venv "$app"
  "$app/bin/python" -m pip install "./$file"
  mkdir -p "$HOME/RDC-Workspace"
  "$app/bin/rdc" init --state-dir "$app/state" --root "$HOME/RDC-Workspace"
  printf 'RDC program  %s\nRDC settings  %s\n' "$app/bin/rdc" "$app/state"
)
```

If you already run RDC, keep your current settings and any unfinished jobs. This preview uses its own folder. It will not switch your existing connection to the new version.

## Connect your assistant

For an assistant that supports local MCP tools, add one server named **RDC**. MCP is a way for your assistant to call tools on your computer. Use the program and settings paths printed above. Enter three arguments in order, `stdio`, `--state-dir` and the settings path.

If your app accepts JSON, replace both example paths with the ones from Terminal.

```json
{
  "mcpServers": {
    "rdc": {
      "command": "/Users/yourname/RDC-Alpha16/bin/rdc",
      "args": ["stdio", "--state-dir", "/Users/yourname/RDC-Alpha16/state"]
    }
  }
}
```

Save a short file named `hello.txt` inside **RDC-Workspace**. Ask your assistant to list the folder and read that file. If the assistant cannot find it, check both paths and restart the connection.

## Using ChatGPT

If you already have the private RDC connection, keep it. Ask ChatGPT which computer and RDC version are connected and whether device-specific tasks are available. A local installation alone cannot enable a hosted ChatGPT connection. Keep the connection private. Never paste a pairing code into an issue.

## Optional features

Browser work needs a browser installation. Phone and tablet control requires a supported device adapter and permission on that device. A phone can be connected while its screen controls are unavailable. This release covers the Mac package. It does not install software on your phone.

## About this repository

The [RDC source](rdc/) shows how the desktop tools work. The [tests](tests/) include examples of following a task on the same computer. The published Mac package adds compiled native components. Use the download for a working installation. Read [Permissions and privacy](SECURITY.md) before you allow commands or screen input.
