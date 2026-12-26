//! From samples to what is shown: CPU from the change in each process's CPU time since the
//! last sample, apps from `group`, their sums and engine tags, and ten minutes of memory per app.

use crate::group::{self, Group};
use crate::procs::{Ident, Proc, Raw, Version};
use crate::tags::{self, Tags};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

/// How much history is kept, and how many points at most (10 minutes at the fastest refresh).
pub const HISTORY_MS: u64 = 10 * 60 * 1000;
pub const HISTORY_MAX: usize = 600;

/// One app (or the Windows group): its processes and their sums.
#[derive(Clone, Debug, PartialEq)]
pub struct AppStat {
    pub key: String,
    pub name: String,
    pub windows: bool,
    pub tags: Tags,
    /// Indexes into the frame's processes.
    pub members: Vec<usize>,
    pub roots: Vec<usize>,
    pub private: u64,
    pub working_set: u64,
    /// In cores; None while no member has a CPU figure yet.
    pub cpu: Option<f64>,
    pub threads: u64,
    pub handles: u64,
    /// Members whose details cannot be read.
    pub protected: usize,
    pub path: Option<Arc<str>>,
    /// The path exactly (for Explorer).
    pub exe: Option<Arc<std::ffi::OsStr>>,
    pub version: Option<Arc<Version>>,
    /// The earliest root's start (FILETIME).
    pub started: u64,
    /// Why End app is not offered, or None when it is.
    pub keep: Option<Keep>,
}

/// Why End app is not offered for an app: the window says it in words (`sentence`), the command
/// line as a code word (`cli::end_word`), so a script never gets a sentence that tells a person
/// what to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    /// The Windows group: Windows' own processes and services, and what runs in another signed-in
    /// account's session.
    WindowsGroup,
    /// It holds the measuring process itself: the VibeMeter window, or (from the command line)
    /// the command line, which Windows counts inside the app that started it (a terminal).
    Itself,
    /// It holds a process Windows marks critical, or a session-0 (service) process.
    Critical,
    /// Windows Explorer: the desktop and the taskbar.
    Explorer,
}

