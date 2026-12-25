//! The command line, for scripts and AI agents: `VibeMeter-cli.exe <command> [arguments]`
//! (contract 2, the same in every VibeWare app), a console program beside the window's exe
//! (src/bin/vibemeter-cli.rs hands over here). Exactly one JSON document on stdout and an exit
//! code; no window, dialog, tray, elevation, release-list check or prefs write, and no network
//! traffic at all. It measures as the window does, with the window's own engine: one system call
//! for every process (`procs::System`), the window's grouping into apps (`group`), its engine tags
//! (`tags`), its CPU and memory sums (`sample::Meter`) and its report text (`report`).
//!
//! `apps` is the window's table, `app` one app's detail panel and its processes, `watch` the
//! window's memory history over a window of time (in the foreground, or detached with `start
//! watch`; `status`, `stop` and `runs` follow a background watch through the family's run
//! machinery, `cli_runs`). `end` is the window's End app at window parity (the owner's direction
//! of 2026-11-25: what the person can do in the window, the companion can do): the app named by
//! its exact key in a fresh sample, the window's keeps (`sample::Keep`: the Windows group, an app
//! holding a critical or session-0 process, Windows' Explorer, the app holding this command line)
//! refused as code words (`end_refused`), every process ended by its pid and start through the
//! window's engine (`procs::end`). The window's confirm is the one thing not repeated.
//!
//! Like the window, it never reads another process's command line beyond the role switches the
//! engine keeps (inside procs.rs: this file adds no read of its own), and it has no
//! per-app network numbers (VibeMeter measures none). The companion counts itself: Windows puts it
//! inside the app that started it (a terminal, an agent's process), which is said as
//! `contains_companion` there.
//!
//! The family's shared plumbing does the rest (`cli_core`: the command table below is what the
//! parser takes and what `help` says, the envelope, `--out` and `--samples` checked before any
//! work, the panic document; `cli_guard`: the path rule and the writers). An error's `message` is
//! always one of the fixed sentences here or in the shared files: what the caller typed and what
//! came from outside goes beside it, in `path`, `value`, `detail`, `state`, `items` and `lossy`.

// Core's `Failure` is the error of every step here (some 180 bytes), handed straight up to core.
#![allow(clippy::result_large_err)]

use crate::cli_core::{self as core, Arg, Call, Cmd, Def, Failure, J, Kind, Opt, Outcome, PROFILE_OFF_PC, Type, Usage};
use crate::cli_guard::{self as guard, Checked, Places, Protected};
use crate::cli_runs::{self, RunState};
use crate::procs::{Ended, Ident, Proc, Source};
use crate::sample::{AppStat, Frame, Keep, Meter};
use crate::tags::Tags;
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The background run's own command (`start` starts it): not in `help`, not for people.
pub const CHILD: &str = "_detached";
/// A panic's one sentence (`internal`): nothing of the panic's own text, which may hold anything.
pub const INTERNAL: &str = "Something went wrong inside VibeMeter; this is a bug.";
/// How long `apps` and `app` wait between their two samples (CPU needs two), as `--report` does.
const SECOND_SAMPLE_MS: u64 = 1000;
/// `apps --top`: default and ceiling.
const APPS_TOP: u64 = 25;
const APPS_MAX: u64 = 1000;
/// `app`: the most matches listed (a planted exe can take any name: `key` tells them apart).
const MATCHES_LISTED: usize = 10;
/// Processes listed per app (`members`), beside `members_total`.
const MEMBERS_LISTED: usize = 200;
/// Service names listed per process.
const SERVICES_LISTED: usize = 20;
/// `watch --top`: default and ceiling; `--app` at most this many times, each name at most this
/// many apps.
const WATCH_TOP: u64 = 20;
const WATCH_MAX: u64 = 200;
const WATCH_APPS: usize = 10;
const KEYS_PER_APP: usize = 10;
/// The most apps a watch keeps numbers for (a machine that starts thousands of programs in an
/// hour stays bounded); more are counted in `untracked`.
const TRACKED_MAX: usize = 2000;
/// How often a waiting watch looks for a stop request, and how often a background one saves.
const POLL_MS: u64 = 250;
const SAVE_MS: u64 = cli_runs::SAVE_EVERY_MS;
/// The window's refresh rates (`REFRESH_S`), as `--interval` takes them.
const INTERVALS: &[&str] = &["1s", "2s", "5s"];
/// A name in a `summary` (outside text: a version resource anyone writes) at most this long.
const SUMMARY_NAME: usize = 40;
/// Names and keys rebuilt from a run file: the engine's own caps (`procs::clean`).
const NAME_CAP: usize = 120;
const KEY_CAP: usize = 2048;
/// The most `app --text`'s report holds (an app of hundreds of processes lists each one).
const REPORT_CAP: usize = 64 * 1024;
/// The most a run file may hold: above VibeMeter's own biggest (200 apps with 2048-character keys
/// and 120-character names, ten followed names of ten keys each: about 1 MB; the test
/// `the_biggest_run_file_fits_the_read_cap` builds it).
const RUN_FILE_CAP: u64 = 4 * 1024 * 1024;

/// An object in the order written.
macro_rules! obj {
    ($($k:literal => $v:expr),* $(,)?) => { J::Obj(vec![$(($k.to_string(), J::from($v))),*]) };
}

// ---------- the command table (what the parser takes and help says) ----------

/// An app's row as apps and app give it (in both commands' result texts).
macro_rules! row_text {
    () => {
        "{ key (the app's exe path in lower case, \"name:<exe>\" when it cannot be read, \"windows\" for the Windows group: the one sure way to tell two apps of the same name apart), name, windows (true for the Windows group), tags (engines, of tags_values), private (bytes), working_set (bytes), cpu_pct (share of the whole machine, 0..100; null before two samples), cpu_core_pct (share of one core, can pass 100), processes, instances, protected (processes whose details cannot be read), threads, handles, path (null for the Windows group or when it cannot be read), started (the earliest instance's start, with milliseconds), can_end (false when end would refuse it), end_refused (why end would refuse it, of end_refused_values: why the window would not offer End app, or no_desktop (see the notes); null when it would not) }"
    };
}

const TAG_VALUES: &[&str] = &["VibeWare", "Electron", "Chromium", "WebView2", "CEF", "Qt WebEngine", ".NET", "Java"];
const END_VALUES: &[&str] = &["windows_group", "contains_companion", "critical", "explorer", "no_desktop"];

const APPS: Cmd = Cmd {
    name: "apps",
    purpose: "Every app's memory and CPU, with its helper processes counted under it (the window's table): what is using the RAM right now.",
    options: &[
        Opt::value("--top", Type::Number { min: 1, max: APPS_MAX }, Def::Num(APPS_TOP), "How many apps are listed (after sorting); the rest are summed in rest."),
        Opt::value("--sort", Type::Words(&["private", "working-set", "cpu", "processes", "name"]), Def::Text("private"), "What the apps are sorted by: largest first (name: A to Z)."),
        Opt::flag("--no-windows", "Leave out the Windows group (Windows' own processes and services), as the window's option does."),
        Opt::flag("--processes", "Also list each listed app's processes (members), as app does."),
    ],
    examples: &["apps", "apps --top 10 --sort cpu", "apps --no-windows --processes --out apps.json"],
    result: concat!("summary (RAM in use and the three biggest apps, names cut to 40 characters), totals { processes, apps (not counting the Windows group), protected, cpus, cpu_pct (the whole machine), ram_total, ram_in_use, committed, commit_limit, engines { private, apps, partial (engine files still being read: the engine numbers may grow), unread (apps whose engine files could not be read) }, windows_seen (false when no window could be seen from where this runs: see the notes) }, own { pid, private, cpu_core_pct } (this command line itself: Windows counts it inside the app that started it), apps [ ", row_text!(), ", with --processes members [ as app's ], members_total and more ], apps_total, more, rest { apps, private, working_set, processes } (the apps not listed, summed; null when none)."),
    values: &[("tags", TAG_VALUES), ("end_refused", END_VALUES)],
    ..Cmd::EMPTY
};

const ONE_APP: Cmd = Cmd {
    name: "app",
    purpose: "One app in detail (the window's detail panel and Copy report): its numbers, version, path and every process with its role.",
    args: &[Arg {
        name: "name",
        ty: Type::Text("app name or key"),
        required: true,
        many: false,
        meaning: "The app: its key exactly (from apps), or its name (any case: the whole name first, then its exe's name, then any app whose name contains it).",
    }],
    options: &[Opt::flag("--text", "Also give each match's Copy report text (report): the window's words for sharing.")],
    examples: &["app teams", "app \"Google Chrome\" --text", "app \"c:\\program files\\google\\chrome\\application\\chrome.exe\""],
    result: concat!("summary (the first match's headline), matches [ ", row_text!(), ", version { product, description, company, version } (null when none), headline, members [ { pid, started (the process's start, RFC 3339 with milliseconds: with pid it names the process), name, private, working_set, cpu_core_pct, threads, handles, role, depth (in the process tree), protected, critical, services [display names, at most 20], services_total } ], members_total, more (members were cut at 200), report and report_cut (with --text: at most 64 KB of it) ], matches_total, more. Several apps may share a name: tell them apart by key. Nothing matching is error not_found."),
    values: &[("tags", TAG_VALUES), ("end_refused", END_VALUES)],
    ..Cmd::EMPTY
};

const END: Cmd = Cmd {
    name: "end",
    purpose: "End an app, as the window's End app does: every one of its processes ends at once, without being asked to save; anything unsaved in it is lost.",
    args: &[Arg {
        name: "key",
        ty: Type::Text("app key"),
        required: true,
        many: false,
        meaning: "The app's key exactly, as apps or app gave it (its exe's path in lower case). A name is not taken: two apps can have the same name, and anyone can give an exe any name.",
    }],
    examples: &["end \"c:\\program files\\videolan\\vlc\\vlc.exe\""],
    result: "summary (what was ended; the name cut to 40 characters), key, name, processes (how many it had in the fresh sample), ended, gone (had already ended: nothing done to them), refused (Windows would not end them), members [ { pid, started (RFC 3339 with milliseconds), name, outcome (of outcome_values) } ] (its processes, the first ones each instance started first, at most 200), members_total, more. When not all were ended: error with code partial (some refused; state needs_admin when this command line is not elevated, else not_allowed) or refused (none could be: the same states) or changed (state gone: every process had already ended). Refused before anything is ended: not_found (no app running now has that key; state not_a_key when an app has that NAME: give its key), or refused with state of end_refused_values, as apps and app give it for the app: the window does not offer End app for it, or no_desktop (no window can be seen from where this runs, and the app could hold a program the window counts as an app of its own).",
    notes: &[
        "The app is taken as it is in a fresh sample (a helper it started a moment ago goes too), as the window's End app takes it after its question; there is no question here: the caller asked. Each process is ended only if it is still the process with that PID and start, so a PID handed to another program meanwhile is never touched.",
        "The window's keeps hold: never the Windows group, an app with a process Windows marks critical or a service (session 0) process, Windows' own Explorer, or the one app this command line is counted in (end_refused contains_companion: the app whose process started it). Only that app is kept: another app the caller uses, an agent counted as an app of its own among them, can be ended like any other. It never elevates: run from an elevated shell, it ends what the window run as administrator would.",
    ],
    values: &[("end_refused", END_VALUES), ("outcome", &["ended", "gone", "refused"])],
    ..Cmd::EMPTY
};

const WATCH_RESULT: &str = "summary (who grew, from what to what, per hour; names cut to 40 characters), window { from, to, interval_ms }, samples, followed [ { asked, keys, keys_total } ] (with --app: the keys each name stood for when the watch began, at most 10 of keys_total), apps [ { key, name, tags, private { first, last, min, max, avg }, growth { bytes (last minus first), per_hour (null over less than a minute) }, cpu_pct { avg, max } (share of the whole machine), processes { min, max }, first_seen, last_seen, seen (samples it was in), restarted (it went away and came back) } ] (the --app ones in their order, else the --top by largest private), apps_total, more, untracked (apps seen past the 2000 a watch keeps numbers for), totals { ram_in_use { min, max }, cpu_pct { avg, max } }.";

const WATCH: Cmd = Cmd {
    name: "watch",
    purpose: "Sample every app's memory and CPU for a while (the window's memory history, as long as asked), then say who grew: a leak shows as steady growth.",
    options: &[
        core::for_opt("10m", core::DAY_MS, "How long to watch."),
        Opt::value("--interval", Type::Durations(INTERVALS), Def::Text("2s"), "Time between samples: one of the window's refresh rates."),
        Opt {
            name: "--app",
            kind: Kind::Repeat(WATCH_APPS),
            ty: Type::Text("app name or key"),
            default: Def::None,
            meaning: "Follow only this app (as app takes it). Each is turned into keys once, when the watch begins (at most 10 apps per name); followed says which. A key of an app not running yet is followed as given; a name that matches nothing is not_found (state no_such_app), the name in error.value (a background watch's start answers the same). A value is at most 2048 characters, none below U+0020.",
        },
        Opt::value("--top", Type::Number { min: 1, max: WATCH_MAX }, Def::Num(WATCH_TOP), "Without --app: how many apps are listed, by largest private memory over the window."),
        Opt::flag("--no-windows", "Leave out the Windows group."),
        Opt::value(
            "--samples",
            Type::File(&[".csv"]),
            Def::None,
            "Also write every sample to this .csv file (comma, dot, UTF-8 without BOM; columns time, key, name, private, working_set, cpu_pct, processes; one row per sample for each followed app, or for the --top apps of that sample). Text a spreadsheet would run as a formula starts with an apostrophe. Written into a temporary file inside that folder as the watch goes and put under its name only when it ends, never replacing a file (unless --overwrite); if it cannot be, the watch ends with error partial, its numbers kept. The same rules as --out, but the name ends in .csv.",
        ),
    ],
    examples: &["watch --for 1h --app code", "watch --for 30s --interval 1s --top 5", "watch --for 2h --app teams --app slack --samples C:\\Temp\\memory.csv"],
    result: WATCH_RESULT,
    values: &[("tags", TAG_VALUES)],
    startable: true,
    ..Cmd::EMPTY
};

