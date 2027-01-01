<p align="center"><img src="docs/images/banner.svg" width="100%" alt="Rusty Log Viewer: Follow, filter and inspect local logs"></p>
<h1 align="center"><img src="docs/images/icon.svg" width="40" height="40" align="middle" alt=""> Rusty Log Viewer</h1>
<p align="center">
  <a href="https://github.com/rusty-win-tools/LogViewer/actions/workflows/windows.yml"><img src="https://github.com/rusty-win-tools/LogViewer/actions/workflows/windows.yml/badge.svg?branch=main" alt="Windows CI and release"></a>
  <a href="https://github.com/rusty-win-tools/LogViewer/actions/workflows/security.yml"><img src="https://github.com/rusty-win-tools/LogViewer/actions/workflows/security.yml/badge.svg?branch=main" alt="Repository security"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>
<p align="center"><a href="#windows-downloads">Install</a> &middot; <a href="#read-and-follow">Read and follow</a> &middot; <a href="#privacy">Privacy</a> &middot; <a href="#build">Build</a> &middot; <a href="https://github.com/rusty-win-tools/LogViewer/blob/main/docs/images/icon.ico?raw=true">Windows icon</a></p>

Browse large local logs, follow live writes and save the lines that matter. The app builds a sparse index in the background and reads matching pages on demand; it doesn't keep the whole file in memory.

## Windows downloads

Choose the download that matches **Settings > System > About > System type**. No GitHub account is required.

