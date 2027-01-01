<p align="center">
  <img src="docs/readme/banner.svg" width="880" alt="Juno, in pixel art: the Juno logo next to a search bar that types 'ring counter' and finds IMG_20261014_1612.JPG by the text in the photo">
</p>

<p align="center">
  Spotlight-style search for <b>Windows and macOS</b> that finds your files by what is <b>in</b> them.<br>
  Press <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>L</kbd> on Windows or <kbd>⌥</kbd>+<kbd>Space</kbd> on a Mac. Everything is indexed and searched on your computer.
</p>

<p align="center">
  <a href="https://github.com/shn-riyaz/Juno/releases/latest"><img src="https://img.shields.io/github/v/release/shn-riyaz/Juno?style=flat-square&label=release&color=ff7a59&labelColor=2b1638" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/Windows-10%20%7C%2011-ff7a59?style=flat-square&labelColor=2b1638" alt="Windows 10 and 11">
  <img src="https://img.shields.io/badge/macOS-14%2B_Apple_silicon-ff7a59?style=flat-square&labelColor=2b1638" alt="macOS 14 or newer, Apple silicon">
  <img src="https://img.shields.io/badge/Engine-Rust-ffb38a?style=flat-square&labelColor=2b1638" alt="The engine is written in Rust">
  <img src="https://img.shields.io/badge/MCP-ready-ffb38a?style=flat-square&labelColor=2b1638" alt="Works with MCP clients">
</p>

<p align="center">
  <a href="https://github.com/shn-riyaz/Juno/releases/latest"><img src="https://img.shields.io/badge/Download_for-Windows-ff7a59?style=for-the-badge&labelColor=2b1638" alt="Download for Windows"></a>
  <a href="https://github.com/shn-riyaz/Juno/releases/latest"><img src="https://img.shields.io/badge/Download_for-macOS_(.dmg)-ff7a59?style=for-the-badge&labelColor=2b1638" alt="Download for macOS (.dmg)"></a>
  <a href="#install-on-a-mac"><img src="https://img.shields.io/badge/Mac-install_guide-ffb38a?style=for-the-badge&labelColor=2b1638" alt="Mac install guide"></a>
</p>

<p align="center">
  <a href="docs/ring_compare.mp4"><img src="docs/ring_compare.gif" width="880" alt="Searching 'ring counter': Windows search offers only web results, Juno finds the photo of the whiteboard by the text in it"></a>
</p>

<p align="center"><sub>Real recordings on the same PC. The whiteboard photo is saved as IMG_20261014_1612.jpg: Windows search offers only web results for "ring counter"; Juno reads the text inside the photo.</sub></p>

<p align="center"><img src="docs/readme/divider.svg" width="880" alt=""></p>

<details>
<summary><b>Contents</b></summary>

