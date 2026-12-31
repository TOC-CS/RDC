<div align="center">
  <img src="rdc/assets/rdc-logo.png" width="132" alt="RDC">
  <h1>RDC · Remote Desktop Commander</h1>
  <p><strong>TOC EQUIP</strong> by <strong>TOC Ministries</strong></p>
  <p>Ask your AI assistant to find files, organize projects and run tasks on your Mac.</p>
  <p><a href="INSTALL.md"><strong>Get started</strong></a> · <a href="https://github.com/TOC-CS/RDC/releases/download/v0.1.0a21/RDC-Mac-Alpha21.zip"><strong>Download for Mac</strong></a> · <a href="INSTALL.md#connect-your-assistant"><strong>Connect an assistant</strong></a></p>
</div>

**One app for your Mac.** RDC includes Core Connect, the part that checks which computer should handle a task. You install RDC once. There is no separate Core Connect app to set up.

The [Alpha 21 preview](https://github.com/TOC-CS/RDC/releases/tag/v0.1.0a21) is for **Apple silicon and Intel Macs**. The installer chooses the right download for your Mac. Open RDC to check your workspace and copy the settings for your local AI assistant. ChatGPT access uses an existing private connection and depends on the tools enabled there.

<p align="center"><img src="macos/RDC.jpg" alt="RDC on a Mac with Core Connect ready and buttons to open the workspace and copy assistant settings" width="598"></p>

## What can I do with RDC?

Imagine you recorded a Sunday service. The recording, sermon notes and slides are in different folders. You want to know what is ready to publish.

> “Find the recording, notes and slides for Sunday's service. Make a list of anything missing. Show me the list before you move anything.”

RDC gives a compatible assistant access to the folders you select. The assistant can search those folders, read the files and show you what it found. You decide what happens next.

| Ask your assistant to… | How RDC helps |
| --- | --- |
| “Find the latest copy of my proposal.” | Search by name or by words inside your files. |
| “Sort these photos by project.” | Review a proposed folder structure and approve the changes you want. |
| “Check the links on our website.” | Use an optional browser that runs separately from your usual tabs. |
| “Run the build and show me the result.” | Start a command, keep its output and return to the same job later. |
| “Show me what the app looks like on my test phone.” | View a test device after you configure a supported adapter and grant access. |

## Browser tabs in Alpha 21

Ask RDC to open a second tab, compare the two pages and leave the first one open. Each tab has its own session ID. A link that opens another tab appears in the session list. Closing the first tab leaves the second one available.

On long discussion pages, RDC gives visible editors and menus priority. It reports when part of a page falls outside the scan. If a click goes through and the next observation fails, inspect the original thread before doing anything else. A click alone cannot confirm that a reply appeared.

The [optional browser setup](INSTALL.md#browser-setup) uses an isolated profile. Signed-in Chrome control requires a separately configured, locally authorized Mac worker with the native tab selector. The local workspace installer keeps that access off.

## Keep track of a task

Suppose you ask your assistant to build a project on your Mac. With the device controls available, RDC checks that the request names the right computer before it starts. If you lose the connection, your assistant can use the same task number to check what happened and read the output. You can pick up where you left off without starting a second build.

## How fast is it?

| Task | Typical local time |
| --- | ---: |
| Read a 4 KB text file | **7 milliseconds** |
| List a folder containing 35 sample files | **10 milliseconds** |

We measured each task 30 times on an Apple M4 Mac running macOS 26.6.2 with RDC Alpha 16 already connected. The table shows rounded medians. Your total wait also depends on the assistant, your network and the work you ask it to do.

[Watch the 53-second Mac walkthrough](https://www.tribeofchristians.com/equip/apps/rdc/walkthrough.mp4) to see RDC read a recording schedule and find a line in project notes.

## Try it

1. [Install RDC](INSTALL.md), open the workspace and add a few sample files.
2. Connect your assistant and ask it to list the files in that folder.
3. Ask for a summary of a file you choose. Review the result before giving access to more of your work.

RDC is free to use. Your AI provider may charge for its service and may receive content that RDC reads for it.

[Download RDC](https://github.com/TOC-CS/RDC/releases/tag/v0.1.0a21) · [Permissions](SECURITY.md) · [Privacy policy](https://www.tribeofchristians.com/equip/apps/rdc/privacy/) · [Terms of use](https://www.tribeofchristians.com/equip/apps/rdc/terms/) · [MIT license](LICENSE)
