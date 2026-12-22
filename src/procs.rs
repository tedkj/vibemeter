//! What every process is: the plain facts VibeMeter works from (`Proc`, `Machine`, `Raw`) and the
//! Windows side that reads them (`System`).
//!
//! One `NtQuerySystemInformation(SystemProcessInformation)` call reads every process at once:
//! PID, parent, start time, session, threads, handles, private bytes (its `PagefileUsage`, the
//! same number `GetProcessMemoryInfo` calls `PrivateUsage`), working set and CPU time. That also
//! works for processes no handle can be opened to. What only a handle tells (the image path,
//! the command line, whether it is critical, its loaded modules) is read once per process,
//! keyed by its identity (PID and start time), so a reused PID never inherits another's facts.
//! The unsafe code stays in the small functions at the bottom.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// A process's identity: its PID and its start time. A PID is reused; the pair never is.
pub type Ident = (u32, u64);

/// Engine files found in a process (from its loaded modules), as bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods(pub u16);

impl Mods {
    pub const CEF: u16 = 1;
    pub const DOTNET: u16 = 2;
    pub const JAVA: u16 = 4;
    pub const QT_WEBENGINE: u16 = 8;
    pub const WEBVIEW2: u16 = 16;

    pub fn has(self, bit: u16) -> bool {
        self.0 & bit != 0
    }

    /// The bit a module's file name stands for (lower case, no path), if any.
    pub fn of_module(name: &str) -> u16 {
        match name {
            "libcef.dll" => Mods::CEF,
            "clr.dll" | "coreclr.dll" | "mscorwks.dll" => Mods::DOTNET,
            "jvm.dll" => Mods::JAVA,
            "qt5webenginecore.dll" | "qt6webenginecore.dll" => Mods::QT_WEBENGINE,
            "embeddedbrowserwebview.dll" => Mods::WEBVIEW2,
            _ => 0,
        }
    }
}

/// Engine files next to an exe (for processes whose modules cannot be read).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dir {
    /// `resources\app.asar` (or `resources\app\package.json`): an Electron app's own code.
    pub electron: bool,
    /// `libcef.dll`: the Chromium Embedded Framework.
    pub cef: bool,
}

/// What an exe's version information says (cleaned: no control characters, bounded length).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Version {
    pub product: String,
    pub description: String,
    pub company: String,
    pub version: String,
}

/// What a process's command line says about its role (the line itself is not kept).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cmd {
    /// Chromium's `--type=` (renderer, gpu-process, utility, crashpad-handler...).
    pub typ: Option<Arc<str>>,
    /// The utility's `--utility-sub-type=`, shortened ("network" for network.mojom.NetworkService).
    pub sub: Option<Arc<str>>,
    /// `--extension-process`.
    pub extension: bool,
    /// `--embedded-browser-webview` (a WebView2 browser process).
    pub webview: bool,
    /// Firefox's `-contentproc` (a content process).
    pub content: bool,
    /// `--app-path=` (Electron hands it to its renderers).
    pub app_path: bool,
}

/// One process, as one sample saw it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    /// Creation time (FILETIME, 100 ns since 1601).
    pub start: u64,
    /// The image name ("chrome.exe"), as the system lists it.
    pub name: Arc<str>,
    /// The full image path, as text; None when it cannot be read.
    pub path: Option<Arc<str>>,
    /// The same path exactly as Windows gave it (a name with a lone surrogate stays that name):
    /// what Explorer is handed.
    pub exe: Option<Arc<std::ffi::OsStr>>,
    pub session: u32,
    pub threads: u32,
    pub handles: u32,
    /// Private bytes: the memory committed to this process alone.
    pub private: u64,
    pub working_set: u64,
    /// Kernel plus user time (100 ns).
    pub cpu_time: u64,
    /// A handle could be opened for its details; false: "protected" (only the counts are known).
    pub readable: bool,
    pub cmd: Cmd,
    /// It has a visible, unowned top-level window, on this virtual desktop or another.
    pub window: bool,
    /// Windows marks it critical (ending it stops the system).
    pub critical: bool,
    /// The services it hosts (display names), from the service manager.
    pub services: Vec<Arc<str>>,
    pub mods: Mods,
    pub version: Option<Arc<Version>>,
    pub dir: Dir,
    /// Its exe's version info and folder could not be read in `FILES_TRIES` tries (an ACL that
    /// denies the user, a folder whose traverse is denied): unknown, an answer, not "still to
    /// be read".
    pub files_unknown: bool,
}

impl Proc {
    pub fn ident(&self) -> Ident {
        (self.pid, self.start)
    }
}

/// The machine as a whole.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Machine {
    pub cpus: u32,
    pub ram_total: u64,
    pub ram_available: u64,
    /// Committed memory (bytes) and the commit limit (RAM plus page files).
    pub commit: u64,
    pub commit_limit: u64,
    /// System-wide times (100 ns, summed over every CPU): idle, and kernel (which includes
    /// idle) plus user.
    pub idle_time: u64,
    pub total_time: u64,
}

/// One sample: every process, the machine, and when (ms on a monotonic clock).
#[derive(Clone, Debug, Default)]
pub struct Raw {
    pub at_ms: u64,
    pub procs: Vec<Proc>,
    pub machine: Machine,
    /// VibeMeter's own PID.
    pub own_pid: u32,
    /// The Windows folder, lower case, with a trailing backslash ("c:\windows\").
    pub windows_dir: String,
    /// Processes whose engine files (modules, the exe and its folder) are still to be read,
    /// past the window's per-sample caps: engine tags and counts are partial while it is above
    /// 0. The module clause waits for processes 3 s old; an exe's files are
    /// counted from its first sample. One whose files could not be read in `FILES_TRIES` tries is
    /// answered (`Proc::files_unknown`), not counted.
    pub reading: usize,
}