| Your PC | Installer | Portable |
| --- | --- | --- |
| Intel or AMD (x64) | [Install x64](https://github.com/rusty-win-tools/LogViewer/releases/latest/download/LogViewer-windows-x64.msi) | [x64 ZIP](https://github.com/rusty-win-tools/LogViewer/releases/latest/download/LogViewer-windows-x64.zip) |
| Windows on Arm (ARM64) | [Install ARM64](https://github.com/rusty-win-tools/LogViewer/releases/latest/download/LogViewer-windows-arm64.msi) | [ARM64 ZIP](https://github.com/rusty-win-tools/LogViewer/releases/latest/download/LogViewer-windows-arm64.zip) |

- **Installer:** Close the app before updating. Run the MSI, then open **Rusty Log Viewer** from Start. It installs for your account only. Uninstall in **Settings > Apps** without removing your data or portable copies.
- **Portable:** Extract the **entire ZIP** into a new folder and run `LogViewer.exe`. Keep `rusty-logviewer-engine.exe`, the runtime, resources and subfolders together.

Both formats contain the WinUI 3 app, its local Rust engine, .NET and the Windows App SDK.
`LogViewer.exe` alone is not a portable copy. To check the download in PowerShell, run
`Get-FileHash .\LogViewer-windows-x64.msi -Algorithm SHA256`, replacing the filename with your MSI or ZIP.
Compare the hash with the entry in [SHA256SUMS.txt](https://github.com/rusty-win-tools/LogViewer/releases/latest/download/SHA256SUMS.txt) from the same release.

Requires Windows 10 or 11 (x64 or ARM64), a graphics driver supporting OpenGL and read access to the log. No administrator rights required.

## Read and follow

1. **Ctrl+O** opens a file, or drop one local text file onto the window. The index grows as the file is read. **Ctrl+W** closes it and stops indexing. **F5** refreshes or retries, including when paused.
2. **Follow** selects the latest matching line. Selecting an earlier row or navigating turns Follow off but keeps live polling on. **End** follows again. **Space** outside a text field or **Pause** freezes the read boundary; **Resume** catches up. Indexing the captured bytes can finish while paused.
3. Press **Ctrl+F** to filter. Text is literal by default. Enable **Aa** for case sensitivity or **Regex** for Rust regular expressions (no lookaround or backreferences). Choose a severity or use **Warn +** for warnings through fatal errors, **Error +** for errors and fatal lines. **Esc** in the filter box resets all filters.
4. Use **Up/Down**, **Shift+F3/F3**, **Home** or **Page Up/Down** to browse matches. A page holds up to 128 rows; numbers beside rows are original line numbers. **Ctrl+G**, a line number and **Enter** jump to a visible original line. Clear the filters if it is hidden.
5. Double-click a row or use **F4** to inspect text, size and byte offset. Toggle **JSON** for a recognized single-line object, array or message ending in an object. Long details have segment controls. **Ctrl+B** toggles the sidebar.

## Keep and export

- **Ctrl+Shift+C** copies the displayed line as text without its line ending. The JSON panel also has a separate formatted-copy button.
- **Ctrl+D** toggles a bookmark. **Bookmarks** keeps text as it appeared when saved, including a provisional line, even across rotation or opening a different log. **Show in log** clears filters and jumps to a bookmark in the current file generation. Snapshots live only for this session (500 items or 16 MiB of text, including formatted details). Export before closing.
- **Export** offers all matches, just the selected line, or all bookmarks. **Ctrl+S** exports matches after indexing, or bookmarks on that page. Choose a **new** local filename. Source exports retain the full original bytes and line endings at the captured boundary, even for long lines. Bookmarks export as UTF-8 text with CRLF separators. Existing files are never overwritten. Cancel an export in progress using **Cancel export**.

## File behavior and limits

- UTF-8 text, optional UTF-8 BOM, LF or CRLF. Binary-looking or UTF-16 headers are rejected. Invalid or incomplete UTF-8 is shown with replacement characters. An ellipsis next to the last line number means it has no final newline. Later writes revise this line rather than duplicating it.
- The viewer checks for appends about every 650 ms when caught up. File identity, length, modification time and boundary samples detect replacement and truncation. If a previously open path disappears, it retries while live. A replacement starts a fresh index; the viewer doesn't merge archived files or capture every intermediate rotation. Pausing is not a backup. Unusual in-place rewrites outside the sampled regions may require **F5**.
- Filters run per physical line, not across lines. Level detection uses common JSON fields and recognizable tokens near the start of the line. A filter can be up to 512 characters. Changing it rescans the captured bytes. The index stops at two million blocks (up to 256 lines or 256 KiB per block, with oversized records handled separately).
- Search and text display use the first 256 KiB of oversized records, including any line ending. Clipped or lossy text cannot be bookmarked; export the selected line instead. JSON formatting is optional for parseable input up to 64 KiB and formatted output up to 512 KiB. Use raw text for original ordering or numeric formatting.
- Local drive paths only. Links, offline placeholders, network and device paths aren't supported. Another program can deny read access. Export requires write permission and enough space in the destination folder.

## Privacy

The viewer works offline, never uploads logs and does not modify the source. Paths, filters, the index and bookmarks remain in memory. Appearance and the running-instance lock use `%LOCALAPPDATA%\Rusty\LogViewer.WinUI`. Windows manages its own file-picker and clipboard history. Copies and exports can contain sensitive data and are not redacted.

## App updates

**App updates > Check for updates** compares this copy with the latest stable release on GitHub.
Turn on **Check automatically** for daily checks while the app is open and an in-app notice for each new version.
Checks are optional and off by default. They request only this app's public release address, never upload
your files or install anything. Check preferences and results are saved locally.

## Worksets and offline guide

Open **Worksets** from the sidebar or press **Ctrl+Alt+J**. Search page names,
saved worksets and the built-in guide. Press Enter to open the first matching page.
Choose **Build**, add pages in the order you use them, rearrange the steps and
save a named workset. Reopen it under **Saved** and choose a step to go there.
Press **Ctrl+Alt+J** again to pick up at the next step. A step changes the view;
it never automatically runs a command. Up to 24 worksets are stored locally in
`worksets.txt` alongside appearance settings.

To reuse inputs, drop them into the app first. **Attach last drop** adds up to
64 local paths to a draft. Saving records the paths in plain text, not the files
or unsaved changes. Review the list and use **Open inputs in this view** to send
it through the normal drop handler. Existing format and item limits still apply.
Removing a workset never removes source files.

From Hub or a shortcut, `LogViewer.exe --handoff "C:\Example\input"` routes local
paths through the same import flow at startup. Use supported input types only.

## WinUI 3 and local builds

The Windows downloads use WinUI 3 and a local Rust engine. Settings and
Worksets live in `%LOCALAPPDATA%\Rusty\LogViewer.WinUI`, separate from the classic app.

For a framework-dependent build, use the .NET 10 SDK, Windows App Runtime 2, stable Rust
for MSVC, Visual C++ tools and the Windows SDK:

```powershell
dotnet build .\winui\RustyLogViewer.csproj -c Release -r win-x64 -p:Platform=x64
cargo test --locked --release --manifest-path .\winui\engine\Cargo.toml
```

Open `LogViewer.exe` in the build output. Keep `rusty-logviewer-engine.exe` and
the other output files beside it. Press **Ctrl+Alt+J** for Worksets and help.

For a self-contained build, run `.\release.ps1` from the repository root.
It checks the Rust engine, publishes the WinUI project and verifies the ZIP
under `dist`. The root Cargo project also contains the classic interface.
GitHub Actions builds x64 and ARM64, checks the installers against the ZIPs,
and publishes both formats and checksums only for the PR merge at the tip of `main`.

## Build

Use current stable Rust (MSVC), Visual Studio C++ Build Tools and the Windows SDK including `rc.exe`. In PowerShell from this folder run `cargo test --locked` for synthetic fixture tests and `.\release.ps1` for the self-contained WinUI archive. To target another processor, install the corresponding Rust MSVC target and Visual Studio tools and pass `-Architecture arm64` or `-Architecture x64` to `.\release.ps1`. Building may download dependencies; running requires no internet access.

### Build the Windows installer

From the repository root in PowerShell 7.3 or later, with the .NET 10 SDK:

```powershell
.\release.ps1 -Architecture x64
.\installer\build.ps1 -Architecture x64
```

Use `arm64` in both commands for Windows on Arm. The installer script restores WiX 5.0.2
in a temporary folder and checks every installed file against the ZIP before writing
the MSI to `dist`.