const START: Cmd = Cmd {
    examples: &["start watch --for 8h --app teams --samples C:\\Temp\\teams.csv"],
    result: "summary; run { id, file, pid, pid_started (the process's start, ms since 1970: with pid it names the process), from, to } (from and to as planned). start answers only once the background copy holds its place, so ok means the watch has begun.",
    notes: &[
        "A background copy of VibeMeter-cli.exe does the watch (no window, not tied to the caller). Its file holds the watch's document (as watch answers, plus state (waiting | running | done | stopped | failed) and run), rewritten whole at least every 5 seconds. Run files live in the app's runs folder (or at start's --out) and go after 30 days. A link at VibeMeter's own runs folder refuses background runs.",
        "While a run is going its file is replaced whole now and then: a reader that finds it missing for an instant should try once more.",
        "At most 4 runs go on at once: at the cap start is refused with error busy (state cap) and the live run ids in error.items.",
        "The background copy is a process too: it is counted as its own app (VibeMeter, by its key), not inside the caller's. It records nothing before it holds its place (with --app it samples once before, only to know which apps those are).",
    ],
    ..core::START
};

const STATUS: Cmd = Cmd {
    examples: &["status 20261124-140000-3fa2"],
    result: "As watch answers, rebuilt from the run file (every field checked, summary made again, nothing else of the file printed), plus state, run, stale (true when a going run's process is gone), quiet_ms (how long a going run's file has not been rewritten), error { code, message, state } when the run ended with one (io, state ended_unfinished: its process ended before it finished), settled (true when status found the run's process gone and settled the run as failed first; runs and stop do the same), and source: \"file\" when a path was given. A run that ended but whose last save did not land is answered in the state it ended in, its summary saying the numbers are from the save before (runs says the same). A file that is not a VibeMeter run file is refused (state not_run_file).",
    ..core::STATUS
};

const STOP: Cmd = Cmd {
    examples: &["stop 20261124-140000-3fa2"],
    result: "summary, id, state: the state the run ended in (waits up to 10 seconds; after that error busy, state not_finished, with state and quiet_ms as the run file says). A run whose process is gone without finishing is settled as failed and answered so (settled: true); refused (state gone) only when it cannot be; not_found: no such run.",
    ..core::STOP
};

const RUNS: Cmd = Cmd {
    result: "summary; runs [ { id, file, state, stale, from, to, apps, summary } ]; runs_total; cut (true when the runs folder held more entries than one listing reads: runs_total is then only the runs among those read, at least that many); more; skipped (files that are not VibeMeter run files).",
    ..core::RUNS
};

/// The background copy: `_detached <id> <file> watch <watch's line>`.
const DETACHED: Cmd = Cmd {
    name: CHILD,
    args: &[
        Arg { name: "id", ty: Type::RunId, required: true, many: false, meaning: "" },
        Arg { name: "file", ty: Type::Path, required: true, many: false, meaning: "" },
        Arg { name: "command", ty: Type::Text("command name"), required: true, many: false, meaning: "" },
    ],
    hidden: true,
    starts: true,
    ..Cmd::EMPTY
};

/// Every `error.state` word VibeMeter and its run machinery can say, beyond core's: VibeMeter's
/// own, the run module's refusals, and the states a run ends in (an older run file's error is
/// rebuilt with them).
const STATES: &[&str] = &[
    "samples_cut", "not_finished", "not_run_file", "no_such_app", "ended_unfinished", "waiting", "running", "done", "stopped", "failed", "gone", "cap", "live_run", "relative_place", "bad_body", "bad_name", "bad_config", "bad_settle", "ended_at_start", "lock_broken", "slot_broken", "moved",
    "needs_admin", "not_begun", "not_ended", "not_ours", "not_prepared", "other_build", "pending", "place_refused", "place_unpinned", "record_broken",
    // The guard's walk words (`cli_guard::WALK_STATES`): the runs folder refused.
    "network", "odd_name", "placeholder", "too_deep",
    // VibeMeter's own data folder not on this PC (a profile kept on a server).
    PROFILE_OFF_PC,
    // `end`: the window's keeps (`end_word`), a name given for a key, processes Windows would not
    // end for an elevated command line.
    "windows_group", "contains_companion", "critical", "explorer", "not_a_key", "not_allowed",
    // `end` run where no window can be seen, for an app that could hold an app of its own.
    "no_desktop",
];

/// VibeMeter's command line as `cli_core` takes it.
pub static APP: core::App = core::App {
    name: "vibemeter",
    title: "VibeMeter",
    exe: "VibeMeter-cli.exe",
    version: crate::VERSION,
    purpose: "What each app really costs your computer in memory and CPU, with every helper process counted under its app; and, as the window does, end an app when asked. It has no network numbers.",
    internal: INTERNAL,
    servers: "with no drive letter mapped to it",
    commands: &[APPS, ONE_APP, END, WATCH, START, STATUS, STOP, RUNS, core::HELP, core::VERSION, DETACHED],
    states: STATES,
    // Run files named by their path (`status <file>`) are read as input: core lists its read words.
    reads_files: true,
    notes: &[
        "Memory is private bytes: what is committed to an app's processes alone (what Task Manager calls the commit size), summed over every process of the app; working_set is what of it sits in RAM now. CPU is cpu_pct, a share of all cores together (as Task Manager shows it), or cpu_core_pct, a share of one core. Sizes are bytes, durations milliseconds (keys ending in _ms), times local RFC 3339 with the offset; unknown is null.",
        "An app is its processes together: helpers (Chromium's, WebView2, consoles) counted under the app that started them, several instances of one exe as one app, services, Windows' own processes and the processes of other signed-in accounts, in one Windows group (run from a service, an SSH session or a task that runs whether the user is signed in or not, there is no account session to tell other accounts by: their processes count as apps, and end can end them). Two apps can have the same name (a name comes from the exe's own version information, which its maker writes): key, the exe's path, tells them apart.",
        "It changes a process only when asked, as the window does: end ends one app's processes. It never pauses a process, never opens a window, a dialog or Explorer, never asks for administrator rights, never changes the window's settings, never checks for updates and sends nothing over the network. VibeMeter's own folders are named without Windows checking that they are there, so a profile kept on a server is never opened: with its local data folder there, start, status, stop and runs answer profile_off_pc, and an output inside its own folders is refused (own_folder). Of other processes it reads only what the window reads: their numbers, exe path, version information and loaded engine files, and from a command line only the switches that say a helper's role (the rest is dropped, never kept or shown).",
        "Run from an elevated shell, it can read the details of elevated programs and services too (their path and engines; protected falls to near 0); not elevated, about a third of the processes are protected: their memory and CPU are still counted.",
        "key and path, the run files and the --samples file hold exe paths, and an exe path holds the name of the user's own folder when the program is installed in it (X:\\Users\\<name>\\AppData\\...): that is how the apps are told apart, so it is not withheld.",
        "This command line is a process too: Windows counts it inside the app that started it (a terminal, a script host, an agent's process), so that app shows a few MB more and can_end false (end_refused contains_companion): end never ends the app it runs inside.",
        "Windows shows a program only the windows of its own desktop. Run from a service, an SSH session or a scheduled task that runs whether the user is signed in or not, it sees no window, so a program with a window started from another (Notepad++ from a terminal) is counted inside that app, not as an app of its own as in the window: apps says windows_seen false, apps and app give an app that could hold such a program can_end false and end_refused no_desktop, and end refuses it (state no_desktop).",
    ],
    on_panic: Some(mark_failed),
    on_refused: Some(refused_copy),
    run_id: Some(cli_runs::is_id),
    ..core::App::EMPTY
};

/// A state word VibeMeter may say (core's or its own), for a word that came from elsewhere (the
/// run machinery, a run file); None for any other.
fn word(s: &str) -> Option<&'static str> {
    core::declared_state(&APP, s)
}

// ---------- the services ----------

/// Starts a copy of this exe with these arguments in this folder, detached: the process.
pub type Spawn = Box<dyn Fn(&[OsString], &Path) -> Result<cli_runs::Process, String>>;
/// Ends these processes, each only if it is still the process that identity names.
pub type EndFn = Box<dyn Fn(&[Ident]) -> Ended>;

/// What the commands need from the outside world; the tests hand in fakes.
pub struct Services {
    /// A new sampler of every process (`procs::System::for_companion`: every module list and exe
    /// file read at once, as `--report`, each exe's version info through the guard; cached per
    /// exe, so later samples cost what the window's do). The tests' scripted system in the tests.
    pub source: Box<dyn Fn() -> Box<dyn Source>>,
    /// End these processes, each only if it is still the process that identity names: the
    /// window's End app engine (`procs::end`, the window's own `end` service); the scripted system's in
    /// the tests. Asked only by `end`.
    pub end: EndFn,
    /// Let `ms` pass (a sleep; the tests move their clock).
    pub pause: Box<dyn Fn(u64)>,
    /// Now, ms since 1970.
    pub now_ms: Box<dyn Fn() -> i64>,
    /// This PC's offset from UTC in minutes at a moment (unix seconds): `cli_core::local_offset_min`.
    pub offset: fn(i64) -> Option<i32>,
    /// The app's folders (`folders`): run files go to `local_data\runs`; nothing is written into
    /// either but the run machinery's own files.
    pub paths: crate::host::Paths,
    /// The other place the window's folders could be (installed or portable): never written into.
    pub also: Vec<PathBuf>,
    /// A portable copy's exe folder: its `VibeMeter-data` is made right before the first write.
    pub portable: Option<PathBuf>,
    pub spawn: Spawn,
    /// Whether the process of this id, started then (ms since 1970, when known), still runs.
    pub alive: Box<dyn Fn(u32, Option<i64>) -> bool>,
    /// What is at a path now (`cli_guard::probe`), asked only of a path the path rule took.
    pub probe: Box<dyn Fn(&Checked) -> guard::Probe>,
    /// The servers with a drive letter mapped to them (`cli_guard::session_servers`): a share path
    /// passes the path rule only on one of them (VibeMeter remembers no places).
    pub connected: Box<dyn Fn() -> Vec<String>>,
    /// Whether the companion's token is elevated (`cli_guard::elevation`), for the document.
    pub elevated: Option<bool>,
    /// Whether Windows, Program Files and the Startup folders are refused as outputs too: unless
    /// the token clearly says it is not elevated (fails closed).
    pub protect_system: bool,
    /// What a relative path is relative to (the caller's folder, read once): the world's, and the
    /// run files' path rule's.
    pub cwd: PathBuf,
}

impl Services {
    /// The real services: the system's processes and clocks, these folders.
    pub fn system(home: Home) -> Services {
        let Home { paths, also, portable } = home;
        let elevated = guard::elevation();
        Services {
            source: Box::new(|| Box::new(crate::procs::System::for_companion())),
            end: Box::new(crate::procs::end),
            pause: Box::new(|ms| std::thread::sleep(std::time::Duration::from_millis(ms))),
            now_ms: Box::new(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)),
            offset: core::local_offset_min,
            paths,
            also,
            portable,
            spawn: Box::new(cli_runs::spawn_detached),
            alive: Box::new(cli_runs::process_alive),
            probe: Box::new(guard::probe),
            connected: Box::new(guard::session_servers),
            elevated,
            protect_system: elevated != Some(false),
            cwd: std::env::current_dir().unwrap_or_default(),
        }
    }

    /// A moment (ms since 1970) as local RFC 3339 with its offset, to the second.
    fn iso(&self, ms: i64) -> Option<String> {
        let off = (self.offset)(ms.div_euclid(1000))?;
        core::rfc3339_at(ms.div_euclid(1000), off)
    }

    /// The same with its milliseconds.
    fn iso_ms(&self, ms: i64) -> Option<String> {
        let off = (self.offset)(ms.div_euclid(1000))?;
        core::rfc3339_ms_at(ms, off)
    }

    fn runs(&self) -> PathBuf {
        self.paths.local_data.join("runs")
    }

    /// The shared run machinery's view of this app: no states of its own, nothing to resume.
    fn runs_config(&self) -> cli_runs::Config {
        let mut c = cli_runs::Config::new("vibemeter", self.runs(), CHILD);
        c.read_cap = RUN_FILE_CAP;
        c.elevated = self.protect_system;
        c
    }
}

/// Where the window keeps its folders, as the command line takes them.
#[derive(Clone, Debug)]
pub struct Home {
    /// The app's folders: the profile's, a portable copy's beside its exe, or a dev home's.
    pub paths: crate::host::Paths,
    /// The other place the window's folders could be (installed or portable): never written into.
    pub also: Vec<PathBuf>,
    /// A portable copy's exe folder.
    pub portable: Option<PathBuf>,
}

/// The app's own folders, as the window takes them: the profile's (fetched without Windows
/// checking that they are there, `host::paths_unverified`: a profile redirected to a share is
/// never contacted; `cli_guard::on_this_pc` judges them), or a portable copy's beside the exe (a
/// `portable` file there, or a removable disk: `portable::has_marker`, `portable::on_removable`,
/// decided without the window's `detect`, which writes a probe file), or a dev home's in a dev-hooks
/// build with VIBEMETER_DEV_HOME set, as the window's `main` takes it.
pub fn folders() -> Home {
    let exe = crate::portable::final_path(&std::env::current_exe().unwrap_or_default());
    let installed = crate::host::paths_unverified();
    let dir = exe.parent().map(Path::to_path_buf);
    let portable = dir.as_deref().filter(|d| crate::portable::has_marker(d) || crate::portable::on_removable(&exe)).map(Path::to_path_buf);
    let beside = dir.as_deref().map(crate::portable::paths);
    #[allow(unused_mut)]
    let mut home = match portable {
        Some(d) => Home { paths: crate::portable::paths(&d), also: vec![installed.config, installed.local_data], portable: Some(d) },
        None => Home { paths: installed, also: beside.map(|b| vec![b.config, b.local_data]).unwrap_or_default(), portable: None },
    };
    // Live checks only: a dev home stands in for the profile's folders. Never in a shipped build.
    #[cfg(feature = "dev-hooks")]
    if let Some(h) = std::env::var_os("VIBEMETER_DEV_HOME").map(PathBuf::from) {
        home = Home { paths: crate::host::Paths { config: h.join("config"), local_data: h.join("local") }, also: Vec::new(), portable: None };
    }
    home
}