/// Where samples come from: the system, or a scripted one in tests.
pub trait Source: Send {
    fn sample(&mut self) -> Raw;
}

/// What ending a set of processes did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ended {
    pub ended: usize,
    /// Already gone (or its PID now belongs to another process): nothing was done to it.
    pub gone: usize,
    /// Could not be ended: access denied, or Windows' own critical processes.
    pub refused: usize,
}

/// Characters that change how the text around them reads without showing themselves: controls,
/// bidirectional embeddings, overrides, isolates and marks, zero-width spaces and line
/// separators, the soft hyphen and the Unicode tag characters (U+E0000..U+E007F). The joiners
/// U+200C (ZWNJ) and U+200D (ZWJ) are not among them: emoji sequences and Persian, Arabic and
/// Indic names need them (family rule, 2026-10-20). The template's `text.rs`
/// function as is.
pub fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}' | '\u{E0000}'..='\u{E007F}')
}

/// Text from outside (process and exe names, version info, service names) as it may be shown:
/// invisible characters gone, runs of whitespace (a newline or tab included) one space,
/// trimmed, at most `max` characters (an ellipsis marks a cut). The template's
/// `clean_max`.
pub fn clean(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max * 4));
    let mut space = false;
    let mut n = 0usize;
    let mut cut = false;
    for c in s.chars() {
        if c.is_whitespace() || c == '\u{2028}' || c == '\u{2029}' {
            space = !out.is_empty();
            continue;
        }
        if invisible(c) {
            continue;
        }
        if space {
            if n + 1 >= max {
                cut = true;
                break;
            }
            out.push(' ');
            n += 1;
            space = false;
        }
        if n >= max {
            cut = true;
            break;
        }
        out.push(c);
        n += 1;
    }
    if cut {
        // Room for the ellipsis: drop the last character (never a byte: chars only).
        out.pop();
        out.push('…');
    }
    out
}

/// A path as shown (window, report): cleaned as other outside text, at most 2048 characters
///. The path itself, which Explorer is handed, stays as Windows gave it.
pub fn shown_path(p: &str) -> String {
    clean(p, 2048)
}

/// The `want` bytes VerQueryValueW points at, cut to the part inside the version block `data`
/// (as VibePath's `within`): the pointer and length come from the file's own
/// resource, so a damaged one can name more than the block holds, or a place outside it.
/// Nothing outside it: empty.
pub fn within(data: &[u8], at: usize, want: usize) -> &[u8] {
    let base = data.as_ptr() as usize;
    match at.checked_sub(base) {
        Some(off) if off < data.len() => &data[off..off + want.min(data.len() - off)],
        _ => &[],
    }
}

// ---------- the Windows side ----------

/// Modules are looked at in processes at least this old (most have loaded what they will by
/// then), and at most this many per sample (the first sample does not wait for all of them).
const MODULE_AGE_MS: u64 = 3000;
const MODULE_SCANS_PER_SAMPLE: usize = 12;
/// The service list is read again at most this often (or when a new service process appears).
const SERVICES_EVERY_MS: u64 = 30_000;
/// Version info and folders not read before are read for this long per sample at most: a cold
/// start (or an antivirus scan of a large exe) can take seconds over all of them, and the first
/// refresh shows exe names rather than waiting.
const FILES_MS_PER_SAMPLE: u64 = 40;

#[derive(Clone, Default)]
struct Facts {
    path: Option<Arc<str>>,
    exe: Option<Arc<std::ffi::OsStr>>,
    readable: bool,
    cmd: Cmd,
    critical: bool,
    mods: Mods,
    mods_read: bool,
    /// Its module list could not be read (elevated, mid-exit): not tried again, and not cached
    /// for its exe; it still takes the exe's answer once a sibling is read.
    mods_denied: bool,
    version: Option<Arc<Version>>,
    dir: Dir,
    /// Samples its details could not be read in (a process can be caught mid-start or mid-exit).
    tries: u8,
    /// Its exe's version info and folder have been looked at (or given up on: `files_unknown`).
    files_read: bool,
    /// Samples its exe's files could not be read in.
    files_tries: u8,
    /// Given up after `FILES_TRIES`: unknown.
    files_unknown: bool,
    /// Its name as shared text (made once, not every sample).
    name: Arc<str>,
}

/// A process whose details could not be read is tried again in this many samples before it
/// counts as protected.
const DETAIL_TRIES: u8 = 3;
/// An exe whose version info or folder could not be read is tried in this many samples, then
/// counts as answered "unknown" (else BROWSER ENGINES says "so far" for its whole
/// life). Each new process of that exe tries again: nothing is cached from a failure.
const FILES_TRIES: u8 = 3;

/// A file's last write time and size.
type Stamp = (u64, u64);

/// The real system. Keeps what does not change during a process's life, per identity.
pub struct System {
    clock: std::time::Instant,
    windows_dir: String,
    own_pid: u32,
    facts: HashMap<Ident, Facts>,
    /// Per exe path (lower case), with the file's stamp when it was read (`win::stamp`).
    versions: HashMap<String, (Option<Stamp>, Option<Arc<Version>>)>,
    dirs: HashMap<String, Dir>,
    /// Engine modules per exe path (lower case): one look per program, not per process (a
    /// build starts the same compiler hundreds of times).
    exe_mods: HashMap<String, Mods>,
    /// The services each process hosts, by identity: a service host that stopped never lends
    /// its services to a new process that got its PID.
    services: HashMap<Ident, Vec<Arc<str>>>,
    services_at: Option<u64>,
    service_pids: HashSet<Ident>,
    size_hint: usize,
    /// `--report`: one shot, so every module list and exe file is read at once (no per-sample
    /// caps), or its ENGINE column and names would be mostly missing.
    all_at_once: bool,
    /// The command line's sampler (`for_companion`): an exe's version info is read through the
    /// guard (`win::version_info_guarded`), never by the process's path text. The window's is not.
    guarded: bool,
}

