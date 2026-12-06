# 🗂️ **Code File Wrapper**

<p align="center">
  <b>Prepare a focused, local source context for your next coding task. 🚀</b> <br>
  <i>Search, inspect, select, and package project files in a persistent desktop window—or use the compatible CLI.</i>
</p>

<p align="center">
  <img alt="GitHub repo size" src="https://img.shields.io/github/repo-size/multiplex55/code-file-wrapper">
  <img alt="GitHub stars" src="https://img.shields.io/github/stars/multiplex55/code-file-wrapper?style=social">
  <img alt="GitHub license" src="https://img.shields.io/github/license/multiplex55/code-file-wrapper">
  <img alt="Rust Version" src="https://img.shields.io/badge/Rust-Edition%202021-orange">
</p>

---

## 📌 Version  
- **Latest Release:** `1.1.0`  
- **Author:** `Multiplex55`  
- **License:** MIT  
- **Platform:** 🖥 Windows and Linux

---

## ✨ Features  

✅ Persistent native GUI with project tree, source preview, repository search, package preview, and explicit Generate actions
✅ Search content, phrases, filenames, relative paths, regular expressions, multiple terms, and Rust declarations
✅ Add matching files or deliberate excerpts without selecting anything just by typing a query
✅ Virtualized tree and search results; folder and result actions include eligible offscreen entries
✅ Fact-based project summaries, duplicate analysis, Rust detail modes, original-line annotations, and reusable task instructions
✅ Safe defaults for common build/dependency exclusions, project `.gitignore` rules, protected filenames, and generated outputs
✅ Legacy CLI, profiles, tagged output, file-type groups, and literal presets remain available
✅ Shared generation and rendering foundation for GUI and CLI
✅ Local, provider-independent operation: no AI service, source upload, telemetry, or source modification

---

## 📥 Installation