impl Keep {
    /// The window's words for it (End app's tip), unchanged.
    pub fn sentence(self) -> &'static str {
        match self {
            Keep::WindowsGroup => "Windows' own processes and services, and apps of other signed-in accounts, are not ended from here",
            Keep::Itself => "This is VibeMeter itself: close its window instead",
            Keep::Critical => "It includes a process Windows needs to keep running",
            Keep::Explorer => "Windows Explorer is the desktop and the taskbar",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Totals {
    pub processes: usize,
    /// Processes of apps (not the Windows group) whose details cannot be read.
    pub protected: usize,
    /// Apps, not counting the Windows group.
    pub apps: usize,
    pub cpus: u32,
    /// The machine's busy share (0..1) since the last sample.
    pub cpu: Option<f64>,
    pub ram_total: u64,
    pub ram_available: u64,
    pub commit: u64,
    pub commit_limit: u64,
    /// Apps with an embedded browser engine: their private bytes together, and how many.
    pub engines_private: u64,
    pub engines_apps: usize,
    /// Processes whose engines are still to be read: the engine figures are partial.
    pub reading: usize,
    /// Apps (not the Windows group) with a process whose exe files could not be read: unknown
    /// whether they run an engine.
    pub unread: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    pub at_ms: u64,
    pub procs: Vec<Proc>,
    /// Each process's CPU since the last sample, in cores (1.0 = one core fully busy); None in
    /// its first sample.
    pub cpu: Vec<Option<f64>>,
    pub apps: Vec<AppStat>,
    pub totals: Totals,
    pub own_pid: u32,
    /// VibeMeter's own private bytes and CPU (cores), from the same numbers.
    pub own: Option<(u64, Option<f64>)>,
    /// How many samples have been taken (the first has no CPU yet).
    pub seq: u64,
}

impl Frame {
    pub fn app(&self, key: &str) -> Option<&AppStat> {
        self.apps.iter().find(|a| a.key == key)
    }

    /// The identities of an app's processes, for End app: its roots first (a root that is gone
    /// cannot start new helpers while the rest are ended), then the others.
    pub fn idents(&self, a: &AppStat) -> Vec<Ident> {
        let rest = a.members.iter().filter(|i| !a.roots.contains(i));
        a.roots.iter().chain(rest).map(|&i| self.procs[i].ident()).collect()
    }
}

/// Ten minutes of each app's private bytes, one point per sample. Points are aligned to the
/// end: an app's newest point is the newest sample (an app that was not in a sample has its
/// history dropped, so its points are always the latest consecutive ones).
#[derive(Clone, Debug, Default)]
pub struct History {
    times: VecDeque<u64>,
    /// KiB (4 TB fits): a quarter of the memory of u64 bytes, and the chart cannot show less.
    series: HashMap<String, VecDeque<u32>>,
}

// Keep the last growth from doubling every app's history to 1,024 slots.
fn push_point<T>(queue: &mut VecDeque<T>, value: T) {
    if queue.len() == HISTORY_MAX {
        queue.pop_front();
    } else if queue.len() == queue.capacity() && queue.len() > HISTORY_MAX / 2 {
        queue.reserve_exact(HISTORY_MAX - queue.len());
    }
    queue.push_back(value);
}

impl History {
    pub fn push(&mut self, at_ms: u64, values: &[(&str, u64)]) {
        push_point(&mut self.times, at_ms);
        while self.times.front().is_some_and(|&t| t + HISTORY_MS < at_ms) {
            self.times.pop_front();
        }
        let keep: HashSet<&str> = values.iter().map(|(k, _)| *k).collect();
        self.series.retain(|k, _| keep.contains(k.as_str()));
        let n = self.times.len();
        for (k, v) in values {
            // Most keys reappear every tick. Allocate a name only on the first sample.
            let s = match self.series.get_mut(*k) {
                Some(points) => points,
                None => self.series.entry((*k).to_owned()).or_default(),
            };
            push_point(s, (v / 1024).min(u32::MAX as u64) as u32);
            while s.len() > n {
                s.pop_front();
            }
        }
    }

    /// The app's points: (ms, bytes), oldest first.
    pub fn series(&self, key: &str) -> Vec<(u64, u64)> {
        let Some(s) = self.series.get(key) else { return Vec::new() };
        self.points(s).collect()
    }

    fn points<'a>(&'a self, s: &'a VecDeque<u32>) -> impl ExactSizeIterator<Item = (u64, u64)> {
        let skip = self.times.len() - s.len();
        self.times.iter().skip(skip).zip(s.iter()).map(|(&t, &v)| (t, v as u64 * 1024))
    }

    pub fn newest(&self) -> Option<u64> {
        self.times.back().copied()
    }

    /// `n` buckets of `bucket_ms` ending at `now`: each the largest value in it, None where the
    /// app has no points.
    pub fn buckets(&self, key: &str, now: u64, n: usize, bucket_ms: u64) -> Vec<Option<u64>> {
        let mut out = vec![None; n];
        let from = now as i64 - (n as u64 * bucket_ms) as i64;
        let Some(s) = self.series.get(key) else { return out };
        for (t, v) in self.points(s) {
            let rel = t as i64 - from;
            if rel <= 0 {
                continue;
            }
            // A point at exactly `now` belongs to the last bucket.
            let b = (((rel - 1) as u64) / bucket_ms) as usize;
            if b < n {
                out[b] = Some(out[b].map_or(v, |o: u64| o.max(v)));
            }
        }
        out
    }

    pub fn keys(&self) -> usize {
        self.series.len()
    }
}

/// Turns samples into frames; keeps what the next one needs (the last CPU times, the history).
#[derive(Default)]
pub struct Meter {
    prev: HashMap<Ident, u64>,
    prev_at: Option<u64>,
    prev_sys: Option<(u64, u64)>,
    seq: u64,
    pub history: History,
}

/// Exes whose apps End app never ends, with why.
fn keep_why(a: &AppStat, procs: &[Proc], own_pid: u32, windows_dir: &str) -> Option<Keep> {
    if a.windows {
        return Some(Keep::WindowsGroup);
    }
    let ps = || a.members.iter().map(|&i| &procs[i]);
    if ps().any(|p| p.pid == own_pid) {
        return Some(Keep::Itself);
    }
    if ps().any(|p| p.critical || p.session == 0) {
        return Some(Keep::Critical);
    }
    if a.roots.iter().any(|&r| procs[r].name.eq_ignore_ascii_case("explorer.exe") && group::in_windows(&procs[r], windows_dir)) {
        return Some(Keep::Explorer);
    }
    None
}

impl Meter {
    pub fn new() -> Meter {
        Meter::default()
    }