impl Default for System {
    fn default() -> Self {
        Self::new()
    }
}

impl System {
    pub fn new() -> System {
        System {
            clock: std::time::Instant::now(),
            windows_dir: win::windows_dir(),
            own_pid: std::process::id(),
            facts: HashMap::new(),
            versions: HashMap::new(),
            dirs: HashMap::new(),
            exe_mods: HashMap::new(),
            services: HashMap::new(),
            services_at: None,
            service_pids: HashSet::new(),
            size_hint: 256 * 1024,
            all_at_once: false,
            guarded: false,
        }
    }

    /// For `--report`: reads every module list and exe file in each sample (it takes longer;
    /// a report is one shot). Modules still only in processes at least 3 s old.
    pub fn for_report() -> System {
        System { all_at_once: true, ..System::new() }
    }

    /// For the command line: `for_report`, with each exe's version info read through the guard
    /// (`win::version_info_guarded`, nothing followed).
    pub fn for_companion() -> System {
        System { guarded: true, ..System::for_report() }
    }

    fn now_ms(&self) -> u64 {
        self.clock.elapsed().as_millis() as u64
    }

    /// The exe's version info, cached per exe (`path` its text, `exe` the exact path it is
    /// read by). A read that failed (the file in use, access denied) is unknown,
    /// never "none": not cached, tried again. An exe replaced by an update has another stamp and
    /// is read again for the next process of it; one that cannot be looked at now, a share's, or
    /// the command line's (which never goes by the path's text) keeps what was read.
    fn version_of(&mut self, path: &str, exe: &std::ffi::OsStr) -> Result<Option<Arc<Version>>, ()> {
        let key = path.to_lowercase();
        let stamp = if !self.guarded && win::is_local(path) { win::stamp(std::path::Path::new(exe)) } else { None };
        if let Some((read_at, v)) = self.versions.get(&key)
            && (stamp.is_none() || stamp == *read_at)
        {
            return Ok(v.clone());
        }
        let v = if self.guarded {
            win::version_info_guarded(std::path::Path::new(exe))?.map(Arc::new)
        } else if win::is_local(path) {
            win::version_info(std::path::Path::new(exe))?.map(Arc::new)
        } else {
            None
        };
        self.versions.insert(key, (stamp, v.clone()));
        Ok(v)
    }

    /// Both the exe's version info and its folder are known already.
    fn known_files(&self, path: &str) -> bool {
        let dir = std::path::Path::new(path).parent().map(|d| d.to_string_lossy().to_lowercase());
        self.versions.contains_key(&path.to_lowercase()) && dir.is_none_or(|d| self.dirs.contains_key(&d))
    }

    /// The engine files beside the exe, cached per folder. A look that failed is unknown, not
    /// "no such file": not cached, tried again.
    fn dir_of(&mut self, path: &str, exe: &std::ffi::OsStr) -> Result<Dir, ()> {
        let Some(key) = std::path::Path::new(path).parent().map(|d| d.to_string_lossy().to_lowercase()) else { return Ok(Dir::default()) };
        if let Some(d) = self.dirs.get(&key) {
            return Ok(*d);
        }
        // Looked at by the exact path, never by its text.
        let Some(dir) = std::path::Path::new(exe).parent() else { return Ok(Dir::default()) };
        let d = if win::is_local(path) {
            let exists = |rel: &str| win::exists(&dir.join(rel)).ok_or(());
            Dir { electron: exists("resources\\app.asar")? || exists("resources\\app\\package.json")?, cef: exists("libcef.dll")? }
        } else {
            Dir::default()
        };
        self.dirs.insert(key, d);
        Ok(d)
    }
}