/// What the shared run machinery needs from VibeMeter: its error type, its path rule and reader,
/// its waits and its copy.
struct RunHost<'a> {
    svc: &'a Services,
}

impl cli_runs::Host for RunHost<'_> {
    type Err = Failure;
    fn refuse(&self, r: cli_runs::Refusal) -> Failure {
        from_refusal(r)
    }
    fn read(&self, path: &Path, cap: u64, what: &'static str) -> Result<Vec<u8>, Failure> {
        read_input(&check(path.as_os_str(), what, self.svc)?, cap, what)
    }
    fn check_output(&self, path: &Path) -> Result<(), Failure> {
        run_file_place(path, self.svc).map(|_| ())
    }
    fn pause(&self, ms: u64) {
        (self.svc.pause)(ms)
    }
    fn spawn(&self, args: &[OsString], dir: &Path) -> Result<cli_runs::Process, String> {
        (self.svc.spawn)(args, dir)
    }
    fn alive(&self, pid: u32, started: Option<i64>) -> bool {
        (self.svc.alive)(pid, started)
    }
}

/// The run machinery's refusal, in core's shape (its state word one VibeMeter declares).
fn from_refusal(r: cli_runs::Refusal) -> Failure {
    let mut f = Failure::new(r.code, r.message);
    if let Some(p) = &r.path {
        f = f.with_path(p);
    }
    f.state = r.state.as_deref().and_then(word);
    f.detail = r.detail;
    f.items = r.items.into_iter().map(J::from).collect();
    // The thing refused, named (a copy's `--app` that stood for no app, carried back to `start`).
    f.value = r.value;
    f
}

// ---------- running: core's run and execute, the panic's mark ----------

/// A background run's last saved result (its whole `result` object), once its copy has taken its
/// file over: the panic's mark (`mark_failed`) writes it again with state failed.
static LIVE_RUN: Mutex<Option<J>> = Mutex::new(None);

/// The runs folder, for `refused_copy` (core's hooks get no services): set once, before `run`
/// prints anything, from the services it builds (`cli_core`'s documented pattern: a static, never a
/// thread-local, since a hook may run on another thread). Unset in the tests' `execute`.
static RUNS_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// A background run's document as its run file holds it: the envelope of `watch`.
fn run_document(result: &J, error: Option<&Failure>) -> String {
    core::render(&APP, guard::elevation(), Some("watch"), Some(result), error)
}

/// Core's panic hook, last (`App.on_panic`): a background run's file marked failed
/// (`cli_runs::panic_mark`), so status never shows it running for ever. It rewrites only the
/// `state` and `summary` of the run's last saved result (`LIVE_RUN`: set when the copy takes its
/// place, renewed at every save), so the file stays one `status` and `runs` read back. Never waits
/// for a lock (a clone of what is there, or nothing).
fn mark_failed(at: Option<&str>) {
    let last = match LIVE_RUN.try_lock() {
        Ok(g) => g.clone(),
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner().clone(),
        Err(std::sync::TryLockError::WouldBlock) => None,
    };
    if let Some(result) = last {
        cli_runs::panic_mark(failed_document(result, at).as_bytes());
    }
}

/// The run file a panic leaves: the last saved result with state failed and its summary said so,
/// and error internal with the panic's place in the code.
fn failed_document(mut result: J, at: Option<&str>) -> String {
    result.set("summary", "The watch failed.");
    result.set("state", "failed");
    let f = Failure { detail: at.map(str::to_string), ..Failure::new("internal", INTERNAL) };
    run_document(&result, Some(&f))
}

/// Core refused the background copy's line before its body ran (`App.on_refused`): `start`, which
/// waits for the copy, hears of it (`cli_runs::refuse_start`) instead of waiting in vain.
fn refused_copy(args: &[OsString], f: &Failure, _doc: &str) {
    let Some(id) = args.get(1).and_then(|a| a.to_str()).filter(|a| cli_runs::is_id(a)) else { return };
    let Some(dir) = RUNS_DIR.get().cloned() else { return };
    let mut r = cli_runs::Refusal::new(f.code, "The background run did not begin.");
    if let Some(s) = f.state {
        r = r.state(s);
    }
    if let Some(v) = &f.value {
        r = r.value(v.as_str());
    }
    cli_runs::refuse_start(&cli_runs::Config::new("vibemeter", dir, CHILD), id, &r);
}

/// Live checks only: whether `VIBEMETER_DEV_PANIC` names this stage.
#[cfg(feature = "dev-hooks")]
fn dev(stage: &str) -> bool {
    std::env::var_os("VIBEMETER_DEV_PANIC").is_some_and(|v| v == stage)
}

/// The companion's entry from its `main`: the arguments after the exe's name and the real
/// services, built inside core's run (`cli_core::run`: the panic hook first, so a panic while
/// building them still answers; the document printed once). Hands back the exit code.
pub fn run(args: Vec<OsString>, services: impl FnOnce() -> Services) -> i32 {
    let services = || {
        let s = services();
        let _ = RUNS_DIR.set(s.runs());
        s
    };
    let code = core::run(&APP, services, |s| execute(&args, s));
    // Live checks only: stay a moment, so a late panic asked for comes while the process lives.
    #[cfg(feature = "dev-hooks")]
    if dev("late") {
        std::thread::sleep(std::time::Duration::from_millis(800));
    }
    code
}

/// The document's text and the exit code for these arguments (`cli_core::execute`: everything
/// `run` does but print): 0 did everything asked, 1 did not, 2 the line was wrong.
pub fn execute(args: &[OsString], svc: &Services) -> (String, i32) {
    let cwd = svc.cwd.clone();
    // An own folder that is not on this PC (a profile kept on a server) is never opened: left out
    // of the folders the guard opens to protect, and an output inside it refused by its text.
    let (protected, off_pc) = guard::protected_on_pc(&own_folders(svc), svc.protect_system);
    let world = core::World { places: svc, probe: &*svc.probe, write: &guard::write_output, protected, elevated: svc.elevated, cwd: cwd.clone() };
    if let Some(refused) = core::off_pc_refusal(&APP, args, &world, &off_pc) {
        return refused;
    }
    let prepare = |p: &core::Parsed| {
        // Live checks only: a panic on purpose, to see the hook answer (pe.rs). Never shipped.
        #[cfg(feature = "dev-hooks")]
        match std::env::var("VIBEMETER_DEV_PANIC").as_deref() {
            Ok("late") => {
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    panic!("a late panic asked for by VIBEMETER_DEV_PANIC");
                });
            }
            Ok("twice") => {
                for _ in 0..2 {
                    std::thread::spawn(|| panic!("one of two panics asked for by VIBEMETER_DEV_PANIC"));
                }
                std::thread::sleep(std::time::Duration::from_secs(3));
            }
            Ok("detached") | Err(_) => {}
            Ok(_) => panic!("a panic asked for by VIBEMETER_DEV_PANIC"),
        }
        line(p, &cwd)
    };
    core::execute(&APP, args, &world, prepare, |l: Line, call: &Call| body(l, call, svc))
}

// ---------- the command line, typed ----------

/// A command line VibeMeter takes, beyond what the table says (`help` and `version` are core's).
enum Line {
    Core,
    Apps(AppsArgs),
    App { query: String, text: bool },
    End(String),
    Watch(WatchArgs),
    /// `start watch ...`: the watch's arguments and its line for the copy (`cli_core::command_line`).
    Start(WatchArgs, Vec<OsString>),
    Detached { id: String, file: PathBuf, args: WatchArgs },
    Status(OsString),
    Stop(String),
    Runs(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sort {
    Private,
    WorkingSet,
    Cpu,
    Processes,
    Name,
}

#[derive(Clone, Debug)]
struct AppsArgs {
    top: usize,
    sort: Sort,
    no_windows: bool,
    processes: bool,
}

#[derive(Clone, Debug)]
struct WatchArgs {
    for_ms: u64,
    interval_ms: u64,
    apps: Vec<String>,
    top: usize,
    no_windows: bool,
}

/// The parsed line as VibeMeter's own (`prepare`): what the table cannot say.
fn line(p: &core::Parsed, cwd: &Path) -> Result<Line, Usage> {
    let number = |o: &str| p.number(o).unwrap_or_default() as usize;
    Ok(match p.name() {
        "apps" => Line::Apps(AppsArgs {
            top: number("--top"),
            sort: match p.word("--sort") {
                Some("working-set") => Sort::WorkingSet,
                Some("cpu") => Sort::Cpu,
                Some("processes") => Sort::Processes,
                Some("name") => Sort::Name,
                _ => Sort::Private,
            },
            no_windows: p.flag("--no-windows"),
            processes: p.flag("--processes"),
        }),
        "app" => Line::App { query: p.arg_str(0)?.unwrap_or_default().to_string(), text: p.flag("--text") },
        "end" => Line::End(p.arg_str(0)?.unwrap_or_default().to_string()),
        "watch" => {
            let a = WatchArgs {
                for_ms: p.duration("--for").map_or(600_000, |d| d.as_millis() as u64),
                interval_ms: p.duration("--interval").map_or(2000, |d| d.as_millis() as u64),
                apps: app_values(p)?,
                top: number("--top"),
                no_windows: p.flag("--no-windows"),
            };
            match p.started_by() {
                Some(CHILD) => {
                    let v = &p.via_args;
                    let id = v.first().and_then(|s| s.to_str()).filter(|s| cli_runs::is_id(s)).map(str::to_string);
                    let Some(id) = id else { return Err(core::usage(&APP, Some(CHILD), "The background run was started with arguments it cannot read.", None)) };
                    Line::Detached { id, file: PathBuf::from(&v[1]), args: a }
                }
                Some(_) => Line::Start(a, core::command_line(p, cwd)),
                None => Line::Watch(a),
            }
        }
        "status" => Line::Status(p.args[0].clone()),
        // The table's run-id type has judged it.
        "stop" => Line::Stop(p.arg_str(0)?.unwrap_or_default().to_string()),
        "runs" => Line::Runs(number("--limit")),
        _ => Line::Core,
    })
}

/// `--app`'s values: each a name or a key of at most 2048 characters (lower-cased too: a key is
/// followed lower-cased) with no character below U+0020 (no Windows path holds one: such a value
/// names no app, and a key read back from a run file never holds one). Other characters, U+007F to
/// U+009F among them, are a path's like any other.
fn app_values(p: &core::Parsed) -> Result<Vec<String>, Usage> {
    let mut out = Vec::new();
    for v in p.strs("--app")? {
        if !key_text_ok(v) || !key_text_ok(&v.to_lowercase()) {
            return Err(core::usage(&APP, Some(p.started_by().unwrap_or(p.name())), "--app takes an app's name or key: at most 2048 characters, none of them below U+0020.", Some(OsStr::new(v))));
        }
        out.push(v.to_string());
    }
    Ok(out)
}

/// What the command came to.
fn body(l: Line, call: &Call, svc: &Services) -> Outcome<J> {
    // The background runs live in VibeMeter's own runs folder (local data): one that is not on this
    // PC is refused before anything there is opened.
    if matches!(l, Line::Start(..) | Line::Detached { .. } | Line::Status(_) | Line::Stop(_) | Line::Runs(_))
        && let Err(f) = own_data_here(svc)
    {
        return Outcome::fail(f);
    }
    // A fresh portable copy whose window never ran has no VibeMeter-data yet: it is made right
    // before the first write (a background run's files). A failure is left to the run machinery,
    // which then refuses the write in its own words (a write-protected stick, say). A link at that
    // name, or as `config` or `local` in it, is refused for every command that uses the runs
    // folder, naming the folder that is the link: the shared library would go through the first,
    // and the window's own files are behind the others.
    if let Some(dir) = &svc.portable
        && matches!(l, Line::Start(..) | Line::Detached { .. } | Line::Status(_) | Line::Stop(_) | Line::Runs(_))
    {
        if matches!(l, Line::Start(..) | Line::Detached { .. }) {
            let _ = crate::portable::make_data_root(dir);
        }
        if let Some(link) = crate::portable::data_link(dir) {
            return Outcome::fail(link_refusal(dir, &link));
        }
    }
    let r = match l {
        // core answers help and version itself.
        Line::Core => return Outcome { result: None, error: None },
        Line::Apps(a) => Ok(apps(&a, svc)),
        Line::App { query, text } => app(&query, text, svc),
        Line::End(key) => return end_app(&key, svc),
        Line::Watch(a) => return watch_now(&a, call, svc),
        Line::Start(a, copy) => start_watch(&a, copy, call, svc),
        Line::Detached { id, file, args } => return detached(id, file, &args, call, svc),
        Line::Status(arg) => status(&arg, svc),
        Line::Stop(id) => return stop(&id, svc),
        Line::Runs(limit) => runs(limit, svc),
    };
    match r {
        Ok(j) => Outcome::ok(j),
        Err(f) => Outcome::fail(f),
    }
}

/// The refusal of a portable copy's data folder that is a link (`portable::data_link`): it names
/// that folder as it sits beside the exe (`VibeMeter-data`, `VibeMeter-data\config` or
/// `VibeMeter-data\local`), and its path.
fn link_refusal(dir: &Path, link: &Path) -> Failure {
    let name = link.strip_prefix(dir).unwrap_or(link).display().to_string();
    Failure::refused(format!("{name} beside the exe leads elsewhere through a link, which the command line never follows, so nothing was done."), "link").with_path(link)
}

// ---------- paths: the family's shared guard (`cli_guard`) ----------
//
// Output files (`--out`, `--samples`, `start --out`) are core's: checked before the command runs,
// written with the guard's writers. VibeMeter judges only the run files it reads (`status <file>`,
// a recorded place: `check`, the path rule's text test) and the run file's place as a
// background copy takes it (`run_file_place`). It remembers no places, so a share path passes only
// on a server with a drive letter mapped to it.

impl Places for Services {
    fn remembered(&self) -> Vec<String> {
        Vec::new()
    }
    fn connected(&self) -> Vec<String> {
        (self.connected)()
    }
}

/// The folders nothing is written into: VibeMeter's own that are on this PC (the guard opens them
/// to compare), and when elevated the system's (`cli_guard::protected_on_pc`). An own folder off
/// this PC is never opened: an output inside it is refused by its text (`cli_core::off_pc_refusal`,
/// `off_pc`).
fn protected(svc: &Services) -> Protected {
    guard::protected_on_pc(&own_folders(svc), svc.protect_system).0
}

/// VibeMeter's own folders that are NOT on this PC (`cli_guard::protected_on_pc`'s second value).
fn off_pc(svc: &Services) -> Vec<PathBuf> {
    guard::protected_on_pc(&own_folders(svc), svc.protect_system).1
}

// ---------- VibeMeter's own folders off this PC (a profile kept on a server) ----------

/// VibeMeter's own folders: settings and local data, and the other place the window's folders could
/// be (installed or portable). Judged by `cli_guard::on_this_pc` (text and the guard's walk; one off
/// this PC is never opened).
fn own_folders(svc: &Services) -> Vec<PathBuf> {
    let mut own = vec![svc.paths.config.clone(), svc.paths.local_data.clone()];
    own.extend(svc.also.iter().cloned());
    own
}

/// The refusal of a command that needs VibeMeter's own data folder (its runs folder) when it is
/// not on this PC (`cli_guard::on_this_pc`); nothing there is opened.
fn own_data_here(svc: &Services) -> Result<(), Failure> {
    if guard::on_this_pc(&svc.paths.local_data) {
        return Ok(());
    }
    Err(Failure::refused("VibeMeter's own data folder is not on this PC (a profile kept on a server), so it was not opened.", PROFILE_OFF_PC).with_path(&svc.paths.local_data))
}

/// The path rule on a value as given (text only: nothing is opened). The one way to a `Checked`
/// for a file VibeMeter reads.
fn check(v: &OsStr, what: &str, svc: &Services) -> Result<Checked, Failure> {
    guard::check_path(Path::new(v), &svc.cwd, svc).map_err(|r| core::path_refusal(&APP, what, Path::new(v), r))
}

/// A run file's place as documents show it (no verbatim prefix).
fn shown_place(p: &Path, svc: &Services) -> PathBuf {
    check(p.as_os_str(), "run file", svc).map(|c| c.shown()).unwrap_or_else(|_| p.to_path_buf())
}

/// A run file's place, as its background copy takes it over or the machinery reads a recorded
/// one: the path rule first, then the output rule (a file already there allowed), except that the
/// runs folder's own `<id>.json` is VibeMeter writing its own data (its folder is the runs folder
/// by the file system, both ways).
fn run_file_place(p: &Path, svc: &Services) -> Result<Checked, Failure> {
    let refused = |r: guard::Refusal| core::file_refusal(&APP, "run file", &[".json"], p, r);
    let c = guard::check_path(p, &svc.cwd, svc).map_err(refused)?;
    // Inside an own folder off this PC: refused by its text, never opened (as core's
    // `off_pc_refusal` judges start's --out; this is the place a background copy is handed).
    if guard::inside_by_share(c.as_path(), &off_pc(svc)) {
        return Err(refused(guard::Refusal::OwnFolder));
    }
    let own_name = c.as_path().file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".json")).is_some_and(cli_runs::is_id);
    let runs = svc.runs();
    if own_name && let Some(folder) = c.parent() {
        // A folder that cannot be told is refused, never taken for "not the runs folder".
        let is_runs = guard::inside(&folder, std::slice::from_ref(&runs)).map_err(refused)? && guard::contains(&folder, std::slice::from_ref(&runs)).map_err(refused)?;
        if is_runs {
            return match (svc.probe)(&folder) {
                guard::Probe::Folder => Ok(c),
                guard::Probe::Unknown => Err(refused(guard::Refusal::UnknownFolder)),
                guard::Probe::Elsewhere => Err(refused(guard::Refusal::LinkElsewhere)),
                guard::Probe::Missing | guard::Probe::File | guard::Probe::Device => Err(refused(guard::Refusal::NoFolder)),
            };
        }
    }
    guard::check_output(&c, &[".json"], true, &protected(svc), &*svc.probe).map_err(refused)?;
    Ok(c)
}

