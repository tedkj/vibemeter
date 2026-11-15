//! A scripted system for tests: crafted processes (`P`), and a `FakeSystem` source whose
//! clock, CPU times and memory move on by a script each sample. In the library (not
//! `cfg(test)`): the window tests, a separate crate, drive the real controller with it. LTO drops
//! it from the exe.

use crate::procs::{Dir, Ended, Ident, Machine, Mods, Proc, Raw, Source, Version, parse_cmd};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// The tests' "now": 2026-10-19 12:03:11 UTC, as a FILETIME.
pub const NOW_FILETIME: u64 = (1_792_411_391 + 11_644_473_600) * 10_000_000;

pub const MB: u64 = 1024 * 1024;
pub const GB: u64 = 1024 * MB;

/// A process under construction: `P::new(pid, ppid, start, name).path(..).window().p()`.
pub struct P(Proc);

impl P {
    /// Session 1, readable, no path, no window, 1 MB.
    pub fn new(pid: u32, ppid: u32, start: u64, name: &str) -> P {
        P(Proc { pid, ppid, start, name: name.into(), session: 1, readable: true, threads: 1, handles: 10, private: MB, working_set: MB, ..Proc::default() })
    }
    pub fn path(mut self, p: &str) -> P {
        self.0.path = Some(p.into());
        self.0.exe = Some(std::ffi::OsStr::new(p).into());
        self
    }
    /// The exact path, when it is not text (a lone surrogate): `path` is its text.
    pub fn exe(mut self, p: std::ffi::OsString) -> P {
        self.0.path = Some(p.to_string_lossy().into());
        self.0.exe = Some(p.into());
        self
    }
    pub fn window(mut self) -> P {
        self.0.window = true;
        self
    }
    pub fn session(mut self, s: u32) -> P {
        self.0.session = s;
        self
    }
    pub fn cmd(mut self, line: &str) -> P {
        self.0.cmd = parse_cmd(line);
        self
    }
    pub fn mem(mut self, private: u64, working_set: u64) -> P {
        self.0.private = private;
        self.0.working_set = working_set;
        self
    }
    pub fn threads(mut self, t: u32, handles: u32) -> P {
        self.0.threads = t;
        self.0.handles = handles;
        self
    }
    pub fn version(mut self, product: &str, description: &str, company: &str, version: &str) -> P {
        self.0.version = Some(Arc::new(Version { product: product.into(), description: description.into(), company: company.into(), version: version.into() }));
        self
    }
    pub fn mods(mut self, bits: u16) -> P {
        self.0.mods = Mods(bits);
        self
    }
    pub fn dir(mut self, d: Dir) -> P {
        self.0.dir = d;
        self
    }
    /// No handle can be opened: no path, no command line (the counts are still known).
    pub fn protected(mut self) -> P {
        self.0.readable = false;
        self.0.path = None;
        self
    }
    /// Its exe's files could not be read (answered unknown: R2-MET-1).
    pub fn files_unknown(mut self) -> P {
        self.0.files_unknown = true;
        self
    }
    pub fn critical(mut self) -> P {
        self.0.critical = true;
        self
    }
    pub fn services(mut self, names: &[&str]) -> P {
        self.0.services = names.iter().map(|n| Arc::from(*n)).collect();
        self
    }
    pub fn p(self) -> Proc {
        self.0
    }
}

/// The scripted world: what the next samples see. Tests change it between samples.
#[derive(Clone, Debug)]
pub struct World {
    pub procs: Vec<Proc>,
    pub machine: Machine,
    pub own_pid: u32,
    pub at_ms: u64,
    /// Each sample moves the clock on by this much.
    pub step_ms: u64,
    /// CPU per process (in cores: 0.5 = half a core), by PID.
    pub cpu: HashMap<u32, f64>,
    /// Private bytes added per sample, by PID.
    pub growth: HashMap<u32, i64>,
    /// System-wide CPU busy share (0..1) for the CPU tile.
    pub busy: f64,
    /// What End app was asked to end, in order.
    pub ended: Vec<Ident>,
    /// Ending these PIDs is refused (another user's, elevated).
    pub refuse: Vec<u32>,
    pub samples: u32,
    /// Processes whose engines the next samples have not read yet (Raw::reading).
    pub reading: usize,
}