impl Source for System {
    fn sample(&mut self) -> Raw {
        let entries = win::processes(&mut self.size_hint);
        let at_ms = self.now_ms();
        let machine = win::machine();
        let windows = win::window_pids();
        let now_ft = win::now_filetime();

        // The service list, when a service process appeared or it is old.
        let session0: HashSet<Ident> = entries.iter().filter(|e| e.session == 0).map(|e| (e.pid, e.start)).collect();
        let stale = self.services_at.is_none_or(|t| at_ms.saturating_sub(t) >= SERVICES_EVERY_MS);
        if stale || !session0.is_subset(&self.service_pids) {
            // A service process started between the two calls is left out: it is a new
            // session-0 identity, so the next sample reads the list again.
            let starts: HashMap<u32, u64> = entries.iter().map(|e| (e.pid, e.start)).collect();
            self.services = win::services().into_iter().filter_map(|(pid, v)| starts.get(&pid).map(|&s| ((pid, s), v))).collect();
            self.services_at = Some(at_ms);
            self.service_pids = session0;
        }

        let alive: HashSet<Ident> = entries.iter().map(|e| (e.pid, e.start)).collect();
        self.facts.retain(|k, _| alive.contains(k));
        let mut scans = 0;
        let max_scans = if self.all_at_once { usize::MAX } else { MODULE_SCANS_PER_SAMPLE };
        let files_until = std::time::Instant::now() + std::time::Duration::from_millis(FILES_MS_PER_SAMPLE);
        let mut procs = Vec::with_capacity(entries.len());
        let mut reading = 0;
        for e in entries {
            let id = (e.pid, e.start);
            let known = self.facts.get(&id).map(|f| f.readable || f.tries >= DETAIL_TRIES);
            if known != Some(true) {
                let mut f = self.facts.remove(&id).unwrap_or_else(|| Facts { name: e.name.as_str().into(), ..Facts::default() });
                f.tries += 1;
                if let Some(d) = win::details(e.pid, e.start, e.session != 0) {
                    f.readable = true;
                    f.critical = d.critical;
                    f.cmd = d.cmd;
                    f.path = d.path.map(Arc::from);
                    f.exe = d.exe.map(Arc::from);
                }
                self.facts.insert(id, f);
            }
            // The exe's files: once per exe (cached), new ones within this sample's budget.
            if let Some((p, exe)) = self.facts.get(&id).filter(|f| !f.files_read).and_then(|f| Some((f.path.clone()?, f.exe.clone()?)))
                && (self.all_at_once || self.known_files(&p) || std::time::Instant::now() < files_until)
            {
                // One that could not be read is read again in a later sample, a few times.
                let got = (self.version_of(&p, &exe), self.dir_of(&p, &exe));
                let f = self.facts.get_mut(&id).unwrap();
                if let (Ok(version), Ok(dir)) = got {
                    (f.version, f.dir, f.files_read) = (version, dir, true);
                } else {
                    f.files_tries += 1;
                    if f.files_tries >= FILES_TRIES {
                        (f.version, f.dir, f.files_read, f.files_unknown) = (None, Dir::default(), true, true);
                    }
                }
            }
            // Modules: once, in user-session processes old enough to have loaded them.
            let age_ms = now_ft.saturating_sub(e.start) / 10_000;
            let f = self.facts.get_mut(&id).unwrap();
            if !f.mods_read && f.readable && e.session != 0 {
                let key = f.path.as_deref().map(str::to_lowercase);
                if let Some(m) = key.as_ref().and_then(|k| self.exe_mods.get(k)) {
                    (f.mods, f.mods_read) = (*m, true);
                } else if !f.mods_denied && age_ms >= MODULE_AGE_MS && scans < max_scans {
                    scans += 1;
                    match win::modules(e.pid, e.start) {
                        Some(m) => {
                            (f.mods, f.mods_read) = (m, true);
                            if let Some(k) = key {
                                self.exe_mods.insert(k, m);
                            }
                        }
                        // A refused read says nothing about the exe: its siblings are
                        // still read, and their answer is this one's too.
                        None => f.mods_denied = true,
                    }
                }
            }
            let f = self.facts.get(&id).unwrap();
            if (f.path.is_some() && !f.files_read) || (!f.mods_read && !f.mods_denied && f.readable && e.session != 0 && age_ms >= MODULE_AGE_MS) {
                reading += 1;
            }
            procs.push(Proc {
                pid: e.pid,
                ppid: e.ppid,
                start: e.start,
                name: f.name.clone(),
                path: f.path.clone(),
                exe: f.exe.clone(),
                session: e.session,
                threads: e.threads,
                handles: e.handles,
                private: e.private,
                working_set: e.working_set,
                cpu_time: e.cpu_time,
                readable: f.readable,
                cmd: f.cmd.clone(),
                window: windows.contains(&e.pid),
                critical: f.critical,
                services: self.services.get(&id).cloned().unwrap_or_default(),
                mods: f.mods,
                version: f.version.clone(),
                dir: f.dir,
                files_unknown: f.files_unknown,
            });
        }
        Raw { at_ms, procs, machine, own_pid: self.own_pid, windows_dir: self.windows_dir.clone(), reading }
    }
}

/// End these processes (each only if it is still the process that identity names, never a
/// critical one, never VibeMeter itself). Returns at once: Windows ends them asynchronously.
pub fn end(who: &[Ident]) -> Ended {
    let own = std::process::id();
    let mut out = Ended::default();
    for &(pid, start) in who {
        if pid == own || pid <= 4 {
            out.refused += 1;
            continue;
        }
        match win::terminate(pid, start) {
            win::Term::Ended => out.ended += 1,
            win::Term::Gone => out.gone += 1,
            win::Term::Refused => out.refused += 1,
        }
    }
    out
}

/// The command line's role facts (`--type=renderer`, a WebView2 browser, a Firefox content
/// process). Only these switches are looked at; the rest of the line is dropped.
pub fn parse_cmd(line: &str) -> Cmd {
    let mut c = Cmd::default();
    for tok in line.split_whitespace() {
        let tok = tok.trim_matches('"');
        if let Some(v) = tok.strip_prefix("--type=") {
            c.typ = Some(clean(v, 40).into());
        } else if let Some(v) = tok.strip_prefix("--utility-sub-type=") {
            // "network.mojom.NetworkService" -> "network"; "storage.mojom.StorageService" -> "storage".
            let short = v.split('.').next().unwrap_or(v);
            c.sub = Some(clean(short, 40).into());
        } else if tok == "--extension-process" {
            c.extension = true;
        } else if tok.starts_with("--embedded-browser-webview") {
            c.webview = true;
        } else if tok == "-contentproc" {
            c.content = true;
        } else if tok.starts_with("--app-path=") {
            c.app_path = true;
        }
    }
    c
}

/// Raw per-process numbers from the one system call.
struct Entry {
    pid: u32,
    ppid: u32,
    start: u64,
    name: String,
    session: u32,
    threads: u32,
    handles: u32,
    private: u64,
    working_set: u64,
    cpu_time: u64,
}

struct Details {
    path: Option<String>,
    exe: Option<std::ffi::OsString>,
    cmd: Cmd,
    critical: bool,
}