/// A file read as input (a run file), already through the path rule: the guard's capped reader.
fn read_input(c: &Checked, cap: u64, _what: &str) -> Result<Vec<u8>, Failure> {
    use guard::ReadRefusal as R;
    guard::read_capped(c, cap).map_err(|e| {
        let shown = c.shown();
        let p = shown.as_path();
        match e {
            R::Missing => Failure::new("not_found", "There is no such run file.").with_path(p),
            R::Io(io) => Failure::new("io", "The run file could not be read.").with_path(p).with_detail(core::os_words(&io)),
            R::TooBig => Failure::refused("That file is too big to be a run file.", "too_big").with_path(p),
            R::Device => Failure::refused("That names a device, not a file, so it is no run file.", "device").with_path(p),
            R::Link | R::Elsewhere => Failure::refused("That name leads elsewhere, so it is no run file.", e.word()).with_path(p),
            R::NotAFile => Failure::refused("That is not a file, so it is no run file.", "not_a_file").with_path(p),
        }
    })
}

// ---------- measuring ----------

/// Two samples a second apart (CPU needs two), as `--report` measures, and the Windows folder the
/// sample saw (for `no_desktop_keys`).
fn frame_now(svc: &Services) -> (Frame, String) {
    let mut src = (svc.source)();
    let mut meter = Meter::new();
    meter.update(src.sample());
    (svc.pause)(SECOND_SAMPLE_MS);
    let raw = src.sample();
    let windows_dir = raw.windows_dir.clone();
    (meter.update(raw), windows_dir)
}

/// A text cut to at most `cap` bytes at a character's start, an ellipsis line marking the cut; and
/// whether it was cut.
fn capped_text(mut t: String, cap: usize) -> (String, bool) {
    if t.len() <= cap {
        return (t, false);
    }
    let mut at = cap;
    while !t.is_char_boundary(at) {
        at -= 1;
    }
    t.truncate(at);
    t.push_str("\n…");
    (t, true)
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// CPU (in cores) as a share of the whole machine, 0..100.
fn machine_pct(cores: Option<f64>, cpus: u32) -> Option<f64> {
    cores.map(|c| round2(c / f64::from(cpus.max(1)) * 100.0))
}

fn core_pct(cores: Option<f64>) -> Option<f64> {
    cores.map(|c| round2(c * 100.0))
}

/// A FILETIME (100 ns since 1601) as ms since 1970; None for 0 (unknown).
fn filetime_ms(ft: u64) -> Option<i64> {
    (ft != 0).then(|| (ft / 10_000) as i64 - 11_644_473_600_000)
}

/// End app's refusal as a code word: the window's reason, said for the command line (an app that
/// holds the measuring process is, from here, the one that holds this command line).
fn end_word(k: Keep) -> &'static str {
    match k {
        Keep::WindowsGroup => "windows_group",
        Keep::Itself => "contains_companion",
        Keep::Critical => "critical",
        Keep::Explorer => "explorer",
    }
}

fn tag_list(t: Tags) -> J {
    J::Arr(t.names().into_iter().map(J::from).collect())
}

/// One app as `apps` and `app` list it: can_end and end_refused say what end would refuse, the
/// window's keeps first, then no_desktop (`no_desktop`: `no_desktop_keys`), as end checks them.
fn app_row(f: &Frame, a: &AppStat, svc: &Services, no_desktop: &HashSet<String>) -> J {
    let refused = a.keep.map(end_word).or_else(|| no_desktop.contains(&a.key).then_some("no_desktop"));
    obj! {
        "key" => a.key.as_str(),
        "name" => crate::procs::clean(&a.name, NAME_CAP),
        "windows" => a.windows,
        "tags" => tag_list(a.tags),
        "private" => a.private,
        "working_set" => a.working_set,
        "cpu_pct" => machine_pct(a.cpu, f.totals.cpus),
        "cpu_core_pct" => core_pct(a.cpu),
        "processes" => a.members.len(),
        "instances" => a.roots.len(),
        "protected" => a.protected,
        "threads" => a.threads,
        "handles" => a.handles,
        "path" => a.path.as_deref(),
        "started" => filetime_ms(a.started).and_then(|ms| svc.iso_ms(ms)),
        "can_end" => refused.is_none(),
        "end_refused" => refused,
    }
}

/// An app's processes, as the window's tree lists them (each parent before its children).
fn members(f: &Frame, a: &AppStat, svc: &Services) -> (J, usize) {
    let rows = crate::report::tree(f, a);
    let total = rows.len();
    let list = rows
        .into_iter()
        .take(MEMBERS_LISTED)
        .map(|(depth, i)| {
            let p: &Proc = &f.procs[i];
            obj! {
                "pid" => p.pid,
                "started" => filetime_ms(p.start).and_then(|ms| svc.iso_ms(ms)),
                "name" => &*p.name,
                "private" => p.private,
                "working_set" => p.working_set,
                "cpu_core_pct" => core_pct(f.cpu[i]),
                "threads" => p.threads,
                "handles" => p.handles,
                "role" => crate::tags::kind(p, a.roots.contains(&i)),
                "depth" => depth,
                "protected" => !p.readable,
                "critical" => p.critical,
                "services" => J::Arr(p.services.iter().take(SERVICES_LISTED).map(|s| J::from(&**s)).collect()),
                "services_total" => p.services.len(),
            }
        })
        .collect();
    (J::Arr(list), total)
}

/// "Slack 881 MB (Electron)": a summary's words for an app, its name cleaned and cut.
fn said(a: &AppStat) -> String {
    let names = a.tags.names();
    let engines = if names.is_empty() { String::new() } else { format!(" ({})", names.join(", ")) };
    let count = if a.members.len() > 1 { format!(", {} processes", a.members.len()) } else { String::new() };
    format!("{} {}{engines}{count}", core::clean_name(&a.name, SUMMARY_NAME), crate::format::bytes(a.private))
}

// ---------- apps ----------

fn apps(a: &AppsArgs, svc: &Services) -> J {
    let (f, windows_dir) = frame_now(svc);
    apps_of(&f, &windows_dir, a, svc)
}

fn apps_of(f: &Frame, windows_dir: &str, a: &AppsArgs, svc: &Services) -> J {
    let no_desktop = no_desktop_keys(f, windows_dir);
    let t = &f.totals;
    let mut list: Vec<&AppStat> = f.apps.iter().filter(|x| !(a.no_windows && x.windows)).collect();
    let by_name = |x: &&AppStat, y: &&AppStat| x.name.to_lowercase().cmp(&y.name.to_lowercase()).then_with(|| x.key.cmp(&y.key));
    let cpu = |x: &AppStat| x.cpu.unwrap_or(-1.0);
    list.sort_by(|x, y| {
        let first = match a.sort {
            Sort::Private => y.private.cmp(&x.private),
            Sort::WorkingSet => y.working_set.cmp(&x.working_set),
            Sort::Cpu => cpu(y).total_cmp(&cpu(x)),
            Sort::Processes => y.members.len().cmp(&x.members.len()),
            Sort::Name => std::cmp::Ordering::Equal,
        };
        first.then_with(|| by_name(x, y))
    });
    let total = list.len();
    let (shown, cut) = list.split_at(a.top.min(total));
    let rows: Vec<J> = shown
        .iter()
        .map(|x| {
            let mut r = app_row(f, x, svc, &no_desktop);
            if a.processes {
                let (m, n) = members(f, x, svc);
                r.set("members", m);
                r.set("members_total", n);
                r.set("more", n > MEMBERS_LISTED);
            }
            r
        })
        .collect();
    let rest = (!cut.is_empty()).then(|| {
        obj! {
            "apps" => cut.len(),
            "private" => cut.iter().map(|x| x.private).sum::<u64>(),
            "working_set" => cut.iter().map(|x| x.working_set).sum::<u64>(),
            "processes" => cut.iter().map(|x| x.members.len()).sum::<usize>(),
        }
    });
    // The summary: RAM, the three biggest apps (never the Windows group), the browser engines.
    let mut big: Vec<&AppStat> = f.apps.iter().filter(|x| !x.windows).collect();
    big.sort_by(|x, y| y.private.cmp(&x.private).then_with(|| by_name(x, y)));
    let in_use = t.ram_total.saturating_sub(t.ram_available);
    let mut s = format!("Using {} of {} RAM.", crate::format::bytes(in_use), crate::format::bytes(t.ram_total));
    if !big.is_empty() {
        s.push_str(&format!(" Top: {}.", big.iter().take(3).map(|x| said(x)).collect::<Vec<_>>().join("; ")));
    }
    if t.engines_apps > 0 {
        s.push_str(&format!(" Apps with a browser engine inside: {} in {} app{}.", crate::format::bytes(t.engines_private), t.engines_apps, if t.engines_apps == 1 { "" } else { "s" }));
    }
    let own = f.own.map(|(private, cpu)| obj! { "pid" => f.own_pid, "private" => private, "cpu_core_pct" => core_pct(cpu) });
    J::result(
        s,
        vec![
            (
                "totals",
                obj! {
                    "processes" => t.processes,
                    "apps" => t.apps,
                    "protected" => t.protected,
                    "cpus" => t.cpus,
                    "cpu_pct" => t.cpu.map(|c| round2(c * 100.0)),
                    "ram_total" => t.ram_total,
                    "ram_in_use" => in_use,
                    "committed" => t.commit,
                    "commit_limit" => t.commit_limit,
                    "engines" => obj! { "private" => t.engines_private, "apps" => t.engines_apps, "partial" => t.reading > 0, "unread" => t.unread },
                    "windows_seen" => windows_seen(f),
                },
            ),
            ("own", own.unwrap_or(J::Null)),
            ("apps", J::Arr(rows)),
            ("apps_total", J::from(total)),
            ("more", J::from(!cut.is_empty())),
            ("rest", rest.unwrap_or(J::Null)),
        ],
    )
}

