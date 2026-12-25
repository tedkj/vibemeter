//! Apps, not processes: every process is counted under the app that started it. Pure: a process
//! list in, groups out.
//!
//! A process belongs to the app of its parent chain, up to the first process that is a
//! user-facing app: one with a window, or one started by Explorer (the shell) or a launcher
//! (Steam and the like), or one whose parent is gone. Helpers never stand alone: Chromium's
//! `--type=` processes, the WebView2 runtime, console hosts, Qt WebEngine and CEF
//! subprocesses, and any windowless child running its parent's own exe (Firefox, Explorer)
//! join their parent. Services, session 0 and Windows' own processes go to the Windows group, and
//! so does what runs in another signed-in account's session, readable or not: none of it
//! is the user's own app, and none of it could be ended from here.
//! A parent link counts only when the parent started before the child: a PID reused by a
//! newer process never adopts an older one's children. Several instances of one program
//! (two Notepads) are one app.

use crate::procs::Proc;
use std::borrow::Cow;
use std::collections::HashMap;

/// Exes that are always part of the app that started them.
const HELPERS: [&str; 6] = ["msedgewebview2.exe", "conhost.exe", "qtwebengineprocess.exe", "steamwebhelper.exe", "cefsharp.browsersubprocess.exe", "crashpad_handler.exe"];

/// Exes that start other apps: what they start is an app of its own.
const LAUNCHERS: [&str; 7] = ["explorer.exe", "steam.exe", "epicgameslauncher.exe", "battle.net.exe", "galaxyclient.exe", "upc.exe", "eadesktop.exe"];

/// Windows' own processes that no handle can be opened to (so their path is unknown).
const CORE: [&str; 14] = [
    "system",
    "registry",
    "memory compression",
    "secure system",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "lsaiso.exe",
    "fontdrvhost.exe",
    "dwm.exe",
    "logonui.exe",
];

/// Windows' own window hosts: their windows are the shell's (UWP frames, Start, Search), never an
/// app. A short list, not a rule: any other Windows tool with a window (Task Manager) is an app.
const SHELL_HOSTS: [&str; 5] = ["applicationframehost.exe", "startmenuexperiencehost.exe", "searchhost.exe", "shellexperiencehost.exe", "textinputhost.exe"];

/// The key of the Windows group.
pub const WINDOWS: &str = "windows";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    /// "windows", the root exe's path in lower case, or "name:<exe>" when its path is unknown.
    pub key: String,
    pub windows: bool,
    /// The processes the app is rooted at (one per instance), in list order.
    pub roots: Vec<usize>,
    /// Every process of the app, roots included, in list order.
    pub members: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Root {
    Windows,
    App(usize),
}

fn lower(s: &str) -> String {
    s.to_lowercase()
}

/// Its exe is in the Windows folder (`windows_dir` lower case, with a trailing backslash), or
/// it is one of Windows' core processes whose path cannot be read.
pub fn in_windows(p: &Proc, windows_dir: &str) -> bool {
    match &p.path {
        Some(x) => lower(x).starts_with(windows_dir),
        None => !p.readable && CORE.contains(&lower(&p.name).as_str()),
    }
}

struct Tree<'a> {
    procs: &'a [Proc],
    by_pid: HashMap<u32, usize>,
    windows_dir: &'a str,
    /// The session VibeMeter itself runs in, when known.
    own_session: Option<u32>,
    memo: Vec<Option<Root>>,
}