mod win {
    use super::{Cmd, Details, Entry, Machine, Mods, Version, clean, parse_cmd, within};
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, IsProcessCritical, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        PROCESS_VM_READ, QueryFullProcessImageNameW, TerminateProcess,
    };

    fn ft(f: FILETIME) -> u64 {
        ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn wide_path(p: &std::path::Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    /// A process handle that closes itself.
    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    fn open(pid: u32, access: u32) -> Option<Handle> {
        let h = unsafe { OpenProcess(access, 0, pid) };
        // Not `then_some(Handle(h))`: that builds the Handle first and drops it, running
        // CloseHandle(NULL) on every failed open, which overwrites the last error a caller reads
        // next and breaks into an attached debugger (VibePort's fix).
        if h.is_null() { None } else { Some(Handle(h)) }
    }

    fn created(h: &Handle) -> Option<u64> {
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        (unsafe { GetProcessTimes(h.0, &mut c, &mut e, &mut k, &mut u) } != 0).then(|| ft(c))
    }

    /// It has exited (another program still holds it open, so it can still be opened).
    fn exited(h: &Handle) -> bool {
        use windows_sys::Win32::System::Threading::GetExitCodeProcess;
        const STILL_ACTIVE: u32 = 259;
        let mut code = 0u32;
        unsafe { GetExitCodeProcess(h.0, &mut code) != 0 && code != STILL_ACTIVE }
    }

    pub fn now_filetime() -> u64 {
        use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
        let mut f = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        unsafe { GetSystemTimeAsFileTime(&mut f) };
        ft(f)
    }

    pub fn windows_dir() -> String {
        use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;
        let mut buf = [0u16; 260];
        let n = unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
        let mut s = if n > 0 && n < buf.len() { String::from_utf16_lossy(&buf[..n]) } else { "C:\\Windows".into() };
        if !s.ends_with('\\') {
            s.push('\\');
        }
        s.to_lowercase()
    }

    /// Every process in one call (SystemProcessInformation). The record layout is winternl.h's
    /// SYSTEM_PROCESS_INFORMATION with its reserved fields named (stable since Vista), read by
    /// offset from a buffer that lives only for this call.
    pub fn processes(size_hint: &mut usize) -> Vec<Entry> {
        use windows_sys::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
        const MISMATCH: i32 = 0xC000_0004u32 as i32;
        let mut size = *size_hint;
        let buf: Vec<u64> = loop {
            let mut buf: Vec<u64> = vec![0; size.div_ceil(8)];
            let mut ret = 0u32;
            let st = unsafe { NtQuerySystemInformation(SystemProcessInformation, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut ret) };
            if st == MISMATCH {
                size = (ret as usize).max(size) + 64 * 1024;
                continue;
            }
            if st < 0 {
                return Vec::new();
            }
            break buf;
        };
        *size_hint = size;
        let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast(), buf.len() * 8) };
        let base = bytes.as_ptr() as usize;
        let rd32 = |o: usize| -> u32 { bytes.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0) };
        let rd64 = |o: usize| -> u64 { bytes.get(o..o + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).unwrap_or(0) };
        let mut out = Vec::with_capacity(512);
        let mut off = 0usize;
        loop {
            if off + 256 > bytes.len() {
                break;
            }
            let next = rd32(off) as usize;
            let pid = rd64(off + 80) as u32;
            // PID 0 is the idle time, not a process; one with no threads has exited (another
            // program still holds it open) and owns nothing any more.
            if pid != 0 && rd32(off + 4) > 0 {
                // ImageName: a UNICODE_STRING whose buffer points into this same buffer.
                let len = (rd32(off + 56) & 0xffff) as usize;
                let ptr = rd64(off + 64) as usize;
                let name = if len > 0 && ptr >= base && ptr + len <= base + bytes.len() {
                    let s = &bytes[ptr - base..ptr - base + len];
                    let units: Vec<u16> = s.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                    String::from_utf16_lossy(&units)
                } else if pid == 4 {
                    "System".into()
                } else {
                    String::new()
                };
                out.push(Entry {
                    pid,
                    ppid: rd64(off + 88) as u32,
                    start: rd64(off + 32),
                    name: clean(&name, 260),
                    session: rd32(off + 100),
                    threads: rd32(off + 4),
                    handles: rd32(off + 96),
                    private: rd64(off + 184),
                    working_set: rd64(off + 144),
                    cpu_time: rd64(off + 40).wrapping_add(rd64(off + 48)),
                });
            }
            if next == 0 {
                break;
            }
            off += next;
        }
        out
    }

    pub fn machine() -> Machine {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        use windows_sys::Win32::System::Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetSystemTimes};
        let mut m = Machine::default();
        unsafe {
            // Not GetPerformanceInfo: it counts every handle and thread of the system for its
            // other fields, 100-500 ms of kernel time on a busy machine. The "page file" numbers
            // here are the commit limit and what is left of it.
            let mut ms: MEMORYSTATUSEX = std::mem::zeroed();
            ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
            if GlobalMemoryStatusEx(&mut ms) != 0 {
                m.ram_total = ms.ullTotalPhys;
                m.ram_available = ms.ullAvailPhys;
                m.commit_limit = ms.ullTotalPageFile;
                m.commit = ms.ullTotalPageFile.saturating_sub(ms.ullAvailPageFile);
            }
            let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let (mut i, mut k, mut u) = (z, z, z);
            if GetSystemTimes(&mut i, &mut k, &mut u) != 0 {
                m.idle_time = ft(i);
                m.total_time = ft(k) + ft(u);
            }
            m.cpus = GetActiveProcessorCount(ALL_PROCESSOR_GROUPS).max(1);
        }
        m
    }

    /// A window DWM hides (`cloaked`, DWMWA_CLOAKED's value) that is no window of an app's: one its
    /// own program hides, or a store app's frame or window kept ready while the app is not open. The
    /// shell also cloaks every window on another virtual desktop: those are the app's as any other.
    fn hidden(cloaked: u32, class: &str) -> bool {
        use windows_sys::Win32::Graphics::Dwm::DWM_CLOAKED_SHELL;
        cloaked != 0 && (cloaked != DWM_CLOAKED_SHELL || matches!(class, "ApplicationFrameWindow" | "Windows.UI.Core.CoreWindow"))
    }

    /// PIDs that own a visible, unowned top-level window that is not `hidden` (what the taskbar
    /// shows, on every virtual desktop).
    pub fn window_pids() -> HashSet<u32> {
        use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
        use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GW_OWNER, GetClassNameW, GetWindow, GetWindowThreadProcessId, IsWindowVisible};
        unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> windows_sys::core::BOOL {
            unsafe {
                if IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, GW_OWNER).is_null() {
                    return 1;
                }
                let mut cloaked = 0u32;
                let r = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, (&mut cloaked as *mut u32).cast(), 4);
                if r == 0 && cloaked != 0 {
                    let mut class = [0u16; 64];
                    let n = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
                    if hidden(cloaked, &String::from_utf16_lossy(&class[..n])) {
                        return 1;
                    }
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, &mut pid);
                let set = &mut *(lp as *mut HashSet<u32>);
                set.insert(pid);
                1
            }
        }
        let mut set: HashSet<u32> = HashSet::new();
        unsafe { EnumWindows(Some(each), (&mut set as *mut HashSet<u32>) as LPARAM) };
        set
    }

    /// Running Win32 services by process: their display names.
    pub fn services() -> HashMap<u32, Vec<Arc<str>>> {
        use windows_sys::Win32::System::Services::{
            CloseServiceHandle, ENUM_SERVICE_STATUS_PROCESSW, EnumServicesStatusExW, OpenSCManagerW, SC_ENUM_PROCESS_INFO, SC_MANAGER_ENUMERATE_SERVICE,
            SERVICE_ACTIVE, SERVICE_WIN32,
        };
        let mut out: HashMap<u32, Vec<Arc<str>>> = HashMap::new();
        unsafe {
            let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_ENUMERATE_SERVICE);
            if scm.is_null() {
                return out;
            }
            let mut buf: Vec<u64> = vec![0; 64 * 1024 / 8];
            let mut resume = 0u32;
            loop {
                let (mut needed, mut count) = (0u32, 0u32);
                let ok = EnumServicesStatusExW(
                    scm,
                    SC_ENUM_PROCESS_INFO,
                    SERVICE_WIN32,
                    SERVICE_ACTIVE,
                    buf.as_mut_ptr().cast(),
                    (buf.len() * 8) as u32,
                    &mut needed,
                    &mut count,
                    &mut resume,
                    std::ptr::null(),
                );
                const MORE_DATA: u32 = 234;
                let more = ok == 0 && windows_sys::Win32::Foundation::GetLastError() == MORE_DATA;
                if ok == 0 && !more {
                    break;
                }
                let items = std::slice::from_raw_parts(buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, count as usize);
                for it in items {
                    let pid = it.ServiceStatusProcess.dwProcessId;
                    if pid == 0 || it.lpDisplayName.is_null() {
                        continue;
                    }
                    let len = (0..1024).take_while(|&i| *it.lpDisplayName.add(i) != 0).count();
                    let name = clean(&String::from_utf16_lossy(std::slice::from_raw_parts(it.lpDisplayName, len)), 80);
                    out.entry(pid).or_default().push(name.into());
                }
                if !more {
                    break;
                }
                if needed as usize > buf.len() * 8 {
                    buf = vec![0; (needed as usize).div_ceil(8)];
                }
            }
            CloseServiceHandle(scm);
        }
        for v in out.values_mut() {
            v.sort();
        }
        out
    }

    /// Path, command line facts and criticality, from one limited handle. None: it cannot be
    /// opened (protected, or gone already, or its PID is another process's by now).
    pub fn details(pid: u32, start: u64, read_cmd: bool) -> Option<Details> {
        let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
        if created(&h) != Some(start) {
            return None;
        }
        let units = unsafe {
            let mut buf = vec![0u16; 1024];
            let mut n = buf.len() as u32;
            (QueryFullProcessImageNameW(h.0, 0, buf.as_mut_ptr(), &mut n) != 0 && n > 0).then(|| buf[..n as usize].to_vec())
        };
        let path = units.as_deref().map(String::from_utf16_lossy);
        let exe = units.as_deref().map(<std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide);
        let mut critical = 0;
        unsafe { IsProcessCritical(h.0, &mut critical) };
        let cmd = if read_cmd { command_line(&h).map(|l| parse_cmd(&l)).unwrap_or_default() } else { Cmd::default() };
        Some(Details { path, exe, cmd, critical: critical != 0 })
    }

    fn command_line(h: &Handle) -> Option<String> {
        use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
        let mut size = 4096usize;
        for _ in 0..3 {
            let mut buf: Vec<u64> = vec![0; size.div_ceil(8)];
            let mut ret = 0u32;
            let st = unsafe { NtQueryInformationProcess(h.0, ProcessCommandLineInformation, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut ret) };
            if st >= 0 {
                // A UNICODE_STRING (Length, MaximumLength, pad, Buffer) followed by its text.
                let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast(), buf.len() * 8) };
                let len = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
                let ptr = u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
                let base = bytes.as_ptr() as usize;
                if len == 0 || ptr < base || ptr + len > base + bytes.len() {
                    return None;
                }
                let s = &bytes[ptr - base..ptr - base + len];
                let units: Vec<u16> = s.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                return Some(String::from_utf16_lossy(&units));
            }
            if ret as usize <= size {
                return None;
            }
            size = ret as usize + 64;
        }
        None
    }

    /// The engine modules loaded into a process (needs read access to its memory). None when
    /// they cannot be read: access refused, the PID is another process's by now, or its module
    /// list is not there (mid-start or mid-exit).
    pub fn modules(pid: u32, start: u64) -> Option<Mods> {
        use windows_sys::Win32::Foundation::HMODULE;
        use windows_sys::Win32::System::ProcessStatus::{EnumProcessModulesEx, GetMappedFileNameW, LIST_MODULES_ALL};
        let h = open(pid, PROCESS_QUERY_INFORMATION | PROCESS_VM_READ)?;
        if created(&h) != Some(start) {
            return None;
        }
        let mut mods: Vec<HMODULE> = vec![std::ptr::null_mut(); 512];
        let mut needed = 0u32;
        for _ in 0..3 {
            let cb = (mods.len() * std::mem::size_of::<HMODULE>()) as u32;
            if unsafe { EnumProcessModulesEx(h.0, mods.as_mut_ptr(), cb, &mut needed, LIST_MODULES_ALL) } == 0 {
                return None;
            }
            if needed <= cb {
                break;
            }
            mods = vec![std::ptr::null_mut(); needed as usize / std::mem::size_of::<HMODULE>() + 16];
        }
        let n = (needed as usize / std::mem::size_of::<HMODULE>()).min(mods.len());
        let mut bits = 0u16;
        let mut buf = [0u16; 512];
        for m in &mods[..n] {
            let len = unsafe { GetMappedFileNameW(h.0, *m as *const _, buf.as_mut_ptr(), buf.len() as u32) } as usize;
            if len == 0 {
                continue;
            }
            let full = String::from_utf16_lossy(&buf[..len]);
            let file = full.rsplit('\\').next().unwrap_or("").to_lowercase();
            bits |= Mods::of_module(&file);
        }
        Some(Mods(bits))
    }

    /// A local drive (not a network share or a mapped network drive): reading it never waits
    /// on the network.
    pub fn is_local(path: &str) -> bool {
        use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
        const DRIVE_REMOTE: u32 = 4;
        let b = path.as_bytes();
        // `get`, not `[..3]`: a third byte inside a character ("C:é") would panic, and with
        // panic = "abort" end the app.
        let Some(root) = path.get(..3).filter(|_| !path.starts_with("\\\\") && b[1] == b':') else {
            return false;
        };
        let root = wide(root);
        unsafe { GetDriveTypeW(root.as_ptr()) != DRIVE_REMOTE }
    }

    /// A file's stamp: an exe replaced under the same name has another.
    pub fn stamp(p: &std::path::Path) -> Option<super::Stamp> {
        use std::os::windows::fs::MetadataExt;
        std::fs::metadata(p).ok().map(|m| (m.last_write_time(), m.file_size()))
    }

    /// Whether a file is there: None when the look failed (access denied, a share's hiccup):
    /// unknown, never "not there".
    pub fn exists(p: &std::path::Path) -> Option<bool> {
        use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES};
        let w = wide_path(p);
        if unsafe { GetFileAttributesW(w.as_ptr()) } != INVALID_FILE_ATTRIBUTES {
            return Some(true);
        }
        let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        not_there(code).then_some(false)
    }

    /// Errors that say a name is not there (no such file or folder, a name that cannot be).
    pub fn not_there(code: u32) -> bool {
        matches!(code, 2 | 3 | 123 | 161 | 206 | 267)
    }

    /// Errors after which a file has no version info to give (none in it, not a program, gone):
    /// an answer. Any other failure (in use, access denied) leaves it unknown.
    pub fn no_version(code: u32) -> bool {
        not_there(code) || matches!(code, 11 | 193 | 1812 | 1813 | 1814 | 1815)
    }

    /// The exe's version strings in its own first language (US English as a fallback).
    /// `Err` when it could not be read now (unknown, tried again).
    pub fn version_info(path: &std::path::Path) -> Result<Option<Version>, ()> {
        // The version calls say "no version info" (ERROR_RESOURCE_DATA_NOT_FOUND) also for a
        // file they could not open: whether it can be opened is asked first.
        {
            use std::os::windows::fs::OpenOptionsExt;
            if let Err(e) = std::fs::OpenOptions::new().read(true).share_mode(7).open(path) {
                return if e.raw_os_error().is_some_and(|c| not_there(c as u32)) { Ok(None) } else { Err(()) };
            }
        }
        read_version(&wide_path(path))
    }

    /// The command line's route to an exe's version info: the image path judged by
    /// the guard first (the path rule with no server known: a share or a device is never read;
    /// then walked from its drive down, each step opened relative to the one above it, a junction
    /// onto a local disk judged by its target, a symbolic link, a network drive or a cloud
    /// placeholder refused), the file opened once by its folder's handle as itself (a link of any
    /// kind refused, never followed) and its volume and file index taken; then the version calls
    /// on the WALKED verbatim path (the names as stored, never the process's text: they take a
    /// path only, and the app has no reader of its own for an open handle); then the name opened
    /// again as itself through the same folder handle, which must be the same file (volume and
    /// index), or the read is thrown away (unknown, tried again). The process's own image has no
    /// identity its handle gives cheaply (`QueryFullProcessImageNameW`, `GetMappedFileNameW` give
    /// names), so the file at the image's name is what is judged: an exe renamed while running
    /// with a link put in its place is refused; a plain file put there is read as that file. The
    /// version calls may also read a language resource (`<lang>\<exe>.mui`) beside the exe, by
    /// name, which nothing here judged.
    pub fn version_info_guarded(exe: &std::path::Path) -> Result<Option<Version>, ()> {
        use crate::cli_guard::{self as guard, ReadRefusal, WalkRefusal};
        let Ok(c) = guard::check_path(exe, std::path::Path::new(""), &guard::NoPlaces) else { return Ok(None) };
        let walked = match guard::walk(&c, guard::WalkRules { junctions: true, placeholder_folders: false }) {
            Ok(w) if !w.is_folder() => w,
            Ok(_) | Err(WalkRefusal::Missing { .. }) => return Ok(None),
            // Windows' own refusal at a step (access denied, in use): unknown, tried again.
            Err(WalkRefusal::Os(_)) => return Err(()),
            // A link, a network drive, a device, an odd name, a cloud placeholder: never read.
            Err(_) => return Ok(None),
        };
        let (Some(folder), Some(name)) = (walked.folder(), walked.names().last()) else { return Ok(None) };
        let first = match guard::open_at(folder, name) {
            Ok(f) => file_index(&f).ok_or(())?,
            Err(ReadRefusal::Missing) => return Ok(None),
            Err(ReadRefusal::Io(e)) => return if e.raw_os_error().is_some_and(|c| not_there(c as u32)) { Ok(None) } else { Err(()) },
            // A link, a folder, a cloud placeholder, a device at the name: never read.
            Err(_) => return Ok(None),
        };
        let v = read_version(&wide_path(walked.as_path()))?;
        // Swapped meanwhile (another file, a link, gone): the read is not trusted.
        let again = guard::open_at(folder, name).ok().and_then(|f| file_index(&f));
        if again == Some(first) { Ok(v) } else { Err(()) }
    }

    /// An open file's volume serial number and file index (`GetFileInformationByHandle`).
    fn file_index(f: &std::fs::File) -> Option<(u32, u64)> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        (unsafe { GetFileInformationByHandle(f.as_raw_handle() as HANDLE, &mut info) } != 0).then(|| (info.dwVolumeSerialNumber, (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow)))
    }

    /// The version strings of the file at `w` (a NUL-ended path), by the version calls.
    fn read_version(w: &[u16]) -> Result<Option<Version>, ()> {
        use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
        unsafe {
            let mut zero = 0u32;
            let size = GetFileVersionInfoSizeW(w.as_ptr(), &mut zero);
            if size == 0 {
                return if no_version(windows_sys::Win32::Foundation::GetLastError()) { Ok(None) } else { Err(()) };
            }
            if size > 4 * 1024 * 1024 {
                return Ok(None);
            }
            let mut data = vec![0u8; size as usize];
            if GetFileVersionInfoW(w.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
                return if no_version(windows_sys::Win32::Foundation::GetLastError()) { Ok(None) } else { Err(()) };
            }
            // The value's address and its length (bytes for Translation, characters for a
            // string): read only through `within`, never past the block.
            let query = |sub: &str| -> Option<(usize, u32)> {
                let s = wide(sub);
                let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
                let mut len = 0u32;
                (VerQueryValueW(data.as_ptr().cast(), s.as_ptr(), &mut p, &mut len) != 0 && !p.is_null()).then_some((p as usize, len))
            };
            let mut langs: Vec<String> = Vec::new();
            if let Some((p, len)) = query("\\VarFileInfo\\Translation") {
                for c in within(&data, p, (len as usize / 4).min(4) * 4).as_chunks::<4>().0 {
                    let (lang, cp) = (u16::from_le_bytes([c[0], c[1]]), u16::from_le_bytes([c[2], c[3]]));
                    langs.push(format!("{lang:04x}{cp:04x}"));
                }
            }
            langs.extend(["040904b0".to_string(), "040904e4".to_string(), "000004b0".to_string()]);
            let text = |key: &str| -> String {
                for l in &langs {
                    if let Some((p, len)) = query(&format!("\\StringFileInfo\\{l}\\{key}")) {
                        let n = (len as usize).min(512);
                        let units: Vec<u16> = within(&data, p, n * 2).as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|&c| c != 0).collect();
                        return clean(&String::from_utf16_lossy(&units), 120);
                    }
                }
                String::new()
            };
            let v = Version { product: text("ProductName"), description: text("FileDescription"), company: text("CompanyName"), version: text("ProductVersion") };
            Ok((v != Version::default()).then_some(v))
        }
    }

    pub enum Term {
        Ended,
        Gone,
        Refused,
    }

    pub fn terminate(pid: u32, start: u64) -> Term {
        let Some(h) = open(pid, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION) else {
            // Gone, or not ours to end: tell them apart by whether it can be seen at all. One that
            // cannot even be opened to look at is told by Windows' answer (`unseen`).
            return match open(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
                Some(q) if created(&q) == Some(start) && !exited(&q) => Term::Refused,
                Some(_) => Term::Gone,
                // SAFETY: reads this thread's last error, set by the failed open just before
                // (`open` closes nothing on a failure, so nothing overwrote it).
                None => unseen(unsafe { windows_sys::Win32::Foundation::GetLastError() }),
            };
        };
        if created(&h) != Some(start) || exited(&h) {
            return Term::Gone;
        }
        let mut critical = 0;
        unsafe { IsProcessCritical(h.0, &mut critical) };
        if critical != 0 {
            return Term::Refused;
        }
        kill(&h)
    }

    /// End the process behind an open handle. Windows also answers "access denied" for one that has
    /// just ended by itself (a helper going down with its app), so it is looked at once more
    /// before it counts as refused.
    fn kill(h: &Handle) -> Term {
        // SAFETY: an open process handle; nothing else is handed over.
        if unsafe { TerminateProcess(h.0, 1) } != 0 {
            Term::Ended
        } else if exited(h) {
            Term::Gone
        } else {
            Term::Refused
        }
    }

    /// A process that could not be opened even to look at, by Windows' error: access denied means
    /// it is there (another account's, or protected), so it is refused, never said to be gone; any
    /// other answer ("no such process") is gone.
    pub fn unseen(error: u32) -> Term {
        if error == windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED { Term::Refused } else { Term::Gone }
    }

}
