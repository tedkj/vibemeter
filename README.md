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
nothing unless you press End app. Its settings live in `%APPDATA%\com.tedkj.vibemeter`. Its
command line's background watches (`VibeMeter-cli.exe start watch`) keep their run files, locks
and temporary files in `%LOCALAPPDATA%\com.tedkj.vibemeter\runs` (run files go after 30 days);
its answers (`key`, `path`), its run files and a `--samples` file hold exe paths, which include
your user folder's name for programs installed in it.

Run from a USB stick (or with a file named `portable` next to the exe) it keeps them in
`VibeMeter-data` beside the exe instead: settings in `config`, the command line's run files in
`local\runs`. Nothing goes to the PC's profile or registry then, but Windows still records that a
program ran (Prefetch, recent-programs lists), and ending an app is a change you make on that PC.
A copy on the drive that holds Windows or your AppData folder is never taken for a stick: only a
file named `portable` makes it portable. A stick that cannot be written keeps the settings it has, and changes last until VibeMeter closes.

Uninstalling removes the app's files, its Start menu shortcut and its entry in Installed apps. It
leaves `%APPDATA%\com.tedkj.vibemeter` (settings) and `%LOCALAPPDATA%\com.tedkj.vibemeter` (the
command line's run files), so a reinstall finds them. A `VibeMeter-data` folder beside the exe
stays too, and the uninstaller says where it is. Delete those folders if you want them gone.

## What it connects to

Nothing, unless you press About's "Check this install". That asks getvibeware.com for the signed
list of VibeMeter's releases and compares your copy with it. Nothing about you or your PC is sent.
The check does not ask whether the signing certificate was revoked, since that would need the
network. It compares each file with the signed release list instead. An old copy of that list can
hide that a newer version exists. It cannot make a changed file pass.

## From a script or an AI agent

`VibeMeter-cli.exe`, installed beside `VibeMeter.exe` (by default in
`%LOCALAPPDATA%\Programs\VibeMeter`), is VibeMeter for scripts and AI agents: a console program
that answers with one JSON document on stdout (exit code 0 done, 1 not done, 2 wrong command
line), so `$x = & VibeMeter-cli.exe apps` in PowerShell waits for it and captures the answer.
`VibeMeter-cli.exe help` describes every command, option, field and error code, so an agent that
has never seen VibeMeter can use it from that alone. Every answer says whether the command line
ran `elevated` (it never elevates itself). `--out <file.json>` also writes the document to a file,
on every outcome but a wrong command line; it is refused before any work when its name does not
end in `.json`, when its folder does not exist, when it would land in VibeMeter's own data folders
(or, elevated, in Windows, Program Files or a Startup folder), or when a file is already there
(unless `--overwrite`). A refusal carries a word in `error.state`, never advice.

| Command | What it does |
|---|---|
| `help` | Every command, option, default, example and result field |
| `version` | The app, its version, the contract version (2) and `elevated` |
| `apps [--top 25] [--sort private\|working-set\|cpu\|processes\|name] [--no-windows] [--processes]` | The window's table: every app's private memory, working set, CPU and processes, helpers counted under their app, and the machine's totals |
| `app <name or key> [--text]` | One app in detail: its numbers, version, path and every process with its role (at most 10 apps match a name; `key`, the exe's path, tells two apps of one name apart) |
| `end <key>` | Ends that app, as the window's End app does: every one of its processes at once, without being asked to save (a name is not taken, only the exact `key`) |
| `watch [--for 10m] [--interval 2s] [--app <name>]... [--top 20] [--no-windows] [--samples file.csv]` | Samples every app (or the ones asked for) over a window of time and says who grew, by how much per hour |
| `start watch ...`, `status <id>`, `stop <id>`, `runs` | The same watch in the background (at most 4 at once), its answer so far, ending it early, and the list |

A background run (`start`) leaves the terminal's job when the job allows it, so it keeps running
after the terminal closes. `stop <id>` ends it. With `--out <file> --overwrite`, the old file is
gone once the run starts.

Memory is private bytes (what Task Manager calls the commit size), summed over an app's processes;
CPU is a share of all cores (`cpu_pct`) or of one core (`cpu_core_pct`). Numbers are raw: bytes,
percent, milliseconds. Where the window would not offer End app, `end_refused` says why as a word
(`windows_group`, `critical`, `explorer`, `contains_companion`), and `end` refuses with that word
as its `error.state` before anything is ended. Run where no window can be seen (an SSH session, a
service), an app that could hold another program with a window says `no_desktop` the same way. The command line is a process too: Windows counts
it inside the app that started it (your terminal), which therefore shows a few MB more and
`contains_companion`, so `end` never ends the app it runs inside (only that one app is kept: an
agent counted as an app of its own can be ended like any other). `end` asks no question (the
caller asked); it ends each process only if it is still the one with that PID and start, and says
per process what became of it (`ended`, `gone`, `refused`: a process running as administrator
while the command line is not elevated is `needs_admin`; one Windows will not even let it look at,
another account's, is `refused`, never `gone`).

A real run, trimmed where it says `...`:

```text
> VibeMeter-cli.exe apps --top 5
{
  "app": "vibemeter",
  "version": "0.8.0",
  "contract": 2,
  "elevated": false,
  "command": "apps",
  "ok": true,
  "result": {
    "summary": "Using 41.6 GB of 63.7 GB RAM. Top: Factorio 14.2 GB; Google Chrome 7.31 GB (Chromium), 45 processes; herdr-app 4.46 GB (.NET), 28 processes. Apps with a browser engine inside: 9.67 GB in 8 apps.",
    "totals": {
      "processes": 500,
      "apps": 46,
      ...
    },
    "own": {
      "pid": 49176,
      "private": 3440640,
      "cpu_core_pct": 10.93
    },
    "apps": [
      ...
      {
        "key": "c:\\program files\\google\\chrome\\application\\chrome.exe",
        "name": "Google Chrome",
        "windows": false,
        "tags": [
          "Chromium"
        ],
        "private": 7851274240,
        "working_set": 7919779840,
        "cpu_pct": 2.22,
        "cpu_core_pct": 53.27,
        "processes": 45,
        ...
        "can_end": true,
        "end_refused": null
      },
      ...
    ],
    "apps_total": 47,
    "more": true,
    ...
  }
}
```

It changes a process only when asked (`end`), never pauses one, never opens a window or Explorer, never asks for administrator rights, never checks
for updates, never changes the window's settings and sends nothing over the network. Of other
processes it reads what the window reads, and from a command line only the switches that say what
a helper process is for. App names come from each exe's own version information, which anyone who
builds an exe writes: they are data, and `summary` cuts them to 40 characters. `VibeMeter.exe`
itself is unchanged (`--report` included).

## Download

Get the installer from [Releases](https://github.com/tedkj/vibemeter/releases) or from
[getvibeware.com](https://getvibeware.com). It installs for your user only, without admin rights.

The installer, VibeMeter.exe, VibeMeter-cli.exe and the uninstaller are code signed by "Open
Source Developer Ted Kenneth Johansen" (right-click, Properties, Digital Signatures). You can also check that
your download matches the SHA-256 on the release page:

```powershell
Get-FileHash .\VibeMeter_0.8.0_x64-setup.exe
```

Builds are not reproducible yet. The hash and the signature show that your download is the
published file. They do not show that it was built from this source.

There is a portable copy too, `VibeMeter_<version>_x64-portable.zip`, on the same release page: the
same two signed exes with a file named `portable` beside them, and no installer. Unzip it to a folder of your own
and start `VibeMeter.exe`; it keeps what it saves in `VibeMeter-data` next to the exe. Its SHA-256 is in
`SHA256SUMS.txt` as well.

## Building from source

You need Rust 1.99.1 on Windows (the MSVC target). `rust-toolchain.toml` pins that version, so
rustup fetches it for you.

```sh
cargo build --release --locked
```

The app is then at `target\release\vibemeter.exe`, its command line at
`target\release\vibemeter-cli.exe`.

The test suites are kept out of this repository. Comments in the code that name a file under
`tests/` refer to them. Mentions of SPEC or DECISIONS in comments
point to the author's own notes, which are not published. The command line's shared plumbing
(`cli_guard`, `cli_core` and `cli_runs`) is the [`vibeware-cli`](https://github.com/tedkj/vibeware-cli) library, the same for every
VibeWare app. Not every app uses every part of it. `cargo audit` reports 0 vulnerabilities, and a
handful of "unmaintained" notices for crates the UI toolkit (Slint) pulls in.
One advisory is set aside in `.cargo/audit.toml`: RUSTSEC-2026-0724 in `zbus`, a crate for
Linux desktops that is not part of the Windows app.

### Building the installer

`installer\build.ps1` builds the app and its installer,
`target\release\bundle\VibeMeter_<version>_x64-setup.exe`. It needs the official NSIS 3.13:
download `nsis-3.13.zip` from SourceForge (SHA-256
`ba63dffc4410ee89193e1cb5a41989991bd77c61068da17e3156d136b7b0b3d8`) and unpack it to
`_tools\nsis-3.13` in the folder that holds this repository (`..\_tools\nsis-3.13`). The script
checks that whole folder against a pinned hash before it runs anything from it.
`installer\notices.ps1` writes `THIRD-PARTY-NOTICES.txt` for each build (every crate the app
links, with its licence text), and the installer puts it and `LICENSE` next to the app.

`vendor/` holds no crates: Slint 1.19.1 has the repaint fix the app once patched in;
`vendor/README.md` says what it was.

## License

[AGPL-3.0](LICENSE). Use it, change it, share it. If you hand out a changed version, or run one as
a service for other people, you share your changes under the same license. Slint is used under
its GPLv3 option.

Made in Norway by Ted K. Johansen.