// ---------- app ----------

/// The apps a name or key stands for, best first: the key exactly; else the whole name (any
/// case); else the exe's own name (`chrome` or `chrome.exe`); else every name that contains it.
/// Within a tier, the biggest first.
fn matching<'a>(f: &'a Frame, query: &str) -> Vec<&'a AppStat> {
    let q = query.to_lowercase();
    let exe = |a: &AppStat| a.key.rsplit(['\\', '/', ':']).next().map(str::to_string).unwrap_or_default();
    let tiers: [&dyn Fn(&AppStat) -> bool; 4] = [
        &|a| a.key == q,
        &|a| a.name.to_lowercase() == q,
        &|a| {
            let e = exe(a);
            !a.windows && (e == q || e.strip_suffix(".exe") == Some(q.as_str()))
        },
        &|a| a.name.to_lowercase().contains(&q),
    ];
    for t in tiers {
        let mut found: Vec<&AppStat> = f.apps.iter().filter(|a| t(a)).collect();
        if !found.is_empty() {
            found.sort_by(|x, y| y.private.cmp(&x.private).then_with(|| x.key.cmp(&y.key)));
            return found;
        }
    }
    Vec::new()
}

fn app(query: &str, text: bool, svc: &Services) -> Result<J, Failure> {
    let (f, windows_dir) = frame_now(svc);
    app_of(&f, &windows_dir, query, text, svc)
}

fn app_of(f: &Frame, windows_dir: &str, query: &str, text: bool, svc: &Services) -> Result<J, Failure> {
    let found = matching(f, query);
    if found.is_empty() {
        return Err(Failure::new("not_found", "No app that is running now has that name or key.").with_value(OsStr::new(query)));
    }
    let no_desktop = no_desktop_keys(f, windows_dir);
    let total = found.len();
    let rows: Vec<J> = found
        .iter()
        .take(MATCHES_LISTED)
        .map(|a| {
            let mut r = app_row(f, a, svc, &no_desktop);
            let version = a.version.as_ref().map(|v| obj! { "product" => v.product.as_str(), "description" => v.description.as_str(), "company" => v.company.as_str(), "version" => v.version.as_str() });
            r.set("version", version.unwrap_or(J::Null));
            r.set("headline", crate::report::headline(a));
            let (m, n) = members(f, a, svc);
            r.set("members", m);
            r.set("members_total", n);
            r.set("more", n > MEMBERS_LISTED);
            if text {
                let (report, cut) = capped_text(crate::report::app_text(f, a, crate::VERSION), REPORT_CAP);
                r.set("report", report);
                r.set("report_cut", cut);
            }
            r
        })
        .collect();
    let first = found[0];
    let names = first.tags.names();
    let engines = if names.is_empty() { String::new() } else { format!(" ({})", names.join(", ")) };
    let n = first.members.len();
    let mut s = format!("{} uses {} of memory in {} process{}{engines}.", core::clean_name(&first.name, SUMMARY_NAME), crate::format::bytes(first.private), n, if n == 1 { "" } else { "es" });
    if total > 1 {
        s.push_str(&format!(" {total} apps match; tell them apart by key."));
    }
    Ok(J::result(s, vec![("matches", J::Arr(rows)), ("matches_total", J::from(total)), ("more", J::from(total > MATCHES_LISTED))]))
}

// ---------- end (the window's End app) ----------

/// Whether the sample saw any window. Windows shows a process only the windows of its own desktop,
/// so from a service, an SSH session or a task that runs whether the user is signed in or not it
/// sees none, and a program is never an app of its own by its window there.
fn windows_seen(f: &Frame) -> bool {
    f.procs.iter().any(|p| p.window)
}

/// With no window seen: the keys of the apps that could hold a program the window, seeing its
/// window, would count as an app of its own; end refuses them (no_desktop) and apps and app say so
/// up front. Grouped again as if every process had a window, such an app loses a member; an app of
/// one exe and its helpers never does. Empty when a window was seen.
fn no_desktop_keys(f: &Frame, windows_dir: &str) -> HashSet<String> {
    if windows_seen(f) {
        return HashSet::new();
    }
    let mut all = f.procs.clone();
    for p in &mut all {
        p.window = true;
    }
    let own_session = f.procs.iter().find(|p| p.pid == f.own_pid).map(|p| p.session);
    let regrouped: HashMap<String, Vec<usize>> = crate::group::group(&all, windows_dir, own_session).into_iter().map(|g| (g.key, g.members)).collect();
    f.apps.iter().filter(|a| regrouped.get(&a.key).is_none_or(|m| *m != a.members)).map(|a| a.key.clone()).collect()
}

/// `end <key>`: the window's End app (`end_confirmed`): the app as it is in a fresh sample, refused
/// when the window's keeps hold (`AppStat::keep`, `keep_why`, with this command line as the
/// measuring process), else each process (roots first, `Frame::idents`) ended by its pid and start
/// through the window's engine (`Services::end`: `procs::end`), one at a time so the answer says
/// what became of each.
fn end_app(key: &str, svc: &Services) -> Outcome<J> {
    let mut src = (svc.source)();
    // One sample is enough: End app needs who is in the app and its keeps, not the CPU.
    let raw = src.sample();
    let windows_dir = raw.windows_dir.clone();
    let f = Meter::new().update(raw);
    let q = key.to_lowercase();
    let Some(a) = f.app(&q) else {
        let f2 = Failure::new("not_found", "No app that is running now has that key; nothing was ended.").with_value(OsStr::new(key));
        let named = f.apps.iter().any(|a| a.name.to_lowercase() == q);
        return Outcome::fail(if named { f2.with_state("not_a_key") } else { f2 });
    };
    if let Some(k) = a.keep {
        return Outcome::fail(Failure::refused("The window does not offer End app for that app; nothing was ended.", end_word(k)).with_value(OsStr::new(key)));
    }
    if no_desktop_keys(&f, &windows_dir).contains(&a.key) {
        return Outcome::fail(Failure::refused("No window can be seen from here, so this app may hold a program the window counts as an app of its own; nothing was ended.", "no_desktop").with_value(OsStr::new(key)));
    }
    let ids = f.idents(a);
    let mut rows = Vec::new();
    let mut done = Ended::default();
    for &id in &ids {
        let out = (svc.end)(&[id]);
        let outcome = if out.ended > 0 {
            "ended"
        } else if out.refused > 0 {
            "refused"
        } else {
            "gone"
        };
        done.ended += out.ended;
        done.gone += out.gone;
        done.refused += out.refused;
        if rows.len() < MEMBERS_LISTED {
            let name = f.procs.iter().find(|p| p.ident() == id).map(|p| p.name.to_string());
            rows.push(obj! { "pid" => id.0, "started" => filetime_ms(id.1).and_then(|ms| svc.iso_ms(ms)), "name" => name, "outcome" => outcome });
        }
    }
    let n = ids.len();
    let name = core::clean_name(&a.name, SUMMARY_NAME);
    let s = if done.refused == 0 && done.ended > 0 {
        match (n, done.gone) {
            (1, _) => format!("Ended {name}."),
            (_, 0) => format!("Ended {name}: {n} processes."),
            (_, g) => format!("Ended {name}: {} of {n} processes ({g} had already ended).", done.ended),
        }
    } else if done.refused == 0 {
        format!("{name} had already ended: nothing was done.")
    } else {
        // Only what this command ended counts as ended; one that had already gone is said apart.
        let gone = if done.gone == 0 { String::new() } else { format!(", {} had already ended", done.gone) };
        format!("Ended {} of {n} processes of {name}; {} could not be ended{gone}.", done.ended, done.refused)
    };
    let result = J::result(
        s,
        vec![
            ("key", J::from(a.key.as_str())),
            ("name", J::from(crate::procs::clean(&a.name, NAME_CAP))),
            ("processes", J::from(n)),
            ("ended", J::from(done.ended)),
            ("gone", J::from(done.gone)),
            ("refused", J::from(done.refused)),
            ("members", J::Arr(rows)),
            ("members_total", J::from(n)),
            ("more", J::from(n > MEMBERS_LISTED)),
        ],
    );
    let state = if svc.elevated == Some(true) { "not_allowed" } else { "needs_admin" };
    let error = if done.refused == 0 && done.ended > 0 {
        None
    } else if done.refused == 0 {
        Some(Failure::new("changed", "Every process of that app had already ended.").with_state("gone"))
    } else if done.ended + done.gone == 0 {
        Some(Failure::refused("Windows would not end any process of that app (access denied: they may run as administrator).", state))
    } else {
        Some(Failure::new("partial", "Some processes of that app could not be ended (access denied: they may run as administrator).").with_state(state))
    };
    Outcome { result: Some(result), error: error.map(|e| e.with_value(OsStr::new(key))) }
}

// ---------- watch ----------

/// An app's numbers over a watch.
#[derive(Clone, Debug, PartialEq)]
struct Agg {
    key: String,
    name: String,
    tags: Tags,
    first: u64,
    last: u64,
    min: u64,
    max: u64,
    sum: u128,
    seen: u64,
    cpu_sum: f64,
    cpu_n: u64,
    cpu_max: Option<f64>,
    procs_min: usize,
    procs_max: usize,
    first_ms: i64,
    last_ms: i64,
    /// The sample it was last in (to tell a gap: `restarted`).
    last_k: u64,
    restarted: bool,
}

impl Agg {
    fn new(a: &AppStat, k: u64, now: i64) -> Agg {
        Agg {
            key: a.key.clone(),
            name: crate::procs::clean(&a.name, NAME_CAP),
            tags: a.tags,
            first: a.private,
            last: a.private,
            min: a.private,
            max: a.private,
            sum: 0,
            seen: 0,
            cpu_sum: 0.0,
            cpu_n: 0,
            cpu_max: None,
            procs_min: a.members.len(),
            procs_max: a.members.len(),
            first_ms: now,
            last_ms: now,
            last_k: k,
            restarted: false,
        }
    }

    fn add(&mut self, a: &AppStat, cpu_pct: Option<f64>, k: u64, now: i64) {
        if self.seen > 0 && k > self.last_k + 1 {
            self.restarted = true;
        }
        // The name and engines as last seen (the first samples may not have read them yet).
        self.name = crate::procs::clean(&a.name, NAME_CAP);
        self.tags = a.tags;
        self.last = a.private;
        self.min = self.min.min(a.private);
        self.max = self.max.max(a.private);
        self.sum += u128::from(a.private);
        self.seen += 1;
        if let Some(c) = cpu_pct {
            self.cpu_sum += c;
            self.cpu_n += 1;
            self.cpu_max = Some(self.cpu_max.map_or(c, |m: f64| m.max(c)));
        }
        self.procs_min = self.procs_min.min(a.members.len());
        self.procs_max = self.procs_max.max(a.members.len());
        self.last_ms = now;
        self.last_k = k;
    }
}

/// A watch's answer as it stands: the numbers only, from which `json` writes the document and
/// `summary` the words (also when `status` rebuilds it from a run file).
#[derive(Clone, Debug, PartialEq)]
struct Report {
    state: Option<RunState>,
    run: Option<RunMeta>,
    from: String,
    to: String,
    interval_ms: u64,
    samples: u64,
    followed: Vec<Followed>,
    rows: Vec<Row>,
    apps_total: u64,
    untracked: u64,
    ram_min: Option<u64>,
    ram_max: Option<u64>,
    cpu_avg: Option<f64>,
    cpu_max: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
struct RunMeta {
    id: String,
    file: PathBuf,
    pid: Option<u32>,
    pid_started: Option<i64>,
    from: String,
    to: String,
}

/// One app's line of a watch.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    key: String,
    name: String,
    tags: Vec<&'static str>,
    first: u64,
    last: u64,
    min: u64,
    max: u64,
    avg: u64,
    cpu_avg: Option<f64>,
    cpu_max: Option<f64>,
    procs_min: u64,
    procs_max: u64,
    first_seen: String,
    last_seen: String,
    seen: u64,
    restarted: bool,
}

impl Row {
    fn growth(&self) -> i64 {
        self.last as i64 - self.first as i64
    }

    /// Bytes per hour, over at least a minute between first and last seen.
    fn per_hour(&self, span_ms: Option<i64>) -> Option<i64> {
        span_ms.filter(|&s| s >= 60_000).map(|s| (self.growth() as f64 * 3_600_000.0 / s as f64).round() as i64)
    }
}

/// How long between two RFC 3339 times this app wrote (same zone rules: their offsets are in them).
fn span_ms(a: &str, b: &str) -> Option<i64> {
    Some(iso_unix_ms(b)? - iso_unix_ms(a)?)
}