- [What it does](#what-it-does)
- [Benchmark: Claude with and without Juno](#benchmark-claude-with-and-without-juno)
- [Downloads](#downloads)
- [Install on Windows](#install-on-windows)
- [Install on a Mac](#install-on-a-mac)
- [Use](#use)
- [Connect AI tools (MCP)](#connect-ai-tools-mcp)
- [Command line](#command-line)
- [Development](#development)

</details>

## What it does

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/readme/icon-search.svg" width="40" align="left" alt="">
      <b>Keyword and meaning together.</b><br>
      <code>banker's algorithm</code> finds the slide; <code>kid on a bench in autumn</code> finds the photo.
    </td>
    <td width="50%" valign="top">
      <img src="docs/readme/icon-file.svg" width="40" align="left" alt="">
      <b>Reads inside files.</b><br>
      Word, PowerPoint, Excel, PDF (scans included, through OCR), saved emails (Windows), text, photos and video frames.
    </td>
  </tr>
  <tr>
    <td valign="top">
      <img src="docs/readme/icon-pin.svg" width="40" align="left" alt="">
      <b>Cites where.</b><br>
      Results point to the page, slide, sheet rows or video timestamp, and <kbd>Enter</kbd> opens it there when the app can.
    </td>
    <td valign="top">
      <img src="docs/readme/icon-question.svg" width="40" align="left" alt="">
      <b>Says when it doesn't know.</b><br>
      Weak matches stay hidden behind "Show N weaker matches".
    </td>
  </tr>
  <tr>
    <td valign="top">
      <img src="docs/readme/icon-chat.svg" width="40" align="left" alt="">
      <b>Ask Juno.</b><br>
      Answers from your documents, with citations, using a model on this PC or your Claude / ChatGPT plan.
    </td>
    <td valign="top">
      <img src="docs/readme/icon-plug.svg" width="40" align="left" alt="">
      <b>Works with AI tools.</b><br>
      Claude Code, Codex and other MCP clients can search your files through Juno, and the code in your folders too:
      by what it does, by name, and by what calls it.
    </td>
  </tr>
</table>

## Benchmark: Claude with and without Juno

Claude Sonnet 5.5 answered 109 questions about 1,080 synthetic personal, work and college files, once using
Juno's MCP tools and once using Claude Code's own Glob, Grep, Read and shell.

| | With Juno | On its own |
| --- | :---: | :---: |
| Questions answered correctly | **97%** | 91% |
| Tokens per question | **20k** | 58k |

<p align="center"><img src="docs/bench-accuracy.png" width="880" alt="Questions answered correctly: 97% with Juno, 91% on its own"></p>
<p align="center"><img src="docs/bench-tokens.png" width="880" alt="Tokens per question: 20k with Juno, 58k on its own"></p>
<p align="center"><img src="docs/bench-question-types.png" width="880" alt="Question types where the two differed"></p>

<p align="center"><img src="docs/readme/divider.svg" width="880" alt=""></p>

## Downloads

Every build is on the [Releases page](https://github.com/shn-riyaz/Juno/releases/latest), under **Assets**.
The installers are too large for the repository itself, so they live there rather than in a folder of the code.

| Platform | File | Use it for |
| --- | --- | --- |
| 🪟 Windows 10/11 (64-bit) | `Juno-<version>-win64.zip` | Unzip and run `Juno.exe` (about 94 MB). |
| 🍎 macOS 14+ (Apple silicon) | `Juno-<version>-macos-arm64.dmg` | Open it and run **Install Juno** (about 350 MB, search model included). |
| 🍎 Intel Macs, macOS 12 and 13 | `Juno-0.2.5-macos-universal.dmg` | The last version that runs there, on the [0.2.5 page](https://github.com/shn-riyaz/Juno/releases/tag/v0.2.5). |

## Install on Windows

Download `Juno-<version>-win64.zip` from [Releases](https://github.com/shn-riyaz/Juno/releases), unzip it somewhere it
can stay (for example `%LOCALAPPDATA%\Programs\Juno`) and run `Juno.exe`. It needs no Python and no installer: the zip
holds the app, the [llama.cpp](https://github.com/ggml-org/llama.cpp) engine (with `ggml-rpc.dll` left out) and the
models that read text in pictures. Text in videos needs [ffmpeg](https://ffmpeg.org) on your PATH.
Juno adds itself to the Start menu the first time it starts.

> [!WARNING]
> **Windows may stop Juno the first time: "Windows protected your PC".** Juno isn't code-signed yet (a certificate costs
> money every year), and Microsoft Defender SmartScreen warns about any new app it doesn't recognize. The message means
> "unknown publisher"; it doesn't mean a virus was found. Click **More info**, then **Run anyway**:

<p align="center">
  <img src="docs/media/windows-warning-1.svg" width="400" alt="Illustration of the Windows message, with More info highlighted: click it first">
  <img src="docs/media/windows-warning-2.svg" width="400" alt="Illustration of the same message after More info, with Run anyway highlighted: click it next">
</p>

On 18 December 2026, VirusTotal ran an earlier release (the Juno 0.2.2 zip) through 66 virus scanners, Microsoft's
included. None flagged it:
[full report](https://www.virustotal.com/gui/file/f1d56c698a4452db44c55d79bee53ba38f842d4ebd32d1cb62d5f7f483a0eb49).
Newer releases should be verified against their own SHA-256 in the release notes; `ggml-rpc.dll` is excluded from the
Windows package.

<p align="center">
  <a href="https://www.virustotal.com/gui/file/f1d56c698a4452db44c55d79bee53ba38f842d4ebd32d1cb62d5f7f483a0eb49"><img src="docs/media/virustotal-0.2.2.png" width="640" alt="VirusTotal report for the Juno 0.2.2 zip: 0 of 66, no security vendors flagged this file as malicious"></a>
</p>

Download Juno only from [Releases](https://github.com/shn-riyaz/Juno/releases), and check the zip against the SHA-256
in its release notes: `Get-FileHash .\Juno-<version>-win64.zip` in PowerShell. Leave your antivirus on: if it names a
specific threat, don't run the file and [open an issue](https://github.com/shn-riyaz/Juno/issues). With Smart App
Control turned on there is no **Run anyway**, so Juno can't run on that PC until it is signed.

First-run setup asks which folders to search and offers two downloads, each checked by SHA-256: the search model
(about 300 MB, for search by meaning) and the picture search model (about 1 GB, recommended, to find photos by what they
show). Search by name and text works while they download, and both are also in Settings → Advanced → Model files.

To remove Juno, run `Uninstall-Juno.cmd` in its folder. It asks before deleting your settings, index and saved keys, and
never touches the files Juno searched.

<details>
<summary><b>Coming from Juno 0.1.0</b></summary>

0.1.0 was the Python app. 0.2.0 is the same app rewritten in Rust: it starts in a fraction of a second, uses less
memory, and keeps your settings, search index and chats (they stay in `%LOCALAPPDATA%\Juno`). Quit the old Juno from its
tray icon, delete its folder, and run the new `Juno.exe`. Two things to do once:

- The 0.1.0 zip had the search model inside it. Download it again in Settings → Search (or Advanced → Model files).
- If you connected AI tools, open Settings → AI tools and click **Update** next to each one.

</details>

<details>
<summary><b>Build it yourself</b></summary>

The Windows app is in `rust/` (see `docs/RUST_REWRITE.md`). Build it with `rust\cargo.cmd build --release` (it sets up
the Visual Studio tools that MuPDF's C code needs), then make the release folder and zip:

```
python packaging\build-windows.py --llama <llama.cpp b12318 Vulkan folder> --ocr <folder with the OCR models>
```

The Python app in `juno/` still runs on Windows from source (`Setup-Juno.cmd`, Python 3.11 or newer).

</details>

No administrator rights needed. Juno starts hidden in the tray when you sign in (turn this off in Settings).

## Install on a Mac

Juno needs a Mac with Apple silicon (M1 or newer) and macOS 14 or newer. On an Intel Mac, or macOS 12 or 13, use
[0.2.5](https://github.com/shn-riyaz/Juno/releases/tag/v0.2.5), the last version that runs there.

### One command (recommended)

Open **Terminal**, paste this line and press Return. Run it again later to update.

```bash
curl -fsSL https://raw.githubusercontent.com/shn-riyaz/Juno/main/install.sh | bash
```

It puts the newest `Juno.app` in `/Applications` (or `~/Applications`) and opens it. A file downloaded this way isn't
quarantined, so macOS doesn't stop it. On an older Mac it installs 0.2.5. `JUNO_VERSION=1.2.3` picks a version, and a
`.dmg` you already have works too:

```bash
curl -fsSL https://raw.githubusercontent.com/shn-riyaz/Juno/main/install.sh | bash -s -- ~/Downloads/Juno-3.0.0-macos-arm64.dmg
```

### By hand

Download `Juno-<version>-macos-arm64.dmg` from [Releases](https://github.com/shn-riyaz/Juno/releases/latest), open it,
double-click **Install Juno** and slide the icon.

> [!WARNING]
> **macOS will stop the installer the first time.** Juno isn't signed with an Apple Developer certificate (it costs money
> every year), so macOS can't tell who made it. Right-click **Install Juno** → **Open** → **Open**. If there is no Open
> button, as on macOS 15 and newer, go to System Settings → Privacy & Security → **Open Anyway**.

### On a Mac

<p align="center"><img src="docs/media/mac-search.png" width="760" alt="Juno on a Mac: searching 'budget' finds budget-review.docx, with a preview and Open, Show in Finder, Copy Path, Share and Ask Juno About This"></p>

<kbd>⌥</kbd>+<kbd>Space</kbd> brings up the Juno window from anywhere, and Juno stays in the menu bar when you close it.
The search model and the models that read text in pictures come inside the app. The picture search model (about 1 GB) is
in Settings → Models.

The Mac app is new in 3.0.0 and doesn't have everything the Windows app has yet: no quick panel, no chat history list, no
clipboard memory, no "find similar", and a moved file is read again. [docs/MAC_PARITY.md](docs/MAC_PARITY.md) keeps the
list.

Settings, the index and the log are in `~/Library/Application Support/Juno`. To remove Juno, quit it from the menu bar
and delete `Juno.app` and that folder.

<details>
<summary><b>Memory use on a Mac</b></summary>

On a Mac Juno plans to stay within 25% of the installed memory (it normally uses about 1 GB). When that budget is small
it drops the picture search first, then shortens the answer model's context, and it declines to load the answer model
if even that does not fit. Change the share with `"memory_limit_percent"` in `settings.json`.

</details>

<p align="center"><img src="docs/readme/divider.svg" width="880" alt=""></p>

## Use

- **Track folders:** Settings → Folders → Add a folder… (on a Mac: **Folders** in the sidebar). New,
  changed and deleted files are picked up automatically. On Windows the same page shows how far indexing is, and a
  notification says when files are ready to search (there is a switch for it there).
  For privacy Juno won't track whole drives, your user folder, Windows, Program Files or AppData, and it skips hidden
  files and anything that looks like keys or passwords.
- **Search:** type, then Enter to open.
- **Ask:** pick the model at the top right: on this PC, Claude (Pro/Max), ChatGPT (Plus/Pro), an API key, or any
  OpenAI-compatible server. With a cloud model only your question and the passages found for it are sent, after you
  allow it once per provider.

| | Windows | macOS |
| --- | --- | --- |
| Open Juno | <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>L</kbd> | <kbd>⌥</kbd>+<kbd>Space</kbd> |
| Open the selected result | <kbd>Enter</kbd> | **Open** |
| Show it in its folder | <kbd>Ctrl</kbd>+<kbd>Enter</kbd> | **Show in Finder** |
| Filter by kind | <kbd>Alt</kbd>+<kbd>1</kbd> … <kbd>Alt</kbd>+<kbd>7</kbd> | the buttons under the search bar |
| Filter by date | <kbd>Alt</kbd>+<kbd>D</kbd> | |
| Search | | <kbd>⌘</kbd>+<kbd>1</kbd> or <kbd>⌘</kbd>+<kbd>K</kbd> |
| Ask | <kbd>Tab</kbd>, or the **Ask Juno** button in the search bar | <kbd>⌘</kbd>+<kbd>2</kbd> |
| Copy the path | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>C</kbd> | **Copy Path** |
| Look for changed files | <kbd>Ctrl</kbd>+<kbd>R</kbd> | <kbd>⌘</kbd>+<kbd>⇧</kbd>+<kbd>R</kbd> |
| New chat, chat history | <kbd>Ctrl</kbd>+<kbd>N</kbd>, <kbd>Ctrl</kbd>+<kbd>H</kbd> | **New Chat** |
| Settings | <kbd>Ctrl</kbd>+<kbd>,</kbd> | <kbd>⌘</kbd>+<kbd>,</kbd> |
| Hide the panel | <kbd>Esc</kbd> | |

On Windows, change the shortcut in Settings → General (or in setup). On a Mac, Settings → Shortcuts changes
the others; <kbd>⌥</kbd>+<kbd>Space</kbd> is fixed for now.

### Only on Windows

- **Attach by meaning:** press the shortcut while a program's Open or Save window is up, find the file, and press Enter:
  Juno puts it in that window. Or drag a result out with **Drag out**.
- **The folder you're in:** with File Explorer in front, `in:here` (or the **in:** button) searches that folder only, and
  Ask Juno then answers from it only.
- **Right-click menu** (Settings → Advanced, off by default): **Ask Juno about this** for one or several files or a
  folder, and **Find similar files in Juno**. On Windows 11 they are under **Show more options**.
- **Clipboard and screenshot memory** (off by default): copied text, and screenshots that Windows saves in
  Pictures\Screenshots, can be found again under **Clips**, and by AI tools you allow. What password managers mark as
  private and text that looks like a key are never kept; entries expire after 30 days (you can change that), and one
  click clears them. A screenshot that Windows doesn't save as a file isn't seen.
- **Bookmarks and sticky notes** (off by default): Chrome, Edge and Brave bookmarks and Microsoft Sticky Notes show up
  below your files. AI tools never get them.
- **Moved and renamed files** keep what was read from them, also between tracked folders.
- **Out of the way:** background indexing runs on efficiency cores on Windows 11, and waits while a full-screen app, a
  presentation or a call in Zoom, Teams, Discord and similar apps is on.
- **One engine for all AI tools:** while Juno runs, every connected tool is answered by it. Each tool keeps its own
  permission, and **Pause AI access** in the tray menu stops them all.

## Connect AI tools (MCP)

Open **Settings → AI tools** and click **Connect** next to your tool. Juno finds Claude Code, Codex, Claude Desktop,
Cursor, VS Code / VS Code Insiders (Copilot), Windsurf and Gemini CLI, and adds itself through the tool's own `mcp add`
command or its MCP settings file (only Juno's entry is changed, the original file is kept as `*.before-juno`, and a
file with comments is left alone). It then starts the server exactly as the tool will and checks that it answers.
Restart the tool if it is open. For any other MCP tool, **Copy** gives the entry to paste:

```json
{ "mcpServers": { "juno": {
  "command": "C:\\Users\\you\\AppData\\Local\\Programs\\Juno\\Juno.exe",
  "args": ["--mcp"],
  "env": {} } } }
```

Read-only tools, for tracked folders only:

| Tool | What it does |
| --- | --- |
| `search_files` | Searches your tracked files by keyword and by meaning, and returns passages with where in the file they are. |
| `read_passage` | Reads the indexed text of one file, starting at the passage a search found. |
| `search_code` | Searches the code in them (Python, JavaScript, TypeScript, Go, Rust, Java, C, C++, C# and more), combining search by meaning, keywords and symbol names. Each match comes with its file, line range, snippet, and its callers and callees (Python, Rust, TypeScript, JavaScript, Go and C#). |

`search_code` is on by default; turn it off under Settings → Search → Search code. Juno asks before a tool's first
search, and logs every call to `mcp_calls.jsonl`.

## Command line

From a source checkout, the Python app:

```
python -m juno --track "C:\Users\me\Documents\Reports"
python -m juno --search "budget approved"
python -m juno --status
```

The Rust build has `juno-rs` for the same work (`juno-rs index`, `juno-rs search "budget approved"`); run it without
arguments for the list. `juno-rs` is built from source (`rust\cargo.cmd build --release`) and is not included in the
Windows release zip.

<p align="center"><img src="docs/readme/divider.svg" width="880" alt=""></p>

## Development

```
rust\cargo.cmd test --release
.venv\Scripts\python -m unittest discover -s tests -v
```

`rust/parity/` holds the scripts that compare the Rust app with the Python one on the same files.

Data, settings, index and logs live in `%LOCALAPPDATA%\Juno` (override with `JUNO_HOME`).
Search is SQLite FTS5 (BM25) plus EmbeddingGemma 2 vectors, merged by reciprocal-rank fusion; `juno/rag.py` describes how answers are built.

### Where things are in this repository

| Path | What it is |
| --- | --- |
| `rust/` | The engine both apps use, `juno-core` (indexing, search, answers, the MCP server), the Windows app `juno-app` (the panel, in Slint) and `juno-cli` (`juno-rs`, which the Mac app runs). |
| `UI/JunoApp/` | The Mac app, in SwiftUI. |
| `installer/` | The **Install Juno** window in the Mac `.dmg`. |
| `juno/` | The older Python app: the Mac version up to 0.2.5, and the reference the Rust app is checked against. |
| `install.sh` | Mac installer and updater: downloads the newest version that runs on that Mac, or installs a `.dmg`/`.zip` you pass it. |
| `packaging/build-dmg.sh` | Builds `Juno.app` on a Mac and makes the `.dmg`; `packaging/test-dmg.sh` tests it. |
| `packaging/build-windows.py` | Makes the Windows release folder and zip from the Rust build. |
| `packaging/build.cmd` | Builds the Python app's Windows folder (before 0.2.0). |
| `.github/workflows/release-mac.yml` | Builds and tests the Mac `.dmg` on GitHub and attaches it to the release when a `v*` tag is pushed. |
| `tests/` | Unit tests (`tests/serve_test.py` drives the engine the way the Mac app does). |
| `docs/` | The project site, plus the README's images (`docs/readme/` holds the pixel-art banner, icons and dividers). |

### Cut a release

Set the version in `rust/Cargo.toml`, then push a tag with the same number:

```
git tag v1.2.3 && git push origin v1.2.3
```

[.github/workflows/release-mac.yml](.github/workflows/release-mac.yml) builds the Mac app on GitHub, runs its tests and
attaches `Juno-1.2.3-macos-arm64.dmg` to the release (a draft if there is none yet). Run it by hand from the Actions tab
to get the `.dmg` without a release. To build on your own Mac:

```
./packaging/fetch-ocr.sh
JUNO_MODELS=/path/to/models ./packaging/build-dmg.sh
```

`JUNO_MODELS` is a folder with `embeddinggemma-2/embeddinggemma-2-text-q8_0.gguf` in it.

The Windows zip is built on a Windows PC (see [Build it yourself](#install-on-windows)) and attached to the same release:
`gh release upload v1.2.3 dist\Juno-1.2.3-win64.zip`. The app compares its version with the
newest release to say when a newer Juno is out.

<p align="center"><img src="docs/readme/divider.svg" width="880" alt=""></p>

## Contributors

<a href="https://github.com/shn-riyaz/Juno/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=shn-riyaz/Juno" alt="Contributors to Juno">
</a>
