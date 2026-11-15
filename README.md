# VibeMeter

What your apps really cost your computer, in memory and CPU.

Task Manager splits a browser or an Electron app into a dozen rows. VibeMeter adds them up: every
helper process is counted under the app that started it, so each app gets one honest number.
Apps with a browser engine inside (Electron, Chromium, WebView2, CEF, Qt WebEngine) are tagged as
such, and the summary at the top shows how much memory those engines take together.

- **Apps, not processes.** Private memory, working set, CPU and process count per app, sorted by
  memory, with a 10-minute history. Expand a row to see its processes.
- **Windows' own processes** sit in one collapsed Windows group.
- **Details** for the selected app: path, version, publisher, its process tree and a memory chart.
- **Copy report** puts a plain-text summary of an app on the clipboard.
- **End app** ends all of an app's processes, after asking first. Windows' own critical processes
  are never offered.
- `VibeMeter.exe --report` prints the app table in a terminal and exits.

It is written in Rust with a native Slint interface, with no browser engine inside, and uses about
10 MB of memory while it runs.

## What it touches on your PC

VibeMeter reads the list of running processes and what Windows tells it about each one. It changes
nothing unless you press End app. Its settings live in `%APPDATA%\com.tedkj.vibemeter`.

## What it connects to

Nothing, unless you press About's "Check this install". That asks getvibeware.com for the signed
list of VibeMeter's releases and compares your copy with it. Nothing about you or your PC is sent.

## Download

Get the installer from [Releases](https://github.com/tedkj/vibemeter/releases) or from
[getvibeware.com](https://getvibeware.com). It installs for your user only, without admin rights.

The installer, VibeMeter.exe and its uninstaller are code signed by "Open Source Developer Ted
Kenneth Johansen" (right-click, Properties, Digital Signatures). The certificate is new, so Windows
SmartScreen may still warn for a while. You can also check that your download matches the SHA-256
on the release page:

```powershell
Get-FileHash .\VibeMeter_0.1.0-preview_x64-setup.exe
```

## Building from source

You need a current stable Rust toolchain on Windows (the MSVC target).

```sh
cargo build --release --locked
```

The app is then at `target\release\vibemeter.exe`.

### Building the installer

`installer\build.ps1` builds the app and its installer,
`target\release\bundle\VibeMeter_<version>_x64-setup.exe`. It needs the official NSIS 3.13:
download `nsis-3.13.zip` from SourceForge (SHA-256
`ba63dffc4410ee89193e1cb5a41989991bd77c61068da17e3156d136b7b0b3d8`) and unpack it to
`_tools\nsis-3.13` in the folder that holds this repository (`..\_tools\nsis-3.13`). The script
checks that whole folder against a pinned hash before it runs anything from it.
`installer\notices.ps1` writes `THIRD-PARTY-NOTICES.txt` for each build (every crate the app
links, with its licence text), and the installer puts it and `LICENSE` next to the app.

`vendor/` holds Slint's `i-slint-core` 1.18.1 with one small repaint fix; `vendor/README.md` says
what changed and why.

## License

[AGPL-3.0](LICENSE). Use it, change it, share it. If you hand out a changed version, or run one as
a service for other people, you share your changes under the same license. Slint is used under
its GPLv3 option.

Made in Norway by Ted K. Johansen.