    pub fn update(&mut self, raw: Raw) -> Frame {
        self.seq += 1;
        let dt_ms = self.prev_at.map(|p| raw.at_ms.saturating_sub(p)).filter(|&d| d > 0);
        let cpus = raw.machine.cpus.max(1);
        let mut next_prev = HashMap::with_capacity(raw.procs.len());
        let procs = raw.procs;
        let cpu: Vec<Option<f64>> = procs
            .iter()
            .map(|p| {
                let id = p.ident();
                next_prev.insert(id, p.cpu_time);
                match (dt_ms, self.prev.get(&id)) {
                    (Some(dt), Some(&before)) => Some((p.cpu_time.saturating_sub(before) as f64 / (dt as f64 * 10_000.0)).min(cpus as f64)),
                    _ => None,
                }
            })
            .collect();
        self.prev = next_prev;
        self.prev_at = Some(raw.at_ms);

        let m = raw.machine;
        let cpu_all = match self.prev_sys {
            Some((idle, total)) if m.total_time > total => {
                let busy = 1.0 - m.idle_time.saturating_sub(idle) as f64 / (m.total_time - total) as f64;
                Some(busy.clamp(0.0, 1.0))
            }
            _ => None,
        };
        self.prev_sys = Some((m.idle_time, m.total_time));

        let own_session = procs.iter().find(|p| p.pid == raw.own_pid).map(|p| p.session);
        let groups = group::group(&procs, &raw.windows_dir, own_session);
        let mut apps: Vec<AppStat> = groups.into_iter().map(|g| app_stat(g, &procs, &cpu)).collect();
        for a in &mut apps {
            a.keep = keep_why(a, &procs, raw.own_pid, &raw.windows_dir);
        }

        let mut t = Totals {
            processes: procs.len(),
            protected: apps.iter().filter(|a| !a.windows).map(|a| a.protected).sum(),
            apps: apps.iter().filter(|a| !a.windows).count(),
            cpus,
            cpu: cpu_all,
            ram_total: m.ram_total,
            ram_available: m.ram_available,
            commit: m.commit,
            commit_limit: m.commit_limit,
            reading: raw.reading,
            unread: apps.iter().filter(|a| !a.windows && a.members.iter().any(|&i| procs[i].files_unknown)).count(),
            ..Totals::default()
        };
        for a in apps.iter().filter(|a| a.tags.embedded_engine()) {
            t.engines_private += a.private;
            t.engines_apps += 1;
        }
        let own = procs.iter().position(|p| p.pid == raw.own_pid).map(|i| (procs[i].private, cpu[i]));
        let values: Vec<(&str, u64)> = apps.iter().map(|a| (a.key.as_str(), a.private)).collect();
        self.history.push(raw.at_ms, &values);
        Frame { at_ms: raw.at_ms, procs, cpu, apps, totals: t, own_pid: raw.own_pid, own, seq: self.seq }
    }
}

fn app_stat(g: Group, procs: &[Proc], cpu: &[Option<f64>]) -> AppStat {
    let root = g.roots.first().map(|&r| &procs[r]);
    let name = if g.windows { "Windows".to_string() } else { root.map(tags::app_name).unwrap_or_default() };
    let tags = if g.windows {
        Tags(0)
    } else {
        tags::collect_tags(g.members.iter().map(|&i| &procs[i]), g.roots.iter().map(|&i| &procs[i]))
    };
    let (mut private, mut working_set, mut threads, mut handles, mut protected) = (0, 0, 0, 0, 0);
    let mut total_cpu = None;
    for &i in &g.members {
        let p = &procs[i];
        private += p.private;
        working_set += p.working_set;
        threads += u64::from(p.threads);
        handles += u64::from(p.handles);
        protected += usize::from(!p.readable);
        if let Some(c) = cpu[i] {
            total_cpu = Some(total_cpu.unwrap_or(0.0) + c);
        }
    }
    AppStat {
        name,
        windows: g.windows,
        tags,
        private,
        working_set,
        cpu: total_cpu,
        threads,
        handles,
        protected,
        path: if g.windows { None } else { root.and_then(|r| r.path.clone()) },
        exe: if g.windows { None } else { root.and_then(|r| r.exe.clone()) },
        version: if g.windows { None } else { root.and_then(|r| r.version.clone()) },
        started: g.roots.iter().map(|&r| procs[r].start).min().unwrap_or(0),
        keep: None,
        key: g.key,
        members: g.members,
        roots: g.roots,
    }
}