/// An RFC 3339 time as VibeMeter writes it (`2026-11-24T14:00:00+01:00`, with or without `.mmm`)
/// as ms since 1970; None for anything else.
fn iso_unix_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let num = |r: std::ops::Range<usize>| -> Option<i64> { s.get(r.clone()).filter(|t| t.bytes().all(|c| c.is_ascii_digit()) && t.len() == r.len()).and_then(|t| t.parse().ok()) };
    if b.len() < 25 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (y, mo, d, h, mi, se) = (num(0..4)?, num(5..7)?, num(8..10)?, num(11..13)?, num(14..16)?, num(17..19)?);
    let (ms, rest) = if b[19] == b'.' { (num(20..23)?, 23) } else { (0, 19) };
    let off = &s[rest..];
    let ob = off.as_bytes();
    if ob.len() != 6 || !matches!(ob[0], b'+' | b'-') || ob[3] != b':' {
        return None;
    }
    let (oh, om) = (off[1..3].parse::<i64>().ok()?, off[4..6].parse::<i64>().ok()?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 59 || oh > 23 || om > 59 {
        return None;
    }
    let sign = if ob[0] == b'-' { -1 } else { 1 };
    let local = core::days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + se;
    Some((local - sign * (oh * 3600 + om * 60)) * 1000 + ms)
}

impl Report {
    fn json(&self) -> J {
        let mut v: Vec<(&str, J)> = Vec::new();
        if let Some(s) = self.state {
            v.push(("state", J::from(s.word())));
        }
        if let Some(m) = &self.run {
            let (file, lossy) = core::lossy_os(m.file.as_os_str());
            let mut run = obj! { "id" => m.id.as_str(), "file" => file, "pid" => m.pid, "pid_started" => m.pid_started, "from" => m.from.as_str(), "to" => m.to.as_str() };
            if lossy {
                run.set("lossy", true);
            }
            v.push(("run", run));
        }
        v.push(("window", obj! { "from" => self.from.as_str(), "to" => self.to.as_str(), "interval_ms" => self.interval_ms }));
        v.push(("samples", J::from(self.samples)));
        if !self.followed.is_empty() {
            v.push(("followed", J::Arr(self.followed.iter().map(|(asked, keys, total)| obj! { "asked" => asked.as_str(), "keys" => J::Arr(keys.iter().map(|k| J::from(k.as_str())).collect()), "keys_total" => *total }).collect())));
        }
        let rows = self
            .rows
            .iter()
            .map(|r| {
                obj! {
                    "key" => r.key.as_str(),
                    "name" => r.name.as_str(),
                    "tags" => J::Arr(r.tags.iter().map(|t| J::from(*t)).collect()),
                    "private" => obj! { "first" => r.first, "last" => r.last, "min" => r.min, "max" => r.max, "avg" => r.avg },
                    "growth" => obj! { "bytes" => r.growth(), "per_hour" => r.per_hour(span_ms(&r.first_seen, &r.last_seen)) },
                    "cpu_pct" => obj! { "avg" => r.cpu_avg, "max" => r.cpu_max },
                    "processes" => obj! { "min" => r.procs_min, "max" => r.procs_max },
                    "first_seen" => r.first_seen.as_str(),
                    "last_seen" => r.last_seen.as_str(),
                    "seen" => r.seen,
                    "restarted" => r.restarted,
                }
            })
            .collect();
        v.push(("apps", J::Arr(rows)));
        v.push(("apps_total", J::from(self.apps_total)));
        v.push(("more", J::from(self.apps_total > self.rows.len() as u64)));
        v.push(("untracked", J::from(self.untracked)));
        v.push(("totals", obj! { "ram_in_use" => obj! { "min" => self.ram_min, "max" => self.ram_max }, "cpu_pct" => obj! { "avg" => self.cpu_avg, "max" => self.cpu_max } }));
        J::result(self.summary(), v)
    }

    /// One or two plain sentences, from the numbers alone (names cleaned and cut).
    fn summary(&self) -> String {
        let going = matches!(self.state, Some(RunState::Waiting | RunState::Running));
        if self.samples == 0 {
            return if going { "The watch has not taken a sample yet.".into() } else { "The watch took no sample.".into() };
        }
        let span = span_ms(&self.from, &self.to).unwrap_or(0).max(0) as u64;
        let over = if going { format!("So far ({} sample{})", self.samples, if self.samples == 1 { "" } else { "s" }) } else { format!("Over {}", words_for(span)) };
        let grower = self.rows.iter().filter(|r| r.growth() > 0).max_by_key(|r| (r.growth(), std::cmp::Reverse(r.key.clone())));
        let b = crate::format::bytes;
        let mut s = match grower {
            Some(r) => {
                let per = r.per_hour(span_ms(&r.first_seen, &r.last_seen)).map_or(String::new(), |p| format!(" (+{}/h)", b(p.max(0) as u64)));
                let held = if r.procs_min == r.procs_max { format!(" while its process count stayed at {}", r.procs_min) } else { format!(" with {} to {} processes", r.procs_min, r.procs_max) };
                format!("{over}, {} grew from {} to {}{per}{held}.", core::clean_name(&r.name, SUMMARY_NAME), b(r.first), b(r.last))
            }
            None if self.rows.is_empty() => format!("{over}, none of the apps asked for was running."),
            None => format!("{over}, no listed app grew."),
        };
        if let Some(r) = grower {
            // The next one: named when it grew 50 MB or more, else "nothing else" (as the window's
            // chart would show it: small growth is noise).
            const NOTED: i64 = 50 * 1024 * 1024;
            match self.rows.iter().filter(|x| x.key != r.key && x.growth() >= NOTED).max_by_key(|x| (x.growth(), std::cmp::Reverse(x.key.clone()))) {
                Some(n) => s.push_str(&format!(" Next: {} (+{}).", core::clean_name(&n.name, SUMMARY_NAME), b(n.growth() as u64))),
                None => s.push_str(" Nothing else listed grew more than 50 MB."),
            }
        }
        let restarted = self.rows.iter().filter(|r| r.restarted).count();
        if restarted > 0 {
            s.push_str(&format!(" {restarted} app{} went away and came back.", if restarted == 1 { "" } else { "s" }));
        }
        s
    }
}

/// "10 min", "1 h 30 min", "45 s": a window's length in a summary.
fn words_for(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min", (s + 30) / 60)
    } else {
        let (h, m) = (s / 3600, (s % 3600 + 30) / 60);
        if m == 0 || m == 60 { format!("{} h", h + u64::from(m == 60)) } else { format!("{h} h {m} min") }
    }
}

/// The keys each `--app` stands for at the start of a watch (`matching`, at most 10 apps each); a
/// key-shaped value of an app not running yet is followed as given; a name that matches nothing
/// is `not_found` (nothing would be watched for it).
fn resolve(f: &Frame, asked: &[String]) -> Result<Vec<Followed>, Failure> {
    let mut out = Vec::new();
    for a in asked {
        let all = matching(f, a);
        let total = all.len() as u64;
        let mut keys: Vec<String> = all.into_iter().take(KEYS_PER_APP).map(|x| x.key.clone()).collect();
        let key_shaped = a.contains('\\') || a.to_lowercase().starts_with("name:") || a.eq_ignore_ascii_case(crate::group::WINDOWS);
        if keys.is_empty() && key_shaped {
            keys.push(a.to_lowercase());
        }
        if keys.is_empty() {
            return Err(Failure::new("not_found", "No app that is running now has that name, so it cannot be followed.").with_state("no_such_app").with_value(OsStr::new(a)));
        }
        let total = total.max(keys.len() as u64);
        out.push((a.clone(), keys, total));
    }
    Ok(out)
}

/// An `--app` as asked, the keys it stands for (at most 10) and how many apps it matched.
type Followed = (String, Vec<String>, u64);

/// A field as the family's CSV writes it (VibeSpace's `CsvFormat::field` with a comma): text a
/// spreadsheet would run as a formula gets an apostrophe; quoted when it holds a comma, a quote, a
/// line break or edge spaces.
fn csv_field(v: &str, text: bool) -> String {
    let mut v = v.to_string();
    if text && v.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        v.insert(0, '\'');
    }
    if v.contains([',', '"', '\r', '\n']) || v.starts_with(' ') || v.ends_with(' ') {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v
    }
}

/// The samples file as a watch writes it, over the guard's temporary file.
struct Samples {
    w: Option<std::io::BufWriter<std::fs::File>>,
    failed: Option<String>,
}

impl Samples {
    fn over(file: std::fs::File) -> Samples {
        let mut s = Samples { w: Some(std::io::BufWriter::new(file)), failed: None };
        s.line("time,key,name,private,working_set,cpu_pct,processes");
        s
    }

    fn line(&mut self, l: &str) {
        if let Some(w) = &mut self.w
            && let Err(e) = w.write_all(l.as_bytes()).and_then(|_| w.write_all(b"\r\n"))
        {
            self.failed = Some(core::os_words(&e));
            self.w = None;
        }
    }

    fn finish(&mut self) -> Result<(), String> {
        if let Some(mut w) = self.w.take()
            && let Err(e) = w.flush()
        {
            self.failed = Some(core::os_words(&e));
        }
        self.failed.take().map_or(Ok(()), Err)
    }
}

/// A background watch: its id, its run file, and what the machinery needs.
struct Live {
    id: String,
    file: PathBuf,
    shown: PathBuf,
    cfg: cli_runs::Config,
}

/// The watch under way.
struct Watch<'a> {
    a: &'a WatchArgs,
    svc: &'a Services,
    live: Option<&'a Live>,
    src: Box<dyn Source>,
    meter: Meter,
    followed: Vec<Followed>,
    aggs: HashMap<String, Agg>,
    untracked: std::collections::HashSet<String>,
    k: u64,
    from_ms: i64,
    to_ms: i64,
    /// When the last sample was taken.
    last_ms: i64,
    ram: (Option<u64>, Option<u64>),
    cpu_sum: f64,
    cpu_n: u64,
    cpu_max: Option<f64>,
    samples: Option<Samples>,
    /// The first sample, taken before the samples file is open: its rows go in first.
    first: Option<(Frame, i64)>,
    saved_at: Option<i64>,
}

/// A watch made ready: what each `--app` stands for (for a background one before its copy takes its
/// place, so `start` answers a name that matches nothing as not_found). Only `--app` needs a sample
/// for that, and that sample is never recorded: in it the copy and the `start` that waits for it
/// both still count inside the caller's app. Without `--app` nothing is sampled before the watch
/// begins (`first_sample`, after a background copy has taken its place).
fn begin<'a>(a: &'a WatchArgs, svc: &'a Services, live: Option<&'a Live>) -> Result<Watch<'a>, Failure> {
    let mut src = (svc.source)();
    let now = (svc.now_ms)();
    // Resolving names may happen long before the first recorded sample.
    let followed = if a.apps.is_empty() { Vec::new() } else { resolve(&Meter::new().update(src.sample()), &a.apps)? };
    let meter = Meter::new();
    Ok(Watch {
        a,
        svc,
        live,
        src,
        meter,
        followed,
        aggs: HashMap::new(),
        untracked: Default::default(),
        k: 0,
        from_ms: now,
        to_ms: now + a.for_ms as i64,
        last_ms: now,
        ram: (None, None),
        cpu_sum: 0.0,
        cpu_n: 0,
        cpu_max: None,
        samples: None,
        first: None,
        saved_at: None,
    })
}