### Prerequisites  
- 🦀 [Rust](https://www.rust-lang.org/tools/install) installed

### Build From Source  
```sh
git clone https://github.com/multiplex55/code-file-wrapper.git
cd code-file-wrapper
cargo build --release
```

---

## 📦 Dependencies

| Crate           | Purpose                                      |
|----------------|----------------------------------------------|
| `eframe`        | Native GUI framework                        |
| `rfd`           | Native file/folder picker                   |
| `clipboard-win` | Clipboard access (Windows-only)             |
| `windows`       | Win32 filesystem and file-manager integration |
| `serde`         | JSON serialization for preset + filetypes   |

---

## 🚀 Usage

### Launch GUI  
Running the binary without arguments launches the GUI.

```sh
./target/release/code-file-wrapper
```

You can also launch the GUI explicitly from an installed binary:

```sh
code-file-wrapper gui
```

### GUI Actions  
- Load a project by entering a path, using the native folder picker, dropping a folder, or reopening a recent directory
- Browse an interactive tree and read-only preview; individual supporting or extensionless files can be selected
- Search the eligible project independently of the tree filter and current selection
- Compose task instructions, inspect the assembled package, and explicitly **Generate** or **Generate & Copy**
- The destination defaults to `tags_output.txt` relative to the launch directory; the window stays open for another iteration

### GUI Defaults

The GUI is a single-project context builder, not a multi-repository workspace. Its recommendations and formatting defaults are deliberately separate from legacy CLI/profile behavior.

| Setting | GUI default |
| --- | --- |
| Project selection | Auto-detected source and useful supporting files; manual file and folder choices remain independent |
| Discovery | Recursive background discovery |
| Exclusions | Smart recommendations and project `.gitignore` rules enabled |
| Project summary | Standard |
| Source detail | Full source; original-line annotations off |
| Duplicate analysis | Analyze exact duplicates among selected files; omission off |
| Repository search | Literal content across the entire eligible project; whole-file coverage |
| Excerpt radius | 20 surrounding lines on each side when excerpt selection is enabled |
| Recent projects | Up to 20 successfully loaded roots |

Searching, filtering, sorting, collapsing, or scrolling does not change selection. Search results are added or used to replace selection only after an explicit selection action. Folder operations and “all filtered results” apply to their complete eligible model sets, not only the rows currently visible.

### Search, Detail Modes, and Limits

Search modes include literal content, exact phrase, filename, relative path, regular expression, all/any terms, and Rust declaration/identifier search. A normal literal query containing spaces remains one phrase. Rust symbol results classify local declarations and show textual identifier occurrences; they do not resolve callers or references. Other languages and unsupported Rust syntax use a labeled text fallback.

| Capability | Supported behavior |
| --- | --- |
| Full source / Path only | Available for eligible readable text / files, respectively |
| Compact / Code outline / Public interface | Syntax-aware Rust (`.rs`) support; unsupported or malformed syntax visibly falls back to Full |
| Excerpts | Full, Compact, or Path only; ranges retain original lines and a source fingerprint |
| Project dependency detail | Bounded declarations from `Cargo.toml` and `package.json`; not a resolved dependency graph |

Project summaries can be Disabled, Compact, Standard, or Detailed. Compact mode removes only blank lines between Rust items when safe; Outline and Public interface are syntax-based views with explicit omissions and Full-source fallback when unsupported. Public interface is not compiler-resolved visibility or an ABI guarantee.

Search and preview are bounded rather than whole-repository source caches: the default per-file content-search and preview limit is 256 KiB, an explicit one-file retry can search up to 8 MiB, and one query reads at most 128 MiB in total. A search examines at most 50,000 candidates, returns at most 2,000 matching files, and keeps at most 24 occurrence snippets per file. Regex matching skips lines over 8 KiB; queries are limited to 4,096 bytes and 16 distinct terms. Skipped, capped, interrupted, or unreadable inputs are reported as incomplete rather than as “no match.” These are implementation bounds, not performance guarantees.

### Local Safety and Compatibility

- Project manifests and repository instructions are treated as data; the application never executes them, edits source, calls an AI provider, or uploads source. Export and clipboard actions are initiated locally by the user.
- Common dependency/build/cache trees are pruned using project evidence and exclusion rules. Git internals, unsafe paths, symbolic links, junctions/reparse points, known artifacts, and likely credential filenames are protected by non-ordinary-override checks. Searching known excluded content requires explicit confirmation, remains search-only, and never recursively opens a pruned subtree.
- Protected filename checks (for example `.env` and private-key names/extensions) are safeguards, not secret detection. An example environment file may still contain sensitive values; review selected content before sharing it.
- The app validates source/output identities, excludes known outputs from discovery/search, and writes a complete result through a temporary sibling before publication. It does not intentionally overwrite a source or publish a partial package. Filesystem identity checks cannot eliminate races with an external process changing paths during an operation, especially on network or unusual filesystems.
- Discovery, search, preview, and export run off the UI thread with bounded event/result handling. The catalog retains project metadata, not a copy of every source body. Cancellation is cooperative and an individual operating-system filesystem call may not be interruptible.
- Invalid UTF-8, binary, oversized, changed, or unreadable content is not silently decoded or treated as complete. Review the displayed skip reasons and completeness status before relying on a package.

The GUI stores recents/window preferences in a versioned per-user settings file (`%LOCALAPPDATA%\code-file-wrapper\gui-v1.json` on Windows, or `$XDG_CONFIG_HOME/code-file-wrapper/gui-v1.json` / `~/.config/code-file-wrapper/gui-v1.json` on Linux). Rich GUI templates have a separate `rich-templates-v1.json` in the same directory. Legacy `filetypes.json`, `presets.json`, and `profiles.json` remain relative to the launch working directory; opening another project does not change the working directory or relocate those files.

The CLI remains a legacy-compatible adapter: a run still requires `--file-type` or `--ext`, recursion remains opt-in, and `--ignore` retains its basename-based behavior. The GUI's Auto selection, recursive discovery, summary, detail, and search defaults do not silently change saved CLI profiles or legacy tagged output.

### CLI Examples

The CLI uses the same shared generation engine as the GUI, so tagged output, recursive traversal, ignored folders, additional commands, presets, output-path handling, and clipboard copy behavior are generated consistently whether you run interactively or from a script.

Run without a subcommand to launch the GUI:

```sh
code-file-wrapper
```

Launch the GUI explicitly:

```sh
code-file-wrapper gui
```

List configured file type groups from `filetypes.json`:

```sh
code-file-wrapper list-file-types
```

Generate Rust context from the current directory recursively. Without `--output`, the CLI writes to `tags_output.txt` in the current working directory:

```sh
code-file-wrapper run --dir . --file-type Rust --recursive
```

Use `--output <path>` to override the CLI default output path for repeatable no-GUI workflows:

```sh
code-file-wrapper run --dir . --file-type Rust --recursive --output rust_context.txt
```

Select individual extensions instead of a file type group. Repeat `--ext` once per extension:

```sh
code-file-wrapper run --dir . --ext rs --ext toml --ext md --recursive
```

Copy the generated output to the clipboard after writing the output file:

```sh
code-file-wrapper run --dir . --file-type Rust --recursive --copy
```

### Advanced Context Quickstart

For a reusable plain-text package, use the opt-in `context` command. It defaults
to automatic recursive selection, smart exclusions, `.gitignore` rules,
standard summary, AI-readable UTF-8 text, verified-wrapper overwrite, and no
clipboard/open/reveal action:

```bat
code-file-wrapper context --dir "C:\Work\sample project" --output "D:\AI Exports\sample.txt"
```

The output parent must already exist. Run the same command again after editing
the project to create a fresh package. The advanced command is separate from
legacy `run` and profiles; their flags, defaults, and output remain unchanged.

Reusable Windows recipes and a synthetic project are in
[`examples/cli/`](examples/cli/). Start with
[`wrap-project.bat`](examples/cli/wrap-project.bat), or use
[`wrap-from-config.bat`](examples/cli/wrap-from-config.bat) and its full
version-1 TOML sample when you need repeated lists or long instructions. Both
anchor paths to the recipe rather than the caller's current directory.

See the complete [advanced CLI reference](docs/CLI_REFERENCE.md) for every
option, TOML key, default, path origin, safety rule, CMD quoting constraint and
exit code. The [AI context format guide](docs/AI_CONTEXT_FORMAT.md) documents
the actual `.txt` framing and a complete sample package. Review exported text
and your employer's sharing policy before sending it anywhere; filename
safeguards are not content secret scanning.

### Default Output Behavior

- No arguments launches the GUI: `code-file-wrapper`.
- The GUI destination starts as `tags_output.txt`; choose **Generate** or **Generate & Copy** to create an output. Closing the window does not generate.
- The CLI `run` subcommand defaults `--output` to `tags_output.txt`.
- Both GUI and CLI reject an output path that already points to a directory; use a filename instead.

### CLI Error Behavior

The CLI validates arguments before or during generation and exits non-zero on errors. Common cases are:

- **Unknown file type group:** `--file-type <name>` must match a group from `filetypes.json`; run `code-file-wrapper list-file-types` to see valid names.
- **Missing extension selection:** `code-file-wrapper run --dir .` is invalid because `run` needs either `--file-type <group>` or at least one `--ext <extension>`.
- **Invalid directory:** `--dir <path>` must exist and be a directory.
- **Output path is a directory:** `--output <path>` must name a file path, not an existing folder.

Profiles are optional convenience helpers for saving command arguments, but they are not required for repeatability. A checked-in shell, PowerShell, or batch script that calls `code-file-wrapper run` with explicit arguments is fully repeatable without using profiles.

#### PowerShell Script Template

```powershell
$CodeFileWrapper = "C:\Tools\code-file-wrapper\code-file-wrapper.exe"
$ProjectPath = "C:\Projects\my-rust-app"
$OutputPath = Join-Path $ProjectPath "rust_context.txt"
$CopyToClipboard = $false  # Set to $true to also copy output after writing the file.

$Arguments = @(
    "run",
    "--dir", $ProjectPath,
    "--file-type", "Rust",
    "--recursive",
    "--ignore", "target",
    "--ignore", ".git",
    "--output", $OutputPath
)

if ($CopyToClipboard) {
    $Arguments += "--copy"
}

& $CodeFileWrapper @Arguments
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}
```

#### Windows Batch Script Template

```bat
@echo off
set "CODE_FILE_WRAPPER=C:\Tools\code-file-wrapper\code-file-wrapper.exe"
set "PROJECT_PATH=C:\Projects\my-rust-app"
set "OUTPUT_PATH=%PROJECT_PATH%\rust_context.txt"
set "COPY_TO_CLIPBOARD=0"

set "COPY_ARG="
if "%COPY_TO_CLIPBOARD%"=="1" set "COPY_ARG=--copy"

"%CODE_FILE_WRAPPER%" run ^
  --dir "%PROJECT_PATH%" ^
  --file-type Rust ^
  --recursive ^
  --ignore target ^
  --ignore .git ^
  --output "%OUTPUT_PATH%" ^
  %COPY_ARG%

if errorlevel 1 exit /b %errorlevel%
```

### Windows CLI and GUI Tradeoff

The Windows build uses the normal console subsystem so CLI output and errors are visible in PowerShell. This means commands such as `code-file-wrapper list-file-types` print their results normally, and invalid CLI invocations show errors with non-zero exit codes.

The tradeoff is that launching the GUI build directly on Windows may show a console window alongside the graphical interface. A future two-binary design could provide `code-file-wrapper.exe` for CLI use and `code-file-wrapper-gui.exe` with `windows_subsystem = "windows"` for GUI-only launch without a console window.

---

## 📜 How It Works

### Architecture

The GUI keeps project, selection, search, preview, and last-successful-output state in one window. Catalog discovery and source-heavy operations run in background jobs; search/tree filters and rendered viewports do not define the selected file set.

The CLI and GUI have different selection adapters but share generation planning and rendering:

- The GUI builds an explicit root-relative file selection from its catalog and user choices.
- The CLI/profile adapter preserves extension groups, opt-in recursion, basename ignores, and legacy output behavior.
- Both flows use the shared planning and rendering code in `src/generation.rs`; preview and export use the same renderer for a frozen request.
- `src/file_ops.rs`, `src/source_read.rs`, and `src/publication.rs` provide guarded reads and safe output publication. No project source is modified.

```mermaid
graph TD;
    A[Start] --> B{Entry point}
    B -->|GUI| C[Catalog and explicit selection]
    C --> D[Repository search and preview]
    B -->|CLI/profile| E[Legacy extension request adapter]
    D --> F[Shared plan and renderer]
    E --> F
    F --> G[Preview or temporary-sibling publication]
    G --> H{Requested secondary action}
    H -->|Copy| I[Local clipboard]
    H -->|Open| J[Local file/folder action]
```

---

## 📄 Output Example

```xml
<src/lib.rs>
pub fn greet() {
    println!("Hello!");
}
</src/lib.rs>

[Additional Commands]
TODO: Review error handling in all entry points.
```

---

## 📚 Use Cases

### 🧠 AI Prompt Construction  
Bundle multiple files into one tagged blob, ready to feed into ChatGPT, Claude, etc.

### 📎 Support / Bug Reports  
Instantly paste full project context into GitHub issues or support threads.

### 🛠️ Offline Processing  
Prepare files for static analysis, formatting, or documentation via downstream tools.

---

## 🔧 Preset System

Define common instruction blocks once and reuse them via dropdown.  
Includes examples like:

- "Create Function Documentation"  
- "Create Readme"  
- Custom slots (`Button 3–5`) for expansion

Presets are stored in `presets.json` and can be fully managed via the GUI.

---

## 🧩 File Type Groups

Manage which file extensions to include via editable file groups.  
Stored in `filetypes.json`, managed in GUI under **Manage File Types**.

Examples:
- **Rust** → `["rs"]`  
- **Web** → `["html", "css", "js"]`  
- **JSON & Config** → `["json", "ron", "toml"]`

---

## 🤝 Contributing

🎉 All contributions are welcome!  

1. Fork this repo  
2. Create a new branch  
3. Commit your changes  
4. Submit a pull request 🚀

---

## ⚖️ License

MIT License — free to use, modify, and distribute.  

---

## 🌟 Like the Project?

If this saved you time or helped your workflow,  
**please star the repo!** ⭐