impl World {
    pub fn new(procs: Vec<Proc>, own_pid: u32) -> World {
        World {
            procs,
            machine: Machine { cpus: 16, ram_total: 64 * GB, ram_available: 40 * GB, commit: 30 * GB, commit_limit: 80 * GB, idle_time: 0, total_time: 0 },
            own_pid,
            at_ms: 0,
            step_ms: 2000,
            cpu: HashMap::new(),
            growth: HashMap::new(),
            busy: 0.08,
            ended: Vec::new(),
            refuse: Vec::new(),
            samples: 0,
            reading: 0,
        }
    }
}

#[derive(Clone)]
pub struct FakeSystem {
    pub world: Arc<Mutex<World>>,
}

impl FakeSystem {
    pub fn new(world: World) -> FakeSystem {
        FakeSystem { world: Arc::new(Mutex::new(world)) }
    }

    /// End app on the fake: the processes go (unless refused or already gone).
    pub fn end(&self, who: &[Ident]) -> Ended {
        let mut w = self.world.lock().unwrap();
        let mut out = Ended::default();
        for &id in who {
            w.ended.push(id);
            if w.refuse.contains(&id.0) || id.0 == w.own_pid {
                out.refused += 1;
            } else if let Some(i) = w.procs.iter().position(|p| p.ident() == id) {
                w.procs.remove(i);
                out.ended += 1;
            } else {
                out.gone += 1;
            }
        }
        out
    }

    /// A busy desktop: browsers, Electron, WebView2 and CEF apps, a game launcher, a terminal,
    /// VibeWare apps and Windows' own services.
    pub fn showcase() -> FakeSystem {
        FakeSystem::new(showcase_world())
    }
}

impl Source for FakeSystem {
    fn sample(&mut self) -> Raw {
        let mut w = self.world.lock().unwrap();
        if w.samples > 0 {
            let dt = w.step_ms;
            w.at_ms += dt;
            let ticks = (dt * 10_000) as f64;
            let cpu = w.cpu.clone();
            let growth = w.growth.clone();
            for p in &mut w.procs {
                if let Some(c) = cpu.get(&p.pid) {
                    p.cpu_time += (c * ticks) as u64;
                }
                if let Some(g) = growth.get(&p.pid) {
                    p.private = (p.private as i64 + g).max(0) as u64;
                    p.working_set = (p.working_set as i64 + g).max(0) as u64;
                }
            }
            let all = ticks * w.machine.cpus as f64;
            w.machine.total_time += all as u64;
            w.machine.idle_time += (all * (1.0 - w.busy)) as u64;
        }
        w.samples += 1;
        Raw { at_ms: w.at_ms, procs: w.procs.clone(), machine: w.machine, own_pid: w.own_pid, windows_dir: "c:\\windows\\".into(), reading: w.reading }
    }
}

/// The showcase's PIDs, for tests that point at one.
pub mod pids {
    pub const EXPLORER: u32 = 1000;
    pub const CHROME: u32 = 3000;
    pub const SLACK: u32 = 4000;
    pub const TEAMS: u32 = 5000;
    pub const STEAM: u32 = 6000;
    pub const GAME: u32 = 6100;
    pub const TERMINAL: u32 = 7000;
    pub const VIBEMETER: u32 = 7500;
    pub const VIBEFTP: u32 = 7600;
    pub const SPOTIFY: u32 = 8000;
    pub const NOTEPAD: u32 = 8500;
    pub const ELEVATED: u32 = 8700;
}