impl Tree<'_> {
    /// The parent, if it is still the process that started this one.
    fn parent(&self, i: usize) -> Option<usize> {
        let p = &self.procs[i];
        if p.ppid == 0 || p.ppid == p.pid {
            return None;
        }
        let q = *self.by_pid.get(&p.ppid)?;
        (self.procs[q].start < p.start).then_some(q)
    }

    fn helper(&self, i: usize, parent: usize) -> bool {
        let p = &self.procs[i];
        if p.cmd.typ.is_some() || p.cmd.webview || p.cmd.content {
            return true;
        }
        let name = lower(&p.name);
        HELPERS.contains(&name.as_str()) || (!p.window && name == lower(&self.procs[parent].name))
    }

    fn launcher(&self, i: usize) -> bool {
        LAUNCHERS.contains(&lower(&self.procs[i].name).as_str())
    }

    fn system(&self, i: usize) -> bool {
        in_windows(&self.procs[i], self.windows_dir)
    }

    /// One of Windows' own window hosts (in the Windows folder): its window is not an app's.
    fn shell_host(&self, i: usize) -> bool {
        SHELL_HOSTS.contains(&lower(&self.procs[i].name).as_str()) && self.system(i)
    }

    fn root(&mut self, i: usize, chain: &mut Vec<(usize, Step)>) -> Root {
        // Walk up to the first process whose answer does not depend on its parent's (or is
        // known), then hand the answers back down. Parents start strictly earlier, so the walk
        // ends; the length cap only guards against a corrupt list.
        let mut cur = i;
        let answer = loop {
            if let Some(r) = self.memo[cur] {
                break r;
            }
            if chain.len() > 4096 {
                break Root::App(cur);
            }
            let p = &self.procs[cur];
            if p.session == 0 {
                break Root::Windows;
            }
            // Another signed-in account's process (fast user switching): never the user's app, even
            // when an elevated VibeMeter can read it, so End app never takes it with a copy of the
            // same exe in this session. Run from session 0 there is no session of the user's to
            // tell by.
            if self.own_session.is_some_and(|s| s != 0 && s != p.session) {
                break Root::Windows;
            }
            let parent = self.parent(cur);
            match parent {
                Some(q) if self.helper(cur, q) => {
                    chain.push((cur, Step::Join));
                    cur = q;
                }
                _ if p.window && !self.shell_host(cur) => break Root::App(cur),
                None => break if self.system(cur) { Root::Windows } else { Root::App(cur) },
                Some(q) if self.launcher(q) => break Root::App(cur),
                Some(q) => {
                    chain.push((cur, Step::Inherit));
                    cur = q;
                }
            }
        };
        self.memo[cur] = Some(answer);
        let mut r = answer;
        for (j, step) in chain.drain(..).rev() {
            r = match (step, r) {
                (Step::Join, r) => r,
                // Started by Windows itself: Windows too, unless it is an app's exe.
                (Step::Inherit, Root::Windows) => {
                    if self.system(j) {
                        Root::Windows
                    } else {
                        Root::App(j)
                    }
                }
                (Step::Inherit, app) => app,
            };
            self.memo[j] = Some(r);
        }
        self.memo[i].unwrap()
    }
}

#[derive(Clone, Copy)]
enum Step {
    /// A helper: whatever its parent belongs to.
    Join,
    /// A windowless process with a living, non-launcher parent: its parent's app, or itself
    /// when its parent is Windows and it is not.
    Inherit,
}

/// Each process's root; `own_session` is the session VibeMeter runs in, when known.
pub fn roots(procs: &[Proc], windows_dir: &str, own_session: Option<u32>) -> Vec<Root> {
    let mut by_pid = HashMap::with_capacity(procs.len());
    for (i, p) in procs.iter().enumerate() {
        by_pid.insert(p.pid, i);
    }
    let mut t = Tree { procs, by_pid, windows_dir, own_session, memo: vec![None; procs.len()] };
    // Reuse the space for each parent walk, including the many one-step walks for helpers.
    let mut chain = Vec::new();
    (0..procs.len()).map(|i| t.root(i, &mut chain)).collect()
}

fn key_of(p: &Proc) -> String {
    match &p.path {
        Some(x) => lower(x),
        None => format!("name:{}", lower(&p.name)),
    }
}

/// The apps (and the Windows group, when anything is in it), in order of first appearance.
pub fn group(procs: &[Proc], windows_dir: &str, own_session: Option<u32>) -> Vec<Group> {
    let rs = roots(procs, windows_dir, own_session);
    let mut out: Vec<Group> = Vec::new();
    let mut index = HashMap::new();
    for (i, r) in rs.into_iter().enumerate() {
        let key = match r {
            Root::Windows => Cow::Borrowed(WINDOWS),
            Root::App(a) => Cow::Owned(key_of(&procs[a])),
        };
        let g = *index.entry(key).or_insert_with_key(|key| {
            out.push(Group { key: key.to_string(), windows: r == Root::Windows, roots: Vec::new(), members: Vec::new() });
            out.len() - 1
        });
        out[g].members.push(i);
        if r == Root::App(i) {
            out[g].roots.push(i);
        }
    }
    out
}