impl Watch<'_> {
    /// The watch begins: its first recorded sample, its window from now.
    fn first_sample(&mut self) {
        let now = (self.svc.now_ms)();
        (self.from_ms, self.to_ms) = (now, now + self.a.for_ms as i64);
        let f = self.meter.update(self.src.sample());
        let now = (self.svc.now_ms)();
        self.record(&f, now);
        // Its rows went to the samples file in `record` when it was open; kept for one opened later.
        if self.samples.is_none() {
            self.first = Some((f, now));
        }
    }

    /// Whether an app is one this watch keeps numbers for.
    fn wanted(&self, a: &AppStat) -> bool {
        if self.a.no_windows && a.windows {
            return false;
        }
        self.followed.is_empty() || self.followed.iter().any(|(_, keys, _)| keys.contains(&a.key))
    }

    fn record(&mut self, f: &Frame, now: i64) {
        let k = self.k;
        self.last_ms = now;
        let t = &f.totals;
        let in_use = t.ram_total.saturating_sub(t.ram_available);
        self.ram = (Some(self.ram.0.map_or(in_use, |m| m.min(in_use))), Some(self.ram.1.map_or(in_use, |m| m.max(in_use))));
        if let Some(c) = t.cpu {
            let pct = round2(c * 100.0);
            self.cpu_sum += pct;
            self.cpu_n += 1;
            self.cpu_max = Some(self.cpu_max.map_or(pct, |m: f64| m.max(pct)));
        }
        let wanted: Vec<&AppStat> = f.apps.iter().filter(|a| self.wanted(a)).collect();
        for a in wanted {
            let cpu = machine_pct(a.cpu, t.cpus);
            let room = self.aggs.len() < TRACKED_MAX;
            match self.aggs.get_mut(&a.key) {
                Some(g) => g.add(a, cpu, k, now),
                None if room => {
                    let mut g = Agg::new(a, k, now);
                    g.add(a, cpu, k, now);
                    self.aggs.insert(a.key.clone(), g);
                }
                None => {
                    if self.untracked.len() < 100_000 {
                        self.untracked.insert(a.key.clone());
                    }
                }
            }
        }
        self.write_rows(f, now);
        self.k += 1;
    }

    /// The samples file's rows of one sample: each followed app, or that sample's top apps by
    /// private memory.
    fn write_rows(&mut self, f: &Frame, now: i64) {
        if self.samples.is_none() {
            return;
        }
        let mut rows: Vec<&AppStat> = f.apps.iter().filter(|a| self.wanted(a)).collect();
        if self.followed.is_empty() {
            rows.sort_by(|x, y| y.private.cmp(&x.private).then_with(|| x.key.cmp(&y.key)));
            rows.truncate(self.a.top);
        }
        let time = self.svc.iso_ms(now).unwrap_or_default();
        let lines: Vec<String> = rows
            .iter()
            .map(|a| {
                let cpu = machine_pct(a.cpu, f.totals.cpus).map_or(String::new(), |c| format!("{c:.2}"));
                [csv_field(&time, false), csv_field(&a.key, true), csv_field(&crate::procs::clean(&a.name, NAME_CAP), true), a.private.to_string(), a.working_set.to_string(), cpu, a.members.len().to_string()].join(",")
            })
            .collect();
        if let Some(s) = self.samples.as_mut() {
            for l in lines {
                s.line(&l);
            }
        }
    }

    /// Wait until `until` (ms since 1970), but sleep no longer than `most` ms in all, so a clock set
    /// back does not hold the watch for the size of the jump; a background watch looks for a stop
    /// request meanwhile and saves its file. True when asked to stop.
    fn wait(&mut self, until: i64, most: u64) -> bool {
        let mut slept: u64 = 0;
        loop {
            if let Some(l) = self.live {
                if cli_runs::pending(&l.cfg, &l.id, "stop") {
                    return true;
                }
                let now = (self.svc.now_ms)();
                // A clock set back saves now instead of when it has caught up again.
                if self.saved_at.is_none_or(|t| now >= t + SAVE_MS as i64 || now < t) {
                    self.save(RunState::Running, None);
                }
            }
            let left = (until - (self.svc.now_ms)()).min(most.saturating_sub(slept) as i64);
            if left <= 0 {
                return false;
            }
            let step = if self.live.is_some() { (left as u64).min(POLL_MS) } else { left as u64 };
            (self.svc.pause)(step);
            slept += step;
        }
    }

    /// The watch's window of samples: one every interval, the last at its end. The state it ended in.
    fn go(&mut self) -> RunState {
        if self.k == 0 {
            self.first_sample();
        }
        let step = self.a.interval_ms as i64;
        let mut n: i64 = 1;
        loop {
            let tick = (self.from_ms + n * step).min(self.to_ms);
            if self.wait(tick, self.a.interval_ms) {
                return RunState::Stopped;
            }
            let f = self.meter.update(self.src.sample());
            let now = (self.svc.now_ms)();
            self.record(&f, now);
            // The end reached, or passed while the PC slept: the window is over.
            if tick >= self.to_ms || now >= self.to_ms {
                return RunState::Done;
            }
            // Ticks missed while the PC slept or the clock jumped ahead are not made up back to
            // back: the sample just taken covers the gap, and the next is the first tick after now.
            n = (n + 1).max((now - self.from_ms) / step + 1);
        }
    }

    fn report(&self, state: Option<RunState>) -> Report {
        let iso = |ms: i64| self.svc.iso(ms).unwrap_or_default();
        let row = |g: &Agg| Row {
            key: g.key.clone(),
            name: g.name.clone(),
            tags: g.tags.names(),
            first: g.first,
            last: g.last,
            min: g.min,
            max: g.max,
            avg: if g.seen > 0 { (g.sum / u128::from(g.seen)) as u64 } else { 0 },
            cpu_avg: (g.cpu_n > 0).then(|| round2(g.cpu_sum / g.cpu_n as f64)),
            cpu_max: g.cpu_max,
            procs_min: g.procs_min as u64,
            procs_max: g.procs_max as u64,
            first_seen: iso(g.first_ms),
            last_seen: iso(g.last_ms),
            seen: g.seen,
            restarted: g.restarted,
        };
        let rows: Vec<Row> = if self.followed.is_empty() {
            let mut v: Vec<&Agg> = self.aggs.values().collect();
            v.sort_by(|x, y| y.max.cmp(&x.max).then_with(|| x.key.cmp(&y.key)));
            v.into_iter().take(self.a.top).map(row).collect()
        } else {
            let mut keys: Vec<&String> = Vec::new();
            for (_, ks, _) in &self.followed {
                for k in ks {
                    if !keys.contains(&k) {
                        keys.push(k);
                    }
                }
            }
            keys.into_iter().filter_map(|k| self.aggs.get(k)).map(row).collect()
        };
        let run = state.and(self.live).map(|l| RunMeta { id: l.id.clone(), file: l.shown.clone(), pid: Some(std::process::id()), pid_started: cli_runs::own_start(), from: iso(self.from_ms), to: iso(self.to_ms) });
        // Include a final wake sample past the deadline. Keep the original schedule in run.
        let to = match state {
            Some(RunState::Stopped) => self.last_ms,
            Some(RunState::Done) => self.last_ms.max(self.to_ms),
            _ => self.to_ms,
        };
        Report {
            state,
            run,
            from: iso(self.from_ms),
            to: iso(to),
            interval_ms: self.a.interval_ms,
            samples: self.k,
            followed: self.followed.clone(),
            apps_total: self.aggs.len() as u64,
            rows,
            untracked: self.untracked.len() as u64,
            ram_min: self.ram.0,
            ram_max: self.ram.1,
            cpu_avg: (self.cpu_n > 0).then(|| round2(self.cpu_sum / self.cpu_n as f64)),
            cpu_max: self.cpu_max,
        }
    }

    /// A background watch's file, rewritten whole (beside it, then moved over it).
    fn save(&mut self, state: RunState, error: Option<&Failure>) {
        let Some(l) = self.live else { return };
        let result = self.report(Some(state)).json();
        let doc = run_document(&result, error);
        // What a panic marks failed from now on (the whole result, as saved).
        *LIVE_RUN.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
        let _ = cli_runs::save(&l.file, doc.as_bytes());
        self.saved_at = Some((self.svc.now_ms)());
    }
}

/// A watch, its samples file written through the guard's streaming writer
/// (`cli_guard::write_output_with`): the output rule once more (a background watch's file, maybe
/// hours after `start` checked it), then the folder held open for the whole watch, the rows
/// written into a temporary file made inside it, and the file put under its name only when the
/// watch ends (never replacing without `--overwrite`). A watch killed before leaves no half file
/// under that name: at most the guard's `~*.tmp` in that folder.
fn watch_with_samples(w: &mut Watch, call: &Call) -> (RunState, Option<Failure>) {
    let Some(out) = call.file("--samples") else { return (w.go(), None) };
    let (path, shown) = (out.path.clone(), out.path.shown());
    let partial = |inner: Failure| Failure { state: inner.state, detail: inner.detail, ..Failure::new("partial", "The watch is done, but its samples file could not be put in place.").with_path(&shown) };
    if let Err(r) = guard::check_output(&path, &[".csv"], true, &protected(w.svc), &*w.svc.probe) {
        let state = w.go();
        return (state, Some(partial(core::file_refusal(&APP, "--samples", &[".csv"], &shown, r))));
    }
    let mut ended: Option<RunState> = None;
    let mut cut: Option<String> = None;
    let placed = guard::write_output_with(&path, call.overwrite, &protected(w.svc), &mut |f: &mut std::fs::File| {
        w.samples = Some(Samples::over(f.try_clone()?));
        // A sample taken before the file was open goes in first (none, since the watch's first
        // recorded sample is taken in `go`).
        if let Some((first, at)) = w.first.take() {
            w.write_rows(&first, at);
        }
        ended = Some(w.go());
        if let Some(mut s) = w.samples.take()
            && let Err(e) = s.finish()
        {
            cut = Some(e);
        }
        Ok(())
    });
    let error = match placed {
        Ok(()) => cut.map(|e| Failure::new("partial", "The watch is done, but its samples file could not be written to the end.").with_state("samples_cut").with_path(&shown).with_detail(e)),
        Err(guard::WriteError::Exists) => Some(Failure::new("partial", "The watch is done, but something appeared at the samples file's path meanwhile, so it was not replaced.").with_state("appeared").with_path(&shown)),
        Err(e) => Some(partial(core::write_failure(&APP, "--samples", &shown, e))),
    };
    // The writer failed before the watch began (its folder could not be held): it watches all the
    // same, and says the file is not there.
    let state = match ended {
        Some(s) => s,
        None => w.go(),
    };
    (state, error)
}

fn watch_now(a: &WatchArgs, call: &Call, svc: &Services) -> Outcome<J> {
    let mut w = match begin(a, svc, None) {
        Ok(w) => w,
        Err(f) => return Outcome::fail(f),
    };
    let (state, error) = watch_with_samples(&mut w, call);
    Outcome { result: Some(w.report(Some(state)).json_plain()), error }
}

impl Report {
    /// A foreground watch's answer: the report without its run state.
    fn json_plain(&self) -> J {
        Report { state: None, run: None, ..self.clone() }.json()
    }
}

// ---------- start, the background watch, status, stop, runs ----------

/// The local time now as `YYYYMMDD-HHMMSS` (a run id's start).
fn stamp(svc: &Services) -> String {
    let now = (svc.now_ms)();
    let off = (svc.offset)(now.div_euclid(1000)).unwrap_or(0);
    let local = now.div_euclid(1000) + i64::from(off) * 60;
    let (y, m, d) = core::civil_from_days(local.div_euclid(86_400));
    let s = local.rem_euclid(86_400);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// `start watch [watch's arguments]`: the watch detached. The background copy's line is
/// `_detached <id> <file>` and the watch's own line as the table writes it
/// (`cli_core::command_line`: its samples file by full path, the copy starts elsewhere).
fn start_watch(a: &WatchArgs, copy: Vec<OsString>, call: &Call, svc: &Services) -> Result<J, Failure> {
    let cfg = svc.runs_config();
    let host = RunHost { svc };
    let now = (svc.now_ms)();
    let (from, to) = (svc.iso(now).unwrap_or_default(), svc.iso(now + a.for_ms as i64).unwrap_or_default());
    let out = call.file("--out");
    let shown_out = out.map(|o| o.path.shown());
    let first = |id: &str, file: &Path| {
        let report = Report {
            state: Some(RunState::Waiting),
            run: Some(RunMeta { id: id.to_string(), file: shown_out.clone().unwrap_or_else(|| file.to_path_buf()), pid: None, pid_started: None, from: from.clone(), to: to.clone() }),
            from: from.clone(),
            to: to.clone(),
            interval_ms: a.interval_ms,
            samples: 0,
            followed: Vec::new(),
            rows: Vec::new(),
            apps_total: 0,
            untracked: 0,
            ram_min: None,
            ram_max: None,
            cpu_avg: None,
            cpu_max: None,
        };
        run_document(&report.json(), None).into_bytes()
    };
    let args = |_: &str, _: &Path| copy.clone();
    let place = out.map(|o| (o.path.as_path(), call.overwrite));
    let s = cli_runs::start(&cfg, &host, cli_runs::Detach { place, stamp: stamp(svc), first: &first, args: &args })?;
    let file = shown_out.unwrap_or_else(|| s.file.clone());
    let (file_text, lossy) = core::lossy_os(file.as_os_str());
    let mut run = obj! { "id" => s.id.as_str(), "file" => file_text, "pid" => s.pid, "pid_started" => s.pid_started, "from" => from.as_str(), "to" => to.as_str() };
    if lossy {
        run.set("lossy", true);
    }
    let what = if a.apps.is_empty() { "every app".to_string() } else { format!("{} app name{}", a.apps.len(), if a.apps.len() == 1 { "" } else { "s" }) };
    let summary = format!("A background watch samples {what} every {} until {}.", core::duration_text(std::time::Duration::from_millis(a.interval_ms)), to.get(11..16).unwrap_or(""));
    Ok(J::result(summary, vec![("run", run)]))
}

/// The background copy: `_detached <id> <file> watch <watch's line>`. Its document goes to its run
/// file; stdout is nobody's. Its own checks first (each `--app` must stand for an app), then it
/// takes over only the file `start` prepared, holding its lock and a slot (`cli_runs::take_over`).
fn detached(id: String, file: PathBuf, a: &WatchArgs, call: &Call, svc: &Services) -> Outcome<J> {
    let cfg = svc.runs_config();
    let host = RunHost { svc };
    let shown = check(file.as_os_str(), "run file", svc).map(|k| k.shown()).unwrap_or_else(|_| file.clone());
    let live = Live { id: id.clone(), file: file.clone(), shown: shown.clone(), cfg: cfg.clone() };
    let mut w = match begin(a, svc, Some(&live)) {
        Ok(w) => w,
        Err(f) => {
            let mut r = cli_runs::Refusal::new(f.code, "The background run did not begin.");
            if let Some(s) = f.state {
                r = r.state(s);
            }
            // The app name that stood for no app (no_such_app), so start can name it.
            if let Some(v) = &f.value {
                r = r.value(v.as_str());
            }
            cli_runs::refuse_start(&cfg, &id, &r);
            return Outcome::fail(f);
        }
    };
    let c = cli_runs::Child { id: id.clone(), file: file.clone(), command: "watch".into(), rest: Vec::new() };
    let taken = match cli_runs::take_over(&cfg, &host, &c, false) {
        Ok(t) => t,
        Err(f) => return Outcome::fail(f),
    };
    // Before its first save, the result a panic would mark: a whole one, with no sample yet.
    *LIVE_RUN.lock().unwrap_or_else(|e| e.into_inner()) = Some(w.report(Some(RunState::Running)).json());
    #[cfg(feature = "dev-hooks")]
    if dev("detached") {
        panic!("a panic on purpose (VIBEMETER_DEV_PANIC)");
    }
    w.save(RunState::Running, None);
    let (state, error) = watch_with_samples(&mut w, call);
    w.save(state, error.as_ref());
    cli_runs::finish(&cfg, &id, state);
    let outcome = Outcome { result: Some(w.report(Some(state)).json()), error };
    drop(w);
    drop(taken);
    outcome
}

// ---------- rebuilding a run file (status, runs) ----------

type V = serde_json::Value;

/// Text from a run file: a string within `cap` characters, cleaned as the engine cleans outside
/// text; None for anything else.
fn text_of(v: &V, cap: usize) -> Option<String> {
    let s = v.as_str()?;
    (s.chars().count() <= cap).then(|| crate::procs::clean(s, cap))
}

/// What a key (and `--app`'s value) may be: not empty, at most 2048 characters, none below U+0020.
/// The writer's keys are the engine's: a lower-cased exe path (Windows' 1024-unit buffer, no
/// character below U+0020 in a name; U+007F to U+009F and the like are allowed), `name:<exe>`
/// (a cleaned name), `windows`, or a key-shaped `--app` lower-cased, which `app_values` holds to
/// this same rule.
fn key_text_ok(s: &str) -> bool {
    !s.is_empty() && s.chars().count() <= KEY_CAP && !s.chars().any(|c| c < ' ')
}

/// A key from a run file: as written (keys are exact), by `key_text_ok`.
fn key_of(v: &V) -> Option<String> {
    let s = v.as_str()?;
    key_text_ok(s).then(|| s.to_string())
}

/// A time from a run file: one this app writes (`Services::iso`, `iso_ms`), or "" (what it writes
/// for a moment Windows cannot convert).
fn time_of(v: &V) -> Option<String> {
    let s = v.as_str()?;
    (s.is_empty() || iso_unix_ms(s).is_some()).then(|| s.to_string())
}

fn u(v: &V, k: &str) -> Option<u64> {
    v.get(k)?.as_u64()
}

/// A number or null, as `Option`; None for a key missing or of another type.
fn opt_u(v: &V, k: &str) -> Option<Option<u64>> {
    match v.get(k)? {
        V::Null => Some(None),
        x => x.as_u64().map(Some),
    }
}

fn opt_f(v: &V, k: &str) -> Option<Option<f64>> {
    match v.get(k)? {
        V::Null => Some(None),
        x => x.as_f64().filter(|f| f.is_finite() && (0.0..=1e9).contains(f)).map(|f| Some(round2(f))),
    }
}

fn arr<'a>(v: &'a V, k: &str, max: usize) -> Option<&'a [V]> {
    v.get(k)?.as_array().filter(|a| a.len() <= max).map(Vec::as_slice)
}