pub fn showcase_world() -> World {
    use pids::*;
    let win = |n: &str| format!("C:\\Windows\\System32\\{n}");
    let mut v = vec![
        P::new(4, 0, 1, "System").session(0).protected().mem(200 * 1024, 4 * MB).threads(280, 4200).p(),
        P::new(120, 4, 2, "Registry").session(0).protected().mem(12 * MB, 60 * MB).p(),
        P::new(600, 4, 3, "smss.exe").session(0).path(&win("smss.exe")).critical().mem(MB, MB).p(),
        P::new(700, 650, 5, "services.exe").session(0).path(&win("services.exe")).critical().mem(9 * MB, 12 * MB).p(),
        P::new(710, 650, 5, "lsass.exe").session(0).path(&win("lsass.exe")).critical().mem(14 * MB, 30 * MB).p(),
        P::new(720, 650, 5, "csrss.exe").session(0).protected().critical().mem(3 * MB, 6 * MB).p(),
        P::new(900, 650, 6, "winlogon.exe").path(&win("winlogon.exe")).critical().mem(3 * MB, 10 * MB).p(),
        P::new(910, 900, 7, "dwm.exe").path(&win("dwm.exe")).mem(180 * MB, 140 * MB).p(),
        P::new(1100, 801, 30, "RuntimeBroker.exe").path(&win("RuntimeBroker.exe")).mem(8 * MB, 30 * MB).p(),
        P::new(1200, 801, 31, "sihost.exe").path(&win("sihost.exe")).mem(9 * MB, 28 * MB).p(),
    ];
    for (i, svc) in [
        ("DCOM Server Process Launcher", 80),
        ("Windows Event Log", 30),
        ("Task Scheduler", 25),
        ("Windows Update", 120),
        ("Windows Defender Antivirus Service", 260),
        ("Windows Audio", 12),
    ]
    .iter()
    .enumerate()
    {
        let pid = 801 + i as u32;
        let exe = if svc.0.starts_with("Windows Defender") { "MsMpEng.exe" } else { "svchost.exe" };
        v.push(P::new(pid, 700, 10 + i as u64, exe).session(0).path(&win(exe)).services(&[svc.0]).mem(svc.1 * MB, (svc.1 + 20) * MB).p());
    }
    v.push(P::new(808, 700, 20, "svchost.exe").session(0).path(&win("svchost.exe")).services(&["Network List Service", "Network Location Awareness", "Windows Push Notifications"]).mem(18 * MB, 30 * MB).p());
    let ver = |p: P, prod: &str, desc: &str, co: &str, v: &str| p.version(prod, desc, co, v);

    // The shell.
    v.push(ver(P::new(EXPLORER, 999, 40, "explorer.exe").path(r"C:\Windows\explorer.exe").window(), "Microsoft® Windows® Operating System", "Windows Explorer", "Microsoft Corporation", "10.0.26200.6899").mem(140 * MB, 260 * MB).threads(120, 4100).p());

    // Chrome: a browser with renderers (Chromium).
    let chrome = r"C:\Program Files\Google\Chrome\Application\chrome.exe";
    v.push(ver(P::new(CHROME, EXPLORER, 50, "chrome.exe").path(chrome).window(), "Google Chrome", "Google Chrome", "Google LLC", "141.0.7390.108").mem(310 * MB, 280 * MB).threads(44, 1900).p());
    for (k, (t, m)) in [
        ("--type=gpu-process", 420u64),
        ("--type=utility --utility-sub-type=network.mojom.NetworkService", 48),
        ("--type=utility --utility-sub-type=storage.mojom.StorageService", 22),
        ("--type=renderer", 610),
        ("--type=renderer", 380),
        ("--type=renderer", 240),
        ("--type=renderer --extension-process", 95),
        ("--type=renderer", 160),
        ("--type=crashpad-handler", 6),
    ]
    .iter()
    .enumerate()
    {
        v.push(P::new(CHROME + 1 + k as u32, CHROME, 51 + k as u64, "chrome.exe").path(chrome).cmd(t).mem(m * MB, (m * 9 / 10) * MB).threads(20, 300).p());
    }

    // Slack: Electron.
    let slack = r"C:\Users\ted\AppData\Local\slack\app-4.46.101\slack.exe";
    v.push(ver(P::new(SLACK, EXPLORER, 70, "slack.exe").path(slack).window().dir(Dir { electron: true, cef: false }), "Slack", "Slack", "Slack Technologies Inc.", "4.46.101").mem(140 * MB, 160 * MB).threads(40, 900).p());
    for (k, (t, m)) in [("--type=gpu-process", 180u64), ("--type=renderer --app-path=C:\\x\\resources\\app.asar", 520), ("--type=utility --utility-sub-type=network.mojom.NetworkService", 36), ("--type=crashpad-handler", 5)].iter().enumerate() {
        v.push(P::new(SLACK + 1 + k as u32, SLACK, 71 + k as u64, "slack.exe").path(slack).cmd(t).mem(m * MB, m * MB).p());
    }

    // Teams: WebView2 (and .NET-free), started through DCOM.
    let teams = r"C:\Program Files\WindowsApps\MSTeams_25290.205.4069.4894_x64__8wekyb3d8bbwe\ms-teams.exe";
    let wv = r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application\141.0.3537.85\msedgewebview2.exe";
    v.push(ver(P::new(TEAMS, 801, 80, "ms-teams.exe").path(teams).window().mods(Mods::WEBVIEW2), "Microsoft Teams", "Microsoft Teams", "Microsoft Corporation", "25290.205.4069.4894").mem(160 * MB, 190 * MB).p());
    v.push(P::new(TEAMS + 1, TEAMS, 81, "msedgewebview2.exe").path(wv).cmd("--embedded-browser-webview=1 --webview-exe-name=ms-teams.exe").mem(110 * MB, 120 * MB).p());
    for (k, (t, m)) in [("--type=gpu-process", 210u64), ("--type=renderer", 690), ("--type=renderer", 240), ("--type=utility --utility-sub-type=network.mojom.NetworkService", 30)].iter().enumerate() {
        v.push(P::new(TEAMS + 2 + k as u32, TEAMS + 1, 82 + k as u64, "msedgewebview2.exe").path(wv).cmd(t).mem(m * MB, m * MB).p());
    }

    // Steam (CEF in its web helper) and a game it started.
    let steam = r"C:\Program Files (x86)\Steam\steam.exe";
    let helper = r"C:\Program Files (x86)\Steam\bin\cef\cef.win64\steamwebhelper.exe";
    v.push(ver(P::new(STEAM, EXPLORER, 90, "steam.exe").path(steam), "Steam", "Steam", "Valve Corporation", "10.0.0.66").mem(95 * MB, 120 * MB).p());
    v.push(P::new(STEAM + 1, STEAM, 91, "steamwebhelper.exe").path(helper).window().mods(Mods::CEF).dir(Dir { electron: false, cef: true }).mem(70 * MB, 90 * MB).p());
    v.push(P::new(STEAM + 2, STEAM + 1, 92, "steamwebhelper.exe").path(helper).cmd("--type=gpu-process").dir(Dir { electron: false, cef: true }).mem(150 * MB, 160 * MB).p());
    v.push(P::new(STEAM + 3, STEAM + 1, 93, "steamwebhelper.exe").path(helper).cmd("--type=renderer").dir(Dir { electron: false, cef: true }).mem(260 * MB, 230 * MB).p());
    v.push(ver(P::new(GAME, STEAM, 95, "Baldur's Gate 3.exe").path(r"D:\SteamLibrary\steamapps\common\Baldurs Gate 3\bin\bg3.exe").window(), "Baldur's Gate 3", "", "Larian Studios", "4.1.1").mem(5 * GB + 300 * MB, 4 * GB).threads(110, 2400).p());

    // Windows Terminal: a shell, a build in it.
    let wt = r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1.23.12811.0_x64__8wekyb3d8bbwe\WindowsTerminal.exe";
    v.push(ver(P::new(TERMINAL, 801, 100, "WindowsTerminal.exe").path(wt).window(), "Windows Terminal", "", "Microsoft Corporation", "1.23.12811.0").mem(95 * MB, 130 * MB).p());
    v.push(P::new(TERMINAL + 1, TERMINAL, 101, "OpenConsole.exe").path(r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal\OpenConsole.exe").mem(6 * MB, 12 * MB).p());
    v.push(ver(P::new(TERMINAL + 2, TERMINAL, 102, "pwsh.exe").path(r"C:\Program Files\PowerShell\7\pwsh.exe").mods(Mods::DOTNET), "PowerShell", "pwsh", "Microsoft Corporation", "7.5.3").mem(85 * MB, 110 * MB).p());
    v.push(P::new(TERMINAL + 3, TERMINAL + 2, 103, "cargo.exe").path(r"C:\Users\ted\.cargo\bin\cargo.exe").mem(22 * MB, 30 * MB).p());
    v.push(P::new(TERMINAL + 4, TERMINAL + 3, 104, "rustc.exe").path(r"C:\Users\ted\.rustup\toolchains\stable\bin\rustc.exe").mem(740 * MB, 700 * MB).p());

    // VibeWare: VibeMeter itself and VibeFTP.
    v.push(ver(P::new(VIBEMETER, EXPLORER, 110, "vibemeter.exe").path(r"C:\Users\ted\AppData\Local\Programs\VibeMeter\VibeMeter.exe").window(), "VibeMeter", "VibeMeter", "Ted K. Johansen", "0.1.0").mem(8 * MB + 300 * 1024, 22 * MB).threads(9, 210).p());
    v.push(ver(P::new(VIBEFTP, EXPLORER, 111, "VibeFTP.exe").path(r"C:\Users\ted\AppData\Local\Programs\VibeFTP\VibeFTP.exe").window(), "VibeFTP", "VibeFTP", "Ted K. Johansen", "0.4.2").mem(9 * MB, 24 * MB).p());

    // Spotify: CEF, by its loaded modules.
    let sp = r"C:\Users\ted\AppData\Roaming\Spotify\Spotify.exe";
    v.push(ver(P::new(SPOTIFY, EXPLORER, 120, "Spotify.exe").path(sp).window().mods(Mods::CEF), "Spotify", "Spotify", "Spotify Ltd", "1.2.74.477").mem(180 * MB, 200 * MB).p());
    v.push(P::new(SPOTIFY + 1, SPOTIFY, 121, "Spotify.exe").path(sp).cmd("--type=renderer").mods(Mods::CEF).mem(230 * MB, 210 * MB).p());
    v.push(P::new(SPOTIFY + 2, SPOTIFY, 122, "Spotify.exe").path(sp).cmd("--type=gpu-process").mods(Mods::CEF).mem(120 * MB, 100 * MB).p());

    // Two Notepads: one app.
    let np = r"C:\Program Files\WindowsApps\Microsoft.WindowsNotepad_11.2508.38.0_x64__8wekyb3d8bbwe\Notepad\Notepad.exe";
    for k in 0..2 {
        v.push(ver(P::new(NOTEPAD + k, EXPLORER, 130 + k as u64, "Notepad.exe").path(np).window(), "Microsoft® Windows® Operating System", "Notepad", "Microsoft Corporation", "11.2508.38.0").mem(42 * MB, 90 * MB).p());
    }
    // An elevated tool whose details cannot be read (but its counts can).
    v.push(P::new(ELEVATED, EXPLORER, 140, "HWiNFO64.EXE").protected().window().mem(38 * MB, 52 * MB).p());

    // Start times above are minutes after the machine booted, six hours before the tests' "now".
    let boot = NOW_FILETIME - 6 * 3600 * 10_000_000;
    for p in &mut v {
        p.start = boot + p.start * 60 * 10_000_000;
    }
    let mut w = World::new(v, VIBEMETER);
    for (pid, c) in [(CHROME + 4, 0.35), (CHROME + 1, 0.12), (GAME, 2.4), (TEAMS + 3, 0.08), (TERMINAL + 4, 1.0), (910, 0.05), (VIBEMETER, 0.002), (805, 0.03), (SLACK + 2, 0.02)] {
        w.cpu.insert(pid, c);
    }
    // A build that grows, a renderer that creeps up.
    w.growth.insert(TERMINAL + 4, 12 * MB as i64);
    w.growth.insert(TEAMS + 3, MB as i64);
    w
}