impl Row {
    fn from_value(v: &V) -> Option<Row> {
        let p = v.get("private")?;
        let tags = arr(v, "tags", TAG_VALUES.len())?.iter().map(|t| t.as_str().and_then(|s| TAG_VALUES.iter().copied().find(|w| *w == s))).collect::<Option<Vec<_>>>()?;
        let cpu = v.get("cpu_pct")?;
        let counts = v.get("processes")?;
        Some(Row {
            key: key_of(v.get("key")?)?,
            name: text_of(v.get("name")?, NAME_CAP)?,
            tags,
            first: u(p, "first")?,
            last: u(p, "last")?,
            min: u(p, "min")?,
            max: u(p, "max")?,
            avg: u(p, "avg")?,
            cpu_avg: opt_f(cpu, "avg")?,
            cpu_max: opt_f(cpu, "max")?,
            procs_min: u(counts, "min")?,
            procs_max: u(counts, "max")?,
            first_seen: time_of(v.get("first_seen")?)?,
            last_seen: time_of(v.get("last_seen")?)?,
            seen: u(v, "seen")?,
            restarted: v.get("restarted")?.as_bool()?,
        })
    }
}

impl Report {
    /// A run file's result, rebuilt from its typed fields (every one checked); None when it is not
    /// a VibeMeter watch's document.
    fn from_value(doc: &V, cfg: &cli_runs::Config) -> Option<Report> {
        if doc.get("app")?.as_str()? != "vibemeter" || doc.get("command")?.as_str()? != "watch" {
            return None;
        }
        let r = doc.get("result")?;
        let state = cfg.state(r.get("state")?.as_str()?)?;
        let m = r.get("run")?;
        let run = RunMeta {
            id: m.get("id")?.as_str().filter(|s| cli_runs::is_id(s))?.to_string(),
            file: PathBuf::from(m.get("file")?.as_str()?),
            pid: opt_u(m, "pid")?.map(|p| u32::try_from(p).ok()).map_or(Some(None), |p| p.map(Some))?,
            pid_started: match m.get("pid_started")? {
                V::Null => None,
                x => Some(x.as_i64()?),
            },
            from: time_of(m.get("from")?)?,
            to: time_of(m.get("to")?)?,
        };
        let w = r.get("window")?;
        let followed = match r.get("followed") {
            None => Vec::new(),
            Some(_) => arr(r, "followed", WATCH_APPS)?
                .iter()
                .map(|f| {
                    let keys = arr(f, "keys", KEYS_PER_APP)?.iter().map(key_of).collect::<Option<Vec<_>>>()?;
                    let total = u(f, "keys_total")?.max(keys.len() as u64);
                    Some((key_of(f.get("asked")?)?, keys, total))
                })
                .collect::<Option<Vec<_>>>()?,
        };
        let rows = arr(r, "apps", WATCH_MAX as usize)?.iter().map(Row::from_value).collect::<Option<Vec<_>>>()?;
        let t = r.get("totals")?;
        let (ram, cpu) = (t.get("ram_in_use")?, t.get("cpu_pct")?);
        Some(Report {
            state: Some(state),
            run: Some(run),
            from: time_of(w.get("from")?)?,
            to: time_of(w.get("to")?)?,
            interval_ms: u(w, "interval_ms").filter(|i| [1000, 2000, 5000].contains(i))?,
            samples: u(r, "samples")?,
            followed,
            apps_total: u(r, "apps_total")?.max(rows.len() as u64),
            rows,
            untracked: u(r, "untracked")?,
            ram_min: opt_u(ram, "min")?,
            ram_max: opt_u(ram, "max")?,
            cpu_avg: opt_f(cpu, "avg")?,
            cpu_max: opt_f(cpu, "max")?,
        })
    }
}

/// A run file's own error, rebuilt: its code one of the contract's, its message replaced by ours,
/// its state a word VibeMeter declares; None (outer) when it has one that is not.
fn rebuilt_error(doc: &V) -> Option<Option<J>> {
    let Some(e) = doc.get("error") else { return Some(None) };
    let code = ["partial", "io", "internal", "refused", "busy", "not_found"].into_iter().find(|c| e.get("code").and_then(V::as_str) == Some(*c))?;
    let state = match e.get("state") {
        None => None,
        Some(s) => Some(word(s.as_str()?)?),
    };
    let message = match code {
        "partial" => "The watch ended with part of its work not done.",
        "internal" => "The watch failed.",
        _ => "The watch did not finish as asked.",
    };
    let mut j = obj! { "code" => code, "message" => message };
    if let Some(s) = state {
        j.set("state", s);
    }
    Some(Some(j))
}

fn not_run_file(p: &Path) -> Failure {
    Failure::refused("That is not a VibeMeter run file.", "not_run_file").with_path(p)
}

/// A run whose copy is gone (killed, or ended by a crash the panic hook could not mark), settled
/// (`cli_runs::settle`: only once no copy holds the run's lock): its file rewritten from its
/// own typed fields with state failed and error io `ended_unfinished`. None when it could not be.
fn settle_dead(cfg: &cli_runs::Config, host: &RunHost, id: &str) -> Option<cli_runs::Settle> {
    let rewrite = |rf: &cli_runs::RunFile| -> cli_runs::Settled {
        let mut r = Report::from_value(&rf.doc, cfg).filter(|r| r.run.as_ref().is_some_and(|m| m.id == id))?;
        r.state = Some(RunState::Failed);
        let f = Failure::new("io", "The watch's process ended before it finished.").with_state("ended_unfinished");
        Some((RunState::Failed, run_document(&r.json(), Some(&f)).into_bytes()))
    };
    cli_runs::settle(cfg, host, id, &rewrite).ok()
}

fn status(arg: &OsStr, svc: &Services) -> Result<J, Failure> {
    let cfg = svc.runs_config();
    let host = RunHost { svc };
    let mut st = cli_runs::status(&cfg, &host, arg)?;
    // A going run whose copy is gone, by its id: settled first (failed), and said so.
    let mut settled = false;
    if st.stale()
        && st.run.pid.is_some()
        && let cli_runs::Source::Id(id) = &st.source
        && matches!(settle_dead(&cfg, &host, id), Some(cli_runs::Settle::Rewritten(_)))
    {
        settled = true;
        st = cli_runs::status(&cfg, &host, arg)?;
    }
    let file = if st.source == cli_runs::Source::File { st.file.clone() } else { shown_place(&st.file, svc) };
    let mut report = Report::from_value(&st.run.doc, &cfg).ok_or_else(|| not_run_file(&file))?;
    if let Some(m) = report.run.as_mut() {
        m.file = file.clone();
    }
    let error = rebuilt_error(&st.run.doc).ok_or_else(|| not_run_file(&file))?;
    let mut result = report.json();
    // Ended, but its last save did not land: the machinery reads it as ended in the state its
    // final record names, and the summary says where the numbers come from.
    if st.run.ended.is_some() {
        result.set("summary", last_save_lost(&report.summary()));
    }
    if let Some(e) = error {
        result.set("error", e);
    }
    if st.stale() {
        result.set("stale", true);
    }
    if st.run.going {
        result.set("quiet_ms", st.run.quiet_ms());
    }
    if st.source == cli_runs::Source::File {
        result.set("source", "file");
    }
    if settled {
        result.set("settled", true);
    }
    Ok(result)
}

fn stop(id: &str, svc: &Services) -> Outcome<J> {
    let (cfg, host) = (svc.runs_config(), RunHost { svc });
    match cli_runs::stop(&cfg, &host, id) {
        // Its copy is gone without finishing: settled (failed), and that is the state it ended in.
        Err(f) if f.state == Some("gone") => match settle_dead(&cfg, &host, id) {
            Some(cli_runs::Settle::Rewritten(s) | cli_runs::Settle::Ended(s)) => Outcome::ok(J::result(stop_said(Some(s.word())), vec![("id", J::from(id)), ("state", J::from(s.word())), ("settled", J::from(true))])),
            _ => Outcome::fail(f),
        },
        Err(f) => Outcome::fail(f),
        Ok(cli_runs::Asked::Answer(state)) => {
            let state = svc.runs_config().state(&state).map(RunState::word);
            Outcome::ok(J::result(stop_said(state), vec![("id", J::from(id)), ("state", J::from(state))]))
        }
        Ok(cli_runs::Asked::Ended(s)) => Outcome::ok(J::result(stop_said(Some(s.word())), vec![("id", J::from(id)), ("state", J::from(s.word()))])),
        Ok(cli_runs::Asked::NoAnswer { state, quiet_ms }) => Outcome {
            result: Some(J::result("The run was asked to stop and has not finished yet.", vec![("id", J::from(id)), ("state", J::from(state.map(RunState::word))), ("quiet_ms", J::from(quiet_ms))])),
            error: Some(Failure::new("busy", "The run was asked to stop and has not finished within 10 seconds.").with_state("not_finished")),
        },
    }
}

/// A run's summary when its last save did not land (`cli_runs::RunFile::ended`): what it says,
/// then where its numbers come from.
fn last_save_lost(summary: &str) -> String {
    format!("{summary} Its last save did not land, so the numbers are from the save before it.")
}

/// `stop`'s summary: the state the run ended in, in words.
fn stop_said(state: Option<&str>) -> String {
    match state {
        Some(w) => format!("The run has ended: {w}."),
        None => "The run has ended.".to_string(),
    }
}

/// The runs, newest first. A runs folder refused (a link at it or at the data folder, a share, ...)
/// is that refusal, never "no runs"; one that is simply not there is no runs.
fn runs(limit: usize, svc: &Services) -> Result<J, Failure> {
    let cfg = svc.runs_config();
    let mut going = 0;
    let host = RunHost { svc };
    let listing = cli_runs::list_checked(&cfg, &host, limit, |id, file, run, held| {
        // A going run whose copy is gone is settled as it is listed (`settle_dead`: failed).
        let rewritten = run.stale(held) && run.pid.is_some() && matches!(settle_dead(&cfg, &host, id), Some(cli_runs::Settle::Rewritten(_)));
        let run = if rewritten { cli_runs::read_run(&cfg, &host, file).ok()? } else { run };
        let stale = run.stale(cli_runs::held(&cfg, id));
        let r = Report::from_value(&run.doc, &cfg).filter(|r| r.run.as_ref().is_some_and(|m| m.id == id))?;
        going += usize::from(run.going && !stale);
        let summary = if run.ended.is_some() { last_save_lost(&r.summary()) } else { r.summary() };
        Some(obj! { "id" => id, "file" => core::lossy_os(shown_place(file, svc).as_os_str()).0, "state" => r.state.map(RunState::word), "stale" => stale, "from" => r.from.as_str(), "to" => r.to.as_str(), "apps" => r.rows.len(), "summary" => summary })
    })?;
    Ok(runs_result(listing, going))
}

/// `runs`' result from the listing. A listing that was `cut` (the runs folder held more entries
/// than one listing reads) saw only some of the runs: its total is at least that many, and the
/// runs it did not read may be newer, so the summary claims neither "no runs" nor "the newest".
fn runs_result(listing: cli_runs::Listing<J>, going: usize) -> J {
    let (rows, total, skipped, more, cut) = (listing.rows, listing.total, listing.skipped, listing.more, listing.cut);
    let s = if total == 1 { "" } else { "s" };
    let summary = match (total, rows.len(), cut) {
        (0, _, false) => "There are no runs.".to_string(),
        (0, _, true) => "The runs folder holds more entries than one listing reads, and none of those read is a run.".to_string(),
        (t, n, false) => format!("{t} run{s}; the newest {n} listed, {going} of them going on."),
        (t, n, true) => format!("At least {t} run{s}; the runs folder holds more entries than one listing reads, so the {n} listed may not be the newest, {going} of them going on."),
    };
    J::result(summary, vec![("runs", J::Arr(rows)), ("runs_total", J::from(total)), ("cut", J::from(cut)), ("more", J::from(more)), ("skipped", J::from(skipped))])
}
