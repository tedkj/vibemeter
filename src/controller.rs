//! The window's brain. A worker thread samples the system every refresh (`Meter`: grouping,
//! CPU, history) and wakes the window once per sample; on the UI thread the controller turns the
//! newest frame and the window's own state (sort, selection, expanded rows, columns) into the
//! models the .slint files lay out. Every number, word and colour choice is made here.

use crate::check::{Dot, Fetched, Local, Release, Rows};
use crate::format::{self, bytes, count, cpu_cell, percent};
use crate::host::Clock;
use crate::portable::Mode;
use crate::procs::{Ended, Ident, Source};
use crate::report;
use crate::sample::{AppStat, Frame, Meter};
use crate::tags;
use crate::{AppWindow, CheckDot, CheckRow, Columns, DetailInfo, Prefs, REFRESH_S, SummaryInfo, TableRow, Theme, ToastItem, ToastKind, TreeRow};
use slint::platform::Key;
use slint::{ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel, Weak};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError, channel};

/// What Windows records of any program it runs: said in the Portable chip's tip.
const PORTABLE_TRACE: &str = "Nothing goes to this PC's profile or registry, but Windows still records that a program ran (Prefetch, recent-programs lists).";

/// The refresh while the window is focused and sorted by CPU.
pub const FAST_MS: u64 = 1000;
/// VibeMeter's own CPU in the status line is averaged over this long (a 2 s window of 15.6 ms
/// clock ticks would flicker between 0.0 and 0.8 %).
const OWN_CPU_SPAN_MS: u64 = 30_000;
/// Sparkline: 40 steps of 3 px, 15 s each (ten minutes).
pub const SPARK_BARS: usize = 40;
const SPARK_BUCKET_MS: u64 = 15_000;
/// The detail chart's span grows with the history up to ten minutes.
const CHART_SPAN_MAX_MS: u64 = 600_000;
/// The private-memory bar's width in pixels (Cols.bar in table.slint).
const BAR_PX: f32 = 72.0;

/// Ends the processes it is handed (`Services::end`).
pub type EndFn = Box<dyn Fn(&[Ident]) -> Ended>;
/// Shows a file in Explorer, or says why not (`Services::reveal`).
pub type RevealFn = Box<dyn Fn(&Path) -> Result<(), String>>;

/// What the controller needs from the outside world; the tests hand it fakes.
pub struct Services {
    pub source: Box<dyn Source>,
    /// Tests: no worker thread; `refresh()` samples inline.
    pub manual: bool,
    pub end: EndFn,
    pub copy: Box<dyn Fn(&str) -> bool>,
    /// Show the exe in Explorer; why not, when Explorer cannot take it.
    pub reveal: RevealFn,
    /// The window has the keyboard focus (the 1 s refresh while sorted by CPU).
    pub focused: Box<dyn Fn(&AppWindow) -> bool>,
    pub clock: Box<dyn Fn() -> Clock>,
    /// A web page in the browser (About's link).
    pub open_url: Box<dyn Fn(&str)>,
    /// The install check's offline half, on its worker: this copy's files, their signatures and
    /// hashes (`trust::inspect_from`; true: installed, so the uninstaller too).
    pub inspect: Fetcher<bool, Local>,
    /// The install check's online half, on its worker: the release list at a path on the site,
    /// waited for at most `release.wait`. Only `main` hands in the real one (the exe's
    /// `net::fetch_release_list`, in no test build); the tests hand in fakes.
    pub fetch: Fetcher<str, Fetched>,
    /// What the check holds the list to: the app, its version, the list's key, the code signer.
    pub release: Release,
    /// Installed, or portable (settings beside the exe; read-only: in memory).
    pub mode: Mode,
}

/// A blocking call the check's worker makes.
pub type Fetcher<A, R> = Arc<dyn Fn(&A) -> R + Send + Sync>;

impl Services {
    /// The real services. `fetch` is the release-list fetcher: `main` hands in the exe's
    /// `net::fetch_release_list`, and is the only place that names it.
    pub fn system(mode: Mode, fetch: Fetcher<str, Fetched>) -> Services {
        // The exe's identity as this process started from it, taken now, before an install
        // could replace it, and handed to every check.
        let started = crate::trust::exe_identity();
        Services {
            source: Box::new(crate::procs::System::new()),
            manual: false,
            end: Box::new(crate::procs::end),
            copy: Box::new(|t| crate::host::copy_text(t).is_ok()),
            reveal: Box::new(|p| crate::host::reveal(p, true)),
            focused: Box::new(|ui| {
                use slint::winit_030::WinitWindowAccessor;
                ui.window().with_winit_window(|w| w.has_focus()).unwrap_or(true)
            }),
            clock: Box::new(crate::host::clock),
            // The shell can take a moment: never on the window's thread.
            open_url: Box::new(|u| {
                let u = u.to_string();
                std::thread::spawn(move || {
                    let _ = crate::host::open_url(&u);
                });
            }),
            inspect: Arc::new(move |installed: &bool| crate::trust::inspect_from(started, &crate::trust::own_exe(), *installed)),
            fetch,
            release: Release::this(),
            mode,
        }
    }
}

/// How often the window looks whether a running check has its answer.
const CHECK_POLL_MS: u64 = 50;

/// `fetch` on a thread of its own, waited for at most `deadline` (FETCH_DEADLINE):
/// past it the answer is `TimedOut`, whatever the site or a proxy is doing, and the thread is
/// left to end by itself (the real fetcher's read loop stops at the same deadline, and WinHTTP's
/// own timeouts bound each step); its late answer goes nowhere.
fn fetch_within(fetch: Fetcher<str, Fetched>, path: String, deadline: Duration) -> Fetched {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(fetch(&path));
    });
    match rx.recv_timeout(deadline) {
        Ok(f) => f,
        Err(RecvTimeoutError::Timeout) => Fetched::TimedOut,
        Err(RecvTimeoutError::Disconnected) => Fetched::Failed("the fetch stopped before it answered".into()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Private,
    WorkingSet,
    Cpu,
    Processes,
}

impl SortKey {
    fn from_index(i: i32) -> SortKey {
        match i {
            0 => SortKey::Name,
            2 => SortKey::WorkingSet,
            3 => SortKey::Cpu,
            4 => SortKey::Processes,
            _ => SortKey::Private,
        }
    }

    fn index(self) -> i32 {
        match self {
            SortKey::Name => 0,
            SortKey::Private => 1,
            SortKey::WorkingSet => 2,
            SortKey::Cpu => 3,
            SortKey::Processes => 4,
        }
    }
}

/// What a table row stands for (clicks and keys look it up).
#[derive(Clone, Debug, PartialEq, Eq)]
enum RowRef {
    App(String),
    Proc(String, Ident),
}

impl RowRef {
    fn key(&self) -> &str {
        match self {
            RowRef::App(k) | RowRef::Proc(k, _) => k,
        }
    }
}

enum Cmd {
    Interval(u64),
    Now,
    Quit,
}

struct Pending {
    key: String,
    name: String,
}

#[derive(Default)]
struct State {
    prefs: Prefs,
    frame: Option<Arc<Frame>>,
    sort: Option<(SortKey, bool)>,
    selected: Option<String>,
    expanded: HashSet<String>,
    rows: Vec<RowRef>,
    scroll_seq: i32,
    interval_ms: u64,
    focused: bool,
    own_cpu: VecDeque<(u64, u64)>,
    spark: HashMap<String, (Vec<Option<u8>>, SharedString)>,
    confirm: Option<Pending>,
    dialogs: bool,
    /// The wall-clock time of the newest frame ("14:03:22").
    refreshed_at: SharedString,
    toast_seq: i32,
    /// Each toast's timer generation: a timer from before a dialog closed does nothing.
    toast_gen: HashMap<i32, u32>,
    /// Started blind: the prefs changes sent to the prefs thread, numbered from 1, are kept
    /// until the window has taken the file (`PrefsNews::Read`): one the thread had not taken
    /// when it read the file is made again on it. Not kept once the file is taken (or
    /// when the start was not blind): no other `Read` comes.
    prefs_sent: Vec<(u64, PrefsChange)>,
    prefs_seq: u64,
    prefs_keep: bool,
    /// The install check: its number (an answer for another one does nothing), and while it
    /// runs, where its answer comes from.
    check_seq: u64,
    check_rx: Option<Receiver<(u64, Rows)>>,
}

pub struct App {
    ui: Weak<AppWindow>,
    svc: Services,
    store: crate::prefs::Store<Prefs>,
    meter: Arc<Mutex<Meter>>,
    /// The newest frame the worker made, waiting for the UI thread.
    slot: Arc<Mutex<Option<Arc<Frame>>>>,
    /// Manual mode: the source, sampled inline.
    source: RefCell<Option<Box<dyn Source>>>,
    worker: RefCell<Option<mpsc::Sender<Cmd>>>,
    st: RefCell<State>,
    rows: Rc<VecModel<TableRow>>,
    tree: Rc<VecModel<TreeRow>>,
    toasts: Rc<VecModel<ToastItem>>,
    chart: Cell<(f32, f32)>,
    check_rows: Rc<VecModel<CheckRow>>,
    check_timer: Timer,
    me: RefCell<std::rc::Weak<App>>,
    /// Wakes the thread that saves the prefs changes queued on the store, in order, onto the
    /// newest ones on disk (reading prefs.json is the disk too: never on the window's
    /// thread).
    prefs_tx: mpsc::Sender<()>,
    /// Changes queued on the store whose wake the prefs thread has not handled yet (written, or
    /// found unwritable, by its flush).
    prefs_pending: Arc<std::sync::atomic::AtomicUsize>,
    /// What the prefs thread has to tell the window (taken with the next frame).
    prefs_news: Arc<Mutex<Vec<PrefsNews>>>,
}

type PrefsChange = crate::prefs::Change<Prefs>;

/// What the prefs thread tells the window.
enum PrefsNews {
    /// prefs.json read at last after a blind start, with this window's changes on it: the
    /// first `n` it sent (the newer ones are made again on it by the window).
    Read(Prefs, u64),
    /// prefs.json had gone bad while the window was open: it is kept aside and this window's
    /// prefs written in its place.
    Garbled,
}

/// How long the window waits at exit for its prefs writer, and then for the last write.
const PREFS_FINISH: Duration = Duration::from_secs(2);

/// The thread that saves prefs changes, in order: `save_prefs` numbers each change and queues it
/// on the store (`Store::queue`: no disk), on the window's thread, in that order, then wakes this
/// thread once per change. It takes every wake already waiting and writes ONCE for the burst
/// (`Store::flush`: every queued change put onto the file as read right before the write,
/// another VibeMeter's changes included, in order; onto this window's own when the file is
/// garbled or missing; nothing while the file cannot be read: the family design).
/// Started blind (prefs.json there but unreadable), the file is tried again every 2 s and at
/// every wake, and once it reads the window is handed what it holds with this window's changes
/// on it and exactly how many of them that is (`Store::sight_counted`, counted from this
/// thread's start). A file that went bad is told once it is kept aside.
/// Once the store is stopped (`finish_prefs_of` gave up) it writes nothing more and ends.
fn prefs_writer(store: crate::prefs::Store<Prefs>, pending: Arc<std::sync::atomic::AtomicUsize>, tell: impl Fn(PrefsNews) + Send + 'static) -> mpsc::Sender<()> {
    use std::sync::atomic::Ordering;
    let (tx, rx) = mpsc::channel::<()>();
    // The window numbers its changes from 1 from here on (nothing queues before it is attached).
    let before = store.pushed();
    std::thread::spawn(move || {
        loop {
            let woke = if store.blind() {
                match rx.recv_timeout(Duration::from_secs(2)) {
                    Ok(()) => true,
                    Err(mpsc::RecvTimeoutError::Timeout) => false,
                    Err(_) => break,
                }
            } else {
                match rx.recv() {
                    Ok(()) => true,
                    Err(_) => break,
                }
            };
            let mut woken = 0;
            if woke {
                woken = 1;
                while rx.try_recv().is_ok() {
                    woken += 1;
                }
                store.flush();
            }
            if let Some((p, n)) = store.sight_counted() {
                tell(PrefsNews::Read(p.sanitized(), n - before));
                store.flush();
            }
            if store.take_garbled() {
                tell(PrefsNews::Garbled);
            }
            pending.fetch_sub(woken, Ordering::SeqCst);
            if store.stopped() {
                break;
            }
        }
    });
    tx
}

/// At exit (and in tests): let the prefs writer take every change waiting (at most `limit`), then
/// write what is unwritten onto the file as it is now, on a thread of its own, waited for at most
/// `limit` too: a prefs file on a share that stopped answering never holds the window's thread
/// for good. A file that still cannot be read gets nothing (the
/// change is lost, the other instance's prefs are not). When either wait gives up, the store is
/// stopped (`Store::stop`): after this returns, the only write that can still land is one already
/// inside `write_atomic` at that moment (whole or not at all; the folder made if missing, so a
/// caller that removes the folder waits for it first with `Store::settle`). Every later flush
/// writes nothing; the changes not written are lost, unsaid, as they would be when the process
/// ends.
fn finish_prefs_of(store: &crate::prefs::Store<Prefs>, pending: &std::sync::atomic::AtomicUsize, limit: Duration) {
    use std::sync::atomic::Ordering;
    let start = Instant::now();
    while pending.load(Ordering::SeqCst) > 0 && start.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(2));
    }
    if pending.load(Ordering::SeqCst) > 0 {
        store.stop();
        return;
    }
    let s = store.clone();
    let (tx, rx) = channel::<()>();
    std::thread::spawn(move || {
        s.flush();
        let _ = tx.send(());
    });
    if rx.recv_timeout(limit).is_err() {
        store.stop();
    }
}

fn key_is(text: &str, k: Key) -> bool {
    let c: char = k.into();
    text.chars().eq(std::iter::once(c))
}

fn s(t: impl AsRef<str>) -> SharedString {
    t.as_ref().into()
}

impl App {
    /// Wire the controller to a window made by `crate::window`, and start sampling.
    pub fn attach(ui: &AppWindow, store: crate::prefs::Store<Prefs>, mut svc: Services) -> Rc<App> {
        let prefs = store.load().sanitized();
        let blind = store.blind();
        let source = std::mem::replace(&mut svc.source, Box::new(NoSource));
        let manual = svc.manual;
        let prefs_pending = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let prefs_news = Arc::new(Mutex::new(Vec::new()));
        let (news, weak) = (prefs_news.clone(), ui.as_weak());
        let prefs_tx = prefs_writer(store.clone(), prefs_pending.clone(), move |n: PrefsNews| {
            news.lock().unwrap_or_else(|e| e.into_inner()).push(n);
            // The window takes it with the next frame; this wakes it for one now.
            let _ = weak.upgrade_in_event_loop(|ui| ui.invoke_frame_arrived());
        });
        let app = Rc::new(App {
            ui: ui.as_weak(),
            svc,
            store,
            meter: Arc::new(Mutex::new(Meter::new())),
            slot: Arc::new(Mutex::new(None)),
            source: RefCell::new(None),
            worker: RefCell::new(None),
            st: RefCell::new(State { prefs, interval_ms: 0, focused: true, prefs_keep: blind, ..State::default() }),
            rows: Rc::new(VecModel::default()),
            tree: Rc::new(VecModel::default()),
            toasts: Rc::new(VecModel::default()),
            chart: Cell::new((0.0, 0.0)),
            check_rows: Rc::new(VecModel::default()),
            check_timer: Timer::default(),
            me: RefCell::new(std::rc::Weak::new()),
            prefs_tx,
            prefs_pending,
            prefs_news,
        });
        *app.me.borrow_mut() = Rc::downgrade(&app);
        ui.set_rows(ModelRc::from(app.rows.clone()));
        ui.set_tree(ModelRc::from(app.tree.clone()));
        ui.set_toasts(ModelRc::from(app.toasts.clone()));
        ui.set_check_rows(ModelRc::from(app.check_rows.clone()));
        app.show_rows(&Rows::idle());
        let bits = if cfg!(target_pointer_width = "64") { "64-bit" } else { "32-bit" };
        let how = if app.svc.mode.portable() { "portable" } else { "installed for you" };
        ui.set_about_line(s(format!("version {} · {bits} · {how}", crate::VERSION)));
        // The Portable chip, and where a portable copy keeps its settings.
        ui.set_portable(app.svc.mode.portable());
        let data = app.svc.mode.dir().map(|d| crate::text::clean_max(&d.join(crate::portable::DATA).to_string_lossy(), 2048)).unwrap_or_default();
        ui.set_portable_tip(s(match &app.svc.mode {
            Mode::Portable { .. } => format!("Settings are kept in {data}. {PORTABLE_TRACE}"),
            // A link is named as the reason: the folder itself may well be writable, and the
            // window still reads its settings through it.
            Mode::ReadOnly { link: Some(link), .. } => format!("{} is a link, so VibeMeter writes nothing there: changes are kept until VibeMeter closes. {PORTABLE_TRACE}", crate::text::clean_max(&link.to_string_lossy(), 2048)),
            Mode::ReadOnly { link: None, .. } => format!("{data} cannot be written: settings are kept until VibeMeter closes. {PORTABLE_TRACE}"),
            Mode::Installed => String::new(),
        }));
        app.wire(ui);
        app.show_prefs();
        if app.store.broken() {
            // A store that writes nothing never keeps the file aside: it is left as it is.
            let then = if app.store.is_memory_only() { "the file is left as it is" } else { "the old file will be kept as prefs.json.broken" };
            app.toast(&format!("prefs.json could not be read: the settings are back to their defaults, and {then}"), ToastKind::Error);
        }
        if matches!(app.svc.mode, Mode::ReadOnly { .. }) {
            app.toast("Portable, read-only: settings will not be kept.", ToastKind::Info);
        }
        let interval = app.wanted_interval();
        app.st.borrow_mut().interval_ms = interval;
        if manual {
            *app.source.borrow_mut() = Some(source);
        } else {
            app.spawn(source, interval);
        }
        app.rebuild();
        app
    }

    fn wire(self: &Rc<Self>, ui: &AppWindow) {
        macro_rules! on {
            ($setter:ident, |$a:ident $(, $arg:ident)*| $body:expr) => {{
                let w = Rc::downgrade(self);
                ui.$setter(move |$($arg),*| {
                    let Some($a) = w.upgrade() else { return Default::default() };
                    $body
                });
            }};
        }
        on!(on_row_clicked, |a, i| a.row_clicked(i));
        on!(on_row_toggled, |a, i| a.row_toggled(i));
        on!(on_row_opened, |a, i| a.row_opened(i));
        on!(on_sort, |a, k| a.sort_clicked(k));
        on!(on_key, |a, t, c, sh| a.key(&t, c, sh));
        on!(on_chart_resized, |a, w, h| a.chart_resized(w, h));
        on!(on_copy_report, |a| a.copy_report(false));
        on!(on_reveal, |a| a.reveal());
        on!(on_end_app, |a| a.end_app());
        on!(on_end_confirmed, |a| a.end_confirmed());
        on!(on_end_cancelled, |a| a.end_cancelled());
        on!(on_option, |a, k, v| a.option(k, v));
        on!(on_toggle_theme, |a| a.toggle_theme());
        on!(on_copy_text, |a, t| (a.svc.copy)(&t));
        on!(on_toast_dismissed, |a, id| a.drop_toast(id));
        on!(on_toast_action, |a, id| a.drop_toast(id));
        on!(on_dialogs_changed, |a, open| a.dialogs_changed(open));
        on!(on_frame_arrived, |a| a.frame_arrived());
        on!(on_check_install, |a| a.check_install());
        on!(on_open_site, |a| (a.svc.open_url)(crate::check::SITE));
    }

    fn ui(&self) -> Option<AppWindow> {
        self.ui.upgrade()
    }

    // ---------- About's install check ----------

    /// "Check this install": one at a time, on a worker (it reads the files and may go online);
    /// the window looks for the answer every CHECK_POLL_MS meanwhile and goes on. Closing About
    /// leaves it running: the answer lands in the rows, which About shows when it opens again.
    fn check_install(&self) {
        let Some(ui) = self.ui() else { return };
        let seq = {
            let mut st = self.st.borrow_mut();
            if st.check_rx.is_some() {
                return;
            }
            st.check_seq += 1;
            st.check_seq
        };
        let (tx, rx) = channel();
        self.st.borrow_mut().check_rx = Some(rx);
        ui.set_checking(true);
        let (inspect, fetch, release) = (self.svc.inspect.clone(), self.svc.fetch.clone(), self.svc.release.clone());
        // Installed: the uninstaller and the command line are checked too; portable: the exe alone.
        let installed = !self.svc.mode.portable();
        std::thread::spawn(move || {
            let local = inspect(&installed);
            // The exe updated or replaced under this one while it ran: nothing to compare.
            let rows = if local.replaced {
                crate::check::replaced_rows(&release, &local)
            } else {
                let fetched = fetch_within(fetch, crate::check::list_path(release.app), release.wait);
                crate::check::rows(&release, &local, fetched)
            };
            let _ = tx.send((seq, rows));
        });
        let w = self.me.borrow().clone();
        self.check_timer.start(TimerMode::Repeated, Duration::from_millis(CHECK_POLL_MS), move || {
            if let Some(a) = w.upgrade() {
                a.poll_check();
            }
        });
    }

    /// The check's answer, once it is there: the rows, and the button back.
    fn poll_check(&self) {
        let got = {
            let st = self.st.borrow();
            let Some(rx) = st.check_rx.as_ref() else { return };
            match rx.try_recv() {
                Ok((seq, rows)) => Some((seq == st.check_seq).then_some(rows)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Some(Rows::stopped())),
            }
        };
        let Some(rows) = got else { return };
        self.check_timer.stop();
        self.st.borrow_mut().check_rx = None;
        if let Some(rows) = rows {
            self.show_rows(&rows);
        }
        if let Some(ui) = self.ui() {
            ui.set_checking(false);
            ui.set_checked(true);
        }
    }

    fn show_rows(&self, rows: &Rows) {
        let dot = |d: Dot| match d {
            Dot::Idle => CheckDot::Idle,
            Dot::Ok => CheckDot::Ok,
            Dot::Warn => CheckDot::Warn,
            Dot::Danger => CheckDot::Danger,
        };
        let all: Vec<CheckRow> = rows.all().iter().map(|(name, r)| CheckRow { name: s(name), text: s(&r.text), dot: dot(r.dot) }).collect();
        self.check_rows.set_vec(all);
    }

    // ---------- sampling ----------

    fn spawn(&self, mut source: Box<dyn Source>, interval_ms: u64) {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let meter = self.meter.clone();
        let slot = self.slot.clone();
        let ui = self.ui.clone();
        std::thread::spawn(move || {
            let mut interval = Duration::from_millis(interval_ms);
            loop {
                let last = Instant::now();
                let raw = source.sample();
                let frame = Arc::new(meter.lock().unwrap().update(raw));
                *slot.lock().unwrap() = Some(frame);
                // One wake-up per sample; the window takes the newest frame.
                if ui.upgrade_in_event_loop(|ui| ui.invoke_frame_arrived()).is_err() {
                    return;
                }
                // Until the next one is due (a new interval counts from this sample).
                loop {
                    let wait = (last + interval).saturating_duration_since(Instant::now());
                    if wait.is_zero() {
                        break;
                    }
                    match rx.recv_timeout(wait) {
                        Ok(Cmd::Interval(ms)) => interval = Duration::from_millis(ms),
                        Ok(Cmd::Now) | Err(mpsc::RecvTimeoutError::Timeout) => break,
                        Ok(Cmd::Quit) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
            }
        });
        *self.worker.borrow_mut() = Some(tx);
    }

    /// The frame the worker left (the window's `frame-arrived`), and what the prefs thread
    /// has to tell.
    pub fn frame_arrived(&self) {
        let news: Vec<PrefsNews> = std::mem::take(&mut *self.prefs_news.lock().unwrap());
        for n in news {
            match n {
                PrefsNews::Read(mut p, taken) => {
                    {
                        // Changes sent after the thread read the file are not in it: made again
                        // on it, so the window never shows them undone.
                        let mut st = self.st.borrow_mut();
                        for (_, f) in st.prefs_sent.iter().filter(|(n, _)| *n > taken) {
                            f(&mut p);
                        }
                        st.prefs_sent.clear();
                        st.prefs_keep = false;
                    }
                    let dark = p.dark();
                    self.st.borrow_mut().prefs = p;
                    if let Some(ui) = self.ui() {
                        ui.global::<Theme>().set_dark(dark);
                    }
                    self.show_prefs();
                    self.update_interval();
                    self.rebuild();
                }
                PrefsNews::Garbled => self.toast("prefs.json was damaged: it is kept as prefs.json.broken, and this window's settings are saved in its place", ToastKind::Error),
            }
        }
        let f = self.slot.lock().unwrap().take();
        if let Some(f) = f {
            self.deliver(f);
        }
    }

    /// Tests (manual mode): one sample now, shown at once.
    pub fn refresh(&self) {
        let raw = {
            let mut src = self.source.borrow_mut();
            let Some(src) = src.as_mut() else {
                self.send(Cmd::Now);
                return;
            };
            src.sample()
        };
        let f = Arc::new(self.meter.lock().unwrap().update(raw));
        self.deliver(f);
    }

    fn send(&self, c: Cmd) {
        if let Some(tx) = self.worker.borrow().as_ref() {
            let _ = tx.send(c);
        }
    }

    /// Stop sampling (the window is closing).
    pub fn stop(&self) {
        self.send(Cmd::Quit);
        self.worker.borrow_mut().take();
    }

    /// The refresh to sample at: the chosen one, or every second while the window is focused
    /// and sorted by CPU.
    fn wanted_interval(&self) -> u64 {
        let st = self.st.borrow();
        let chosen = st.prefs.refresh_s as u64 * 1000;
        let (key, _) = st.sort.unwrap_or((SortKey::Private, false));
        if st.focused && key == SortKey::Cpu { chosen.min(FAST_MS) } else { chosen }
    }

    /// The interval in effect (tests and the status line).
    pub fn interval_ms(&self) -> u64 {
        self.st.borrow().interval_ms
    }

    fn update_interval(&self) {
        let want = self.wanted_interval();
        let changed = {
            let mut st = self.st.borrow_mut();
            let c = st.interval_ms != want;
            st.interval_ms = want;
            c
        };
        if changed {
            self.send(Cmd::Interval(want));
        }
    }

    fn deliver(&self, f: Arc<Frame>) {
        let focused = self.ui().map(|u| (self.svc.focused)(&u)).unwrap_or(true);
        let at = s((self.svc.clock)().time_text());
        {
            let mut st = self.st.borrow_mut();
            st.focused = focused;
            st.refreshed_at = at;
            if let Some(i) = f.procs.iter().position(|p| p.pid == f.own_pid) {
                st.own_cpu.push_back((f.at_ms, f.procs[i].cpu_time));
                while st.own_cpu.front().is_some_and(|&(t, _)| t + OWN_CPU_SPAN_MS < f.at_ms) {
                    st.own_cpu.pop_front();
                }
            }
            let keys: HashSet<&str> = f.apps.iter().map(|a| a.key.as_str()).collect();
            // An app that ended takes its selection and its open row with it.
            if st.selected.as_deref().is_some_and(|k| !keys.contains(k)) {
                st.selected = None;
            }
            st.expanded.retain(|k| keys.contains(k.as_str()));
            st.spark.retain(|k, _| keys.contains(k.as_str()));
            st.frame = Some(f);
        }
        self.update_interval();
        self.rebuild();
    }

    // ---------- the table ----------

    fn sort(&self) -> (SortKey, bool) {
        self.st.borrow().sort.unwrap_or((SortKey::Private, false))
    }

    fn sort_clicked(&self, k: i32) {
        let key = SortKey::from_index(k);
        {
            let mut st = self.st.borrow_mut();
            let (cur, asc) = st.sort.unwrap_or((SortKey::Private, false));
            // The same column again turns it round; a new one starts largest first (A to Z for names).
            st.sort = Some(if cur == key { (key, !asc) } else { (key, key == SortKey::Name) });
        }
        self.update_interval();
        self.rebuild();
        self.scroll_to_selected();
    }

    fn row_clicked(&self, i: i32) {
        let Some(r) = usize::try_from(i).ok().and_then(|i| self.st.borrow().rows.get(i).cloned()) else { return };
        {
            let mut st = self.st.borrow_mut();
            match r {
                // A click on the selected app lets go of it.
                RowRef::App(k) => st.selected = if st.selected.as_deref() == Some(&k) { None } else { Some(k) },
                RowRef::Proc(k, _) => st.selected = Some(k),
            }
        }
        self.rebuild();
    }

    fn row_toggled(&self, i: i32) {
        let Some(r) = usize::try_from(i).ok().and_then(|i| self.st.borrow().rows.get(i).cloned()) else { return };
        self.toggle(r.key().to_string(), None);
    }

    /// A double-click on an app: selected, and its process rows toggled, whatever its two clicks
    /// did to the selection first (the second click let go of it).
    fn row_opened(&self, i: i32) {
        let Some(RowRef::App(k)) = usize::try_from(i).ok().and_then(|i| self.st.borrow().rows.get(i).cloned()) else { return };
        self.st.borrow_mut().selected = Some(k.clone());
        self.toggle(k, None);
    }

    /// Open or close an app's process rows (`open`: None toggles).
    fn toggle(&self, key: String, open: Option<bool>) {
        {
            let mut st = self.st.borrow_mut();
            let is = st.expanded.contains(&key);
            match open.unwrap_or(!is) {
                true => st.expanded.insert(key),
                false => st.expanded.remove(&key),
            };
        }
        self.rebuild();
    }

    /// The app rows in table order (keys).
    fn app_keys(&self) -> Vec<String> {
        self.st.borrow().rows.iter().filter_map(|r| if let RowRef::App(k) = r { Some(k.clone()) } else { None }).collect()
    }

    fn select(&self, key: Option<String>) {
        self.st.borrow_mut().selected = key;
        self.rebuild();
        self.scroll_to_selected();
    }

    fn scroll_to_selected(&self) {
        let Some(ui) = self.ui() else { return };
        let idx = {
            let st = self.st.borrow();
            st.selected.as_ref().and_then(|k| st.rows.iter().position(|r| *r == RowRef::App(k.clone())))
        };
        if let Some(i) = idx {
            let seq = {
                let mut st = self.st.borrow_mut();
                st.scroll_seq += 1;
                st.scroll_seq
            };
            ui.set_scroll_to(i as i32);
            ui.set_scroll_seq(seq);
        }
    }

    fn key(&self, text: &str, ctrl: bool, _shift: bool) -> bool {
        let keys = self.app_keys();
        let sel = self.st.borrow().selected.clone();
        let at = sel.as_ref().and_then(|k| keys.iter().position(|x| x == k));
        let up = key_is(text, Key::UpArrow);
        if up || key_is(text, Key::DownArrow) || key_is(text, Key::Home) || key_is(text, Key::End) {
            if keys.is_empty() {
                return false;
            }
            let n = keys.len();
            let to = if key_is(text, Key::Home) {
                0
            } else if key_is(text, Key::End) {
                n - 1
            } else {
                match at {
                    None if up => n - 1,
                    None => 0,
                    Some(i) if up => i.saturating_sub(1),
                    Some(i) => (i + 1).min(n - 1),
                }
            };
            self.select(Some(keys[to].clone()));
            return true;
        }
        let Some(k) = sel else {
            return false;
        };
        if key_is(text, Key::RightArrow) {
            self.toggle(k, Some(true));
            return true;
        }
        if key_is(text, Key::LeftArrow) {
            self.toggle(k, Some(false));
            return true;
        }
        if key_is(text, Key::Return) {
            self.toggle(k, None);
            return true;
        }
        if key_is(text, Key::Escape) {
            self.select(None);
            return true;
        }
        if key_is(text, Key::Delete) {
            self.end_app();
            return true;
        }
        if ctrl && text.eq_ignore_ascii_case("c") {
            return self.copy_report(true);
        }
        false
    }

    fn chart_resized(&self, w: f32, h: f32) {
        let new = (w.round(), h.round());
        if self.chart.get() != new {
            self.chart.set(new);
            if self.st.try_borrow_mut().is_ok() {
                self.rebuild();
            }
        }
    }

    // ---------- actions ----------

    fn selected_app(&self) -> Option<(Arc<Frame>, AppStat)> {
        let st = self.st.borrow();
        let f = st.frame.clone()?;
        let a = f.app(st.selected.as_deref()?)?.clone();
        Some((f, a))
    }

    /// The selected app's report as text (Copy report).
    pub fn report(&self) -> Option<String> {
        let (f, a) = self.selected_app()?;
        Some(report::app_text(&f, &a, crate::VERSION))
    }

    fn copy_report(&self, say: bool) -> bool {
        let Some(text) = self.report() else { return false };
        let ok = (self.svc.copy)(&text);
        if !ok {
            self.toast("Could not copy the report: the clipboard is busy.", ToastKind::Error);
        } else if say {
            self.toast("Report copied.", ToastKind::Ok);
        }
        ok
    }

    fn reveal(&self) {
        // The exact path (as Windows gave it), not its text.
        if let Some(p) = self.selected_app().and_then(|(_, a)| a.exe)
            && let Err(e) = (self.svc.reveal)(Path::new(&*p))
        {
            self.toast(&e, ToastKind::Error);
        }
    }

    fn end_app(&self) {
        let Some((_, a)) = self.selected_app() else { return };
        if a.keep.is_some() {
            return;
        }
        let n = a.members.len();
        let body = if n == 1 {
            format!("It ends at once ({} of private memory), without being asked to save. Anything unsaved in it is lost.", bytes(a.private))
        } else {
            format!("All {n} of its processes end at once ({} of private memory), without being asked to save. Anything unsaved in it is lost.", bytes(a.private))
        };
        self.st.borrow_mut().confirm = Some(Pending { key: a.key.clone(), name: a.name.clone() });
        if let Some(ui) = self.ui() {
            ui.set_confirm_title(s(format!("End {}?", a.name)));
            ui.set_confirm_body(s(body));
            ui.set_confirm_open(true);
        }
    }

    fn end_cancelled(&self) {
        self.st.borrow_mut().confirm = None;
        if let Some(ui) = self.ui() {
            ui.set_confirm_open(false);
            ui.invoke_focus_table();
        }
    }

    fn end_confirmed(&self) {
        let Some(p) = self.st.borrow_mut().confirm.take() else { return };
        if let Some(ui) = self.ui() {
            ui.set_confirm_open(false);
            ui.invoke_focus_table();
        }
        // The app as it is now (a child started meanwhile goes too), if it is still there and
        // still may be ended.
        let target = {
            let st = self.st.borrow();
            st.frame.as_ref().and_then(|f| f.app(&p.key).filter(|a| a.keep.is_none()).map(|a| f.idents(a)))
        };
        let Some(ids) = target else {
            self.toast(&format!("{} had already ended.", p.name), ToastKind::Info);
            return;
        };
        let n = ids.len();
        let out = (self.svc.end)(&ids);
        // Counted as they ended: only what this End ended is "Ended"; one that
        // had ended on its own meanwhile is said apart.
        let gone = if out.gone == 0 { String::new() } else { format!(" {} had already ended.", out.gone) };
        if out.refused > 0 {
            self.toast(
                &format!("Ended {} of {n} processes of {}. {} could not be ended (access denied: they may run as administrator).{gone}", out.ended, p.name, out.refused),
                ToastKind::Error,
            );
        } else if out.ended == 0 {
            self.toast(&format!("{} had already ended.", p.name), ToastKind::Info);
        } else {
            let what = if out.ended == 1 { String::new() } else { format!(": {} processes", out.ended) };
            self.toast(&format!("Ended {}{what}.", p.name), ToastKind::Ok);
        }
        self.refresh();
    }

    fn option(&self, kind: i32, value: i32) {
        let on = value != 0;
        self.save_prefs(move |p| match kind {
            0 => p.refresh_s = REFRESH_S[(value.max(0) as usize).min(REFRESH_S.len() - 1)],
            1 => p.show_windows = on,
            2 => p.columns.working_set = on,
            3 => p.columns.cpu = on,
            4 => p.columns.processes = on,
            _ => p.columns.history = on,
        });
        {
            let mut st = self.st.borrow_mut();
            if !st.prefs.show_windows && st.selected.as_deref() == Some(crate::group::WINDOWS) {
                st.selected = None;
            }
        }
        self.show_prefs();
        self.update_interval();
        self.rebuild();
    }

    fn toggle_theme(&self) {
        let Some(ui) = self.ui() else { return };
        let theme = ui.global::<Theme>();
        let dark = !theme.get_dark();
        theme.set_dark(dark);
        self.save_prefs(move |p| p.theme = Some(if dark { "dark" } else { "light" }.into()));
    }

    /// One change to the prefs (a setter, never a toggle: it may be made again): at once in
    /// memory (this window's own choices), and saved by the prefs thread onto the newest saved
    /// ones, which may hold another instance's changes. Numbered, and kept while the window
    /// waits for a blind start's file. Numbered and queued here, on the window's
    /// thread, one right after the other: the store's count (`Store::sight_counted`) is this
    /// number, so the window puts on again exactly the changes the file it is handed lacks.
    fn save_prefs(&self, change: impl Fn(&mut Prefs) + Send + Sync + 'static) {
        use std::sync::atomic::Ordering;
        let f: PrefsChange = Arc::new(change);
        {
            let mut st = self.st.borrow_mut();
            f(&mut st.prefs);
            st.prefs_seq += 1;
            if st.prefs_keep {
                let n = st.prefs_seq;
                st.prefs_sent.push((n, f.clone()));
            }
        }
        // Queued on the store (no disk here) before its wake; the prefs thread writes a burst once.
        self.store.queue(Arc::new(move |p: &mut Prefs| {
            *p = std::mem::take(p).sanitized();
            f(p);
        }));
        self.prefs_pending.fetch_add(1, Ordering::SeqCst);
        if self.prefs_tx.send(()).is_err() {
            self.prefs_pending.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// At exit (and in tests): the prefs writer's last changes onto the file, two seconds at most
    /// for each wait; when one gives up nothing more is written (`finish_prefs_of`).
    pub fn finish_prefs(&self) {
        finish_prefs_of(&self.store, &self.prefs_pending, PREFS_FINISH);
    }

    fn show_prefs(&self) {
        let Some(ui) = self.ui() else { return };
        let p = self.st.borrow().prefs.clone();
        ui.set_opt_refresh(REFRESH_S.iter().position(|v| *v == p.refresh_s).unwrap_or(1) as i32);
        ui.set_opt_windows(p.show_windows);
        let Columns { working_set, cpu, processes, history } = p.columns;
        ui.set_show_ws(working_set);
        ui.set_show_cpu(cpu);
        ui.set_show_procs(processes);
        ui.set_show_hist(history);
    }

    // ---------- toasts ----------

    pub fn toast(&self, text: &str, kind: ToastKind) {
        let id = {
            let mut st = self.st.borrow_mut();
            st.toast_seq += 1;
            let id = st.toast_seq;
            st.toast_gen.insert(id, 0);
            id
        };
        // At most three on screen: the oldest goes.
        while self.toasts.row_count() >= 3 {
            let old = self.toasts.row_data(0).map(|t| t.id).unwrap_or(0);
            self.drop_toast(old);
        }
        self.toasts.push(ToastItem { id, text: s(text), kind, action: s("") });
        self.toast_timer(id, kind);
    }

    fn toast_timer(&self, id: i32, kind: ToastKind) {
        let generation = self.st.borrow().toast_gen.get(&id).copied().unwrap_or(0);
        let w = self.me.borrow().clone();
        let secs = if kind == ToastKind::Error { 10 } else { 5 };
        Timer::single_shot(Duration::from_secs(secs), move || {
            if let Some(a) = w.upgrade() {
                let st = a.st.borrow();
                // Behind a dialog (dimmed by its scrim) a toast's time is not over until it
                // closes.
                let current = st.toast_gen.get(&id) == Some(&generation) && !st.dialogs;
                drop(st);
                if current {
                    a.drop_toast(id);
                }
            }
        });
    }

    fn drop_toast(&self, id: i32) {
        if let Some(i) = self.toasts.iter().position(|t| t.id == id) {
            self.toasts.remove(i);
        }
        self.st.borrow_mut().toast_gen.remove(&id);
    }

    /// A dialog opened or closed. Closed: every toast that waited behind it gets its full
    /// time again.
    fn dialogs_changed(&self, open: bool) {
        self.st.borrow_mut().dialogs = open;
        if open {
            return;
        }
        let live: Vec<(i32, ToastKind)> = self.toasts.iter().map(|t| (t.id, t.kind)).collect();
        for (id, kind) in live {
            if let Some(g) = self.st.borrow_mut().toast_gen.get_mut(&id) {
                *g += 1;
            }
            self.toast_timer(id, kind);
        }
    }

    pub fn toasts(&self) -> Vec<String> {
        self.toasts.iter().map(|t| t.text.to_string()).collect()
    }

    // ---------- drawing ----------

    /// Everything on screen from the newest frame and the window's state.
    pub fn rebuild(&self) {
        let Some(ui) = self.ui() else { return };
        // Only what changed is set: an unchanged value marks nothing for repainting.
        macro_rules! put {
            ($get:ident, $set:ident, $v:expr) => {{
                let v = $v;
                if ui.$get() != v {
                    ui.$set(v);
                }
            }};
        }
        let clock = (self.svc.clock)();
        let (sort, asc) = self.sort();
        put!(get_sort_key, set_sort_key, sort.index());
        put!(get_sort_asc, set_sort_asc, asc);
        let Some(f) = self.st.borrow().frame.clone() else {
            put!(get_table_note, set_table_note, s("Reading the processes…"));
            put!(get_summary, set_summary, SummaryInfo::default());
            put!(get_status_left, set_status_left, s("Starting…"));
            return;
        };
        let (rows, refs) = self.table(&f, sort, asc);
        self.st.borrow_mut().rows = refs;
        sync(&self.rows, rows);
        put!(get_table_note, set_table_note, s(if f.apps.is_empty() { "No processes could be read." } else { "" }));
        put!(get_summary, set_summary, summary(&f));
        let (detail, tree) = self.detail(&f, &clock);
        put!(get_detail, set_detail, detail);
        sync(&self.tree, tree);
        put!(get_status_left, set_status_left, s(self.status(&f)));
        let at = self.st.borrow().refreshed_at.clone();
        put!(get_status_right, set_status_right, at);
    }

    fn status(&self, f: &Frame) -> String {
        let st = self.st.borrow();
        let own_mem = f.own.map(|o| bytes(o.0)).unwrap_or_else(|| "—".into());
        let own_cpu = match (st.own_cpu.front(), st.own_cpu.back()) {
            (Some(&(t0, c0)), Some(&(t1, c1))) if t1 > t0 => format!(", {} % of a core", percent(c1.saturating_sub(c0) as f64 / ((t1 - t0) as f64 * 10_000.0))),
            _ => String::new(),
        };
        let every = match st.interval_ms {
            1000 => "every second".to_string(),
            ms => format!("every {} s", ms / 1000),
        };
        let why = if st.interval_ms != st.prefs.refresh_s as u64 * 1000 { " (sorted by CPU)" } else { "" };
        let line = format!("VibeMeter itself: {own_mem}{own_cpu} · refreshed {every}{why}");
        if self.svc.mode.portable() { format!("Portable · {line}") } else { line }
    }

    fn table(&self, f: &Frame, sort: SortKey, asc: bool) -> (Vec<TableRow>, Vec<RowRef>) {
        let (show_windows, selected, expanded) = {
            let st = self.st.borrow();
            (st.prefs.show_windows, st.selected.clone(), st.expanded.clone())
        };
        let mut apps: Vec<&AppStat> = f.apps.iter().filter(|a| show_windows || !a.windows).collect();
        let lower: HashMap<&str, String> = apps.iter().map(|a| (a.key.as_str(), a.name.to_lowercase())).collect();
        apps.sort_by(|a, b| {
            let o = match sort {
                SortKey::Name => lower[a.key.as_str()].cmp(&lower[b.key.as_str()]),
                SortKey::Private => a.private.cmp(&b.private),
                SortKey::WorkingSet => a.working_set.cmp(&b.working_set),
                SortKey::Cpu => a.cpu.unwrap_or(-1.0).total_cmp(&b.cpu.unwrap_or(-1.0)),
                SortKey::Processes => a.members.len().cmp(&b.members.len()),
            };
            let o = if asc { o } else { o.reverse() };
            // Ties: by name, then by key (a total order: the same table every refresh).
            o.then_with(|| lower[a.key.as_str()].cmp(&lower[b.key.as_str()])).then_with(|| a.key.cmp(&b.key))
        });
        let largest = apps.iter().map(|a| a.private).max().unwrap_or(0).max(1);
        let bar = |b: u64| ((b as f64 / largest as f64) * BAR_PX as f64).round() as f32 / BAR_PX;
        let cpus = f.totals.cpus;
        let mut rows = Vec::new();
        let mut refs = Vec::new();
        for a in apps {
            let names = a.tags.names();
            let is_sel = selected.as_deref() == Some(a.key.as_str());
            let open = expanded.contains(&a.key);
            let n = a.members.len();
            let cpu = cpu_cell(a.cpu, cpus);
            let mut a11y = vec![format!("{} private", bytes(a.private)), format!("{} working set", bytes(a.working_set))];
            if !cpu.is_empty() {
                a11y.push(format!("CPU {cpu} %"));
            }
            a11y.push(if n == 1 { "1 process".into() } else { format!("{n} processes") });
            if !names.is_empty() {
                a11y.push(names.join(", "));
            }
            let spark = self.spark(&a.key, f.at_ms);
            rows.push(TableRow {
                index: rows.len() as i32,
                kind: if a.windows { 1 } else { 0 },
                name: s(&a.name),
                note: s(if a.windows {
                    "system, services, other accounts".to_string()
                } else if a.roots.len() > 1 {
                    format!("{} instances", a.roots.len())
                } else if a.roots.first().is_some_and(|&r| !f.procs[r].readable) {
                    "protected".to_string()
                } else {
                    String::new()
                }),
                tag_a: s(names.first().copied().unwrap_or("")),
                tag_b: s(names.get(1).copied().unwrap_or("")),
                tag_more: s(if names.len() > 2 { format!("+{}", names.len() - 2) } else { String::new() }),
                vibeware: a.tags.has(tags::Tags::VIBEWARE),
                role: s(""),
                private: s(bytes(a.private)),
                bar: bar(a.private),
                working_set: s(bytes(a.working_set)),
                cpu: s(cpu),
                procs: s(count(n as u64)),
                spark,
                expandable: true,
                expanded: open,
                selected: is_sel,
                quiet: false,
                a11y_label: s(&a.name),
                a11y: s(a11y.join(", ")),
            });
            refs.push(RowRef::App(a.key.clone()));
            if !open {
                continue;
            }
            let mut members = a.members.clone();
            members.sort_by(|&i, &j| {
                let (p, q) = (&f.procs[i], &f.procs[j]);
                let o = match sort {
                    SortKey::Name => p.name.to_lowercase().cmp(&q.name.to_lowercase()),
                    SortKey::Private | SortKey::Processes => p.private.cmp(&q.private),
                    SortKey::WorkingSet => p.working_set.cmp(&q.working_set),
                    SortKey::Cpu => f.cpu[i].unwrap_or(-1.0).total_cmp(&f.cpu[j].unwrap_or(-1.0)),
                };
                let o = if asc { o } else { o.reverse() };
                o.then_with(|| p.start.cmp(&q.start)).then_with(|| p.pid.cmp(&q.pid))
            });
            for i in members {
                let p = &f.procs[i];
                let role = tags::kind(p, a.roots.contains(&i));
                let cpu = cpu_cell(f.cpu[i], cpus);
                let mut a11y = vec![format!("{} private", bytes(p.private))];
                if !cpu.is_empty() {
                    a11y.push(format!("CPU {cpu} %"));
                }
                if !role.is_empty() {
                    a11y.push(role.clone());
                }
                rows.push(TableRow {
                    index: rows.len() as i32,
                    kind: 2,
                    name: s(&*p.name),
                    note: s(p.pid.to_string()),
                    role: s(&role),
                    private: s(bytes(p.private)),
                    bar: bar(p.private),
                    working_set: s(bytes(p.working_set)),
                    cpu: s(cpu),
                    procs: s(""),
                    expandable: false,
                    selected: false,
                    quiet: !p.readable,
                    a11y_label: s(format!("{}, PID {}", p.name, p.pid)),
                    a11y: s(a11y.join(", ")),
                    ..TableRow::default()
                });
                refs.push(RowRef::Proc(a.key.clone(), p.ident()));
            }
        }
        (rows, refs)
    }

    /// The app's sparkline: its largest private memory per 15 s over ten minutes, as a step
    /// line on its own scale (see `levels`). Rebuilt only when a level moves.
    fn spark(&self, key: &str, now: u64) -> SharedString {
        let buckets = self.meter.lock().unwrap().history.buckets(key, now, SPARK_BARS, SPARK_BUCKET_MS);
        let levels = levels(&buckets);
        let mut st = self.st.borrow_mut();
        if let Some((l, text)) = st.spark.get(key)
            && *l == levels
        {
            return text.clone();
        }
        let text = s(sparkline(&levels));
        st.spark.insert(key.to_string(), (levels, text.clone()));
        text
    }

    fn detail(&self, f: &Frame, clock: &Clock) -> (DetailInfo, Vec<TreeRow>) {
        let sel = self.st.borrow().selected.clone();
        let Some(a) = sel.as_deref().and_then(|k| f.app(k)) else { return (DetailInfo::default(), Vec::new()) };
        let names = a.tags.names();
        let cpus = f.totals.cpus;
        let about = a
            .version
            .as_ref()
            .map(|v| [v.version.as_str(), v.company.as_str()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · "))
            .unwrap_or_default();
        let n = a.members.len();
        let mut d = DetailInfo {
            shown: true,
            name: s(&a.name),
            tag_a: s(names.first().copied().unwrap_or("")),
            tag_b: s(names.get(1).copied().unwrap_or("")),
            tag_more: s(if names.len() > 2 { format!("+{}", names.len() - 2) } else { String::new() }),
            vibeware: a.tags.has(tags::Tags::VIBEWARE),
            about: s(if a.windows { "Windows' own processes and services, and apps of other signed-in accounts".to_string() } else { about }),
            path: s(a.path.as_deref().map(crate::procs::shown_path).unwrap_or_else(|| if a.windows { String::new() } else { "Its path cannot be read (protected)".into() })),
            private: s(bytes(a.private)),
            working_set: s(bytes(a.working_set)),
            cpu: s(match a.cpu {
                Some(c) => format!("{} % · {} % of a core", percent(c / cpus.max(1) as f64), percent(c)),
                None => "measuring…".into(),
            }),
            procs: s(if a.roots.len() > 1 { format!("{n} in {} instances", a.roots.len()) } else { count(n as u64) }),
            threads: s(count(a.threads)),
            handles: s(count(a.handles)),
            started: s(if a.started == 0 || a.windows {
                String::new()
            } else {
                let ago = clock.filetime.saturating_sub(a.started) / 10_000;
                // "14:02 (3 h 10 min ago)" today, "2026-10-11 (8 days ago)" before.
                let when = format::started(a.started, clock.filetime, clock.offset_s);
                let when = if when.len() > 5 { when[..10].to_string() } else { when };
                format!("{when} ({} ago)", format::age(ago))
            }),
            can_end: a.keep.is_none(),
            end_tip: s(a.keep.map_or("", crate::sample::Keep::sentence)),
            has_path: a.path.is_some(),
            ..DetailInfo::default()
        };
        if a.protected > 0 && !a.windows {
            d.procs = s(format!("{} ({} protected)", d.procs, a.protected));
        }
        let series = self.meter.lock().unwrap().history.series(&a.key);
        chart(&mut d, &series, f.at_ms, self.chart.get());
        let tree = report::tree(f, a)
            .into_iter()
            .map(|(depth, i)| {
                let p = &f.procs[i];
                let role = tags::kind(p, a.roots.contains(&i));
                let cpu = cpu_cell(f.cpu[i], cpus);
                TreeRow {
                    depth: depth as i32,
                    name: s(&*p.name),
                    pid: s(p.pid.to_string()),
                    private: s(bytes(p.private)),
                    cpu: s(&cpu),
                    role: s(&role),
                    quiet: !p.readable,
                    a11y: s(format!("{} private{}{}", bytes(p.private), if cpu.is_empty() { String::new() } else { format!(", CPU {cpu} %") }, if role.is_empty() { String::new() } else { format!(", {role}") })),
                }
            })
            .collect();
        (d, tree)
    }

    /// Tests: the table as the window has it.
    pub fn rows(&self) -> Vec<TableRow> {
        self.rows.iter().collect()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Stands in for the source once the worker has it.
struct NoSource;
impl Source for NoSource {
    fn sample(&mut self) -> crate::procs::Raw {
        crate::procs::Raw::default()
    }
}

/// Bring a model in line with `rows`, touching only the rows that changed.
fn sync<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    let n = rows.len();
    for (i, r) in rows.into_iter().enumerate() {
        if i < model.row_count() {
            if model.row_data(i).as_ref() != Some(&r) {
                model.set_row_data(i, r);
            }
        } else {
            model.push(r);
        }
    }
    while model.row_count() > n {
        model.remove(model.row_count() - 1);
    }
}

/// The highest sparkline level (15 pixel rows: 0 at the bottom).
pub const SPARK_TOP: u8 = 14;

/// Buckets of bytes as sparkline levels on the row's own scale: from its smallest to its
/// largest value, but never a range narrower than a tenth of its largest (a steady app is a
/// flat line in the middle, its noise stays flat; growth still fills the row).
pub fn levels(buckets: &[Option<u64>]) -> Vec<Option<u8>> {
    let vals: Vec<u64> = buckets.iter().flatten().copied().collect();
    let (Some(&min), Some(&max)) = (vals.iter().min(), vals.iter().max()) else { return vec![None; buckets.len()] };
    let span = (max - min).max(max / 10).max(1);
    let lo = min as f64 - (span - (max - min)) as f64 / 2.0;
    buckets.iter().map(|b| b.map(|v| ((v as f64 - lo) / span as f64 * SPARK_TOP as f64).round().clamp(0.0, SPARK_TOP as f64) as u8)).collect()
}

/// Levels (None: no point) as a 2 px step line in a 120 x 26 box: a 3 px segment per bucket,
/// newest at the right, a 1 px riser where neighbours differ. Whole pixels throughout.
pub fn sparkline(levels: &[Option<u8>]) -> String {
    let y = |l: u8| 19 - l.min(SPARK_TOP) as u32;
    let mut out = String::new();
    for (b, l) in levels.iter().enumerate() {
        let Some(l) = *l else { continue };
        let x = b * 3;
        out.push_str(&format!("M{x} {}H{}V{}H{x}Z", y(l), x + 3, y(l) + 2));
        if let Some(Some(p)) = b.checked_sub(1).map(|i| levels[i])
            && p != l
        {
            let (top, bottom) = (y(p.max(l)), y(p.min(l)) + 2);
            out.push_str(&format!("M{x} {top}H{}V{bottom}H{x}Z", x + 1));
        }
    }
    out
}

fn summary(f: &Frame) -> SummaryInfo {
    let t = &f.totals;
    let in_ram = t.ram_total.saturating_sub(t.ram_available);
    SummaryInfo {
        ready: true,
        // Physical memory in use, a real part of the RAM it is shown against: committed
        // memory counts the page file too and often exceeds the RAM.
        memory: s(bytes(in_ram)),
        memory_sub: s(format!("of {} RAM", bytes(t.ram_total))),
        memory_tip: s(format!(
            "Physical memory in use: the RAM that programs and Windows hold right now, all of it but what is available. Committed (RAM + page file): {} of at most {}, what the apps' private bytes add up into.",
            bytes(t.commit),
            bytes(t.commit_limit)
        )),
        apps: s(count(t.apps as u64)),
        apps_sub: s(""),
        processes: s(count(t.processes as u64)),
        processes_sub: s(if t.protected > 0 { format!("{} protected", t.protected) } else { String::new() }),
        cpu: s(t.cpu.map(|c| format!("{} %", percent(c))).unwrap_or_else(|| "—".into())),
        cpu_sub: s(format!("{} CPUs", t.cpus)),
        engines: s(match (t.engines_apps, t.reading > 0) {
            (0, _) => "—".to_string(),
            // At least this much: the sub line, cut at the window's narrowest, may not show "so far".
            (_, true) => format!("≥ {}", bytes(t.engines_private)),
            (_, false) => bytes(t.engines_private),
        }),
        // While engine files are still to be read (the per-refresh caps) the figure is partial,
        // and says so.
        // Apps whose exe could not be read are an answer (unknown), said after the
        // count.
        engines_sub: s(match (t.engines_apps, t.reading > 0, t.unread) {
            (0, false, 0) => "no app runs one".to_string(),
            (0, false, u) => format!("none found, {u} not read"),
            (0, true, _) => "none found so far".to_string(),
            (n, so_far, u) => format!(
                "in {n} app{}{}{}",
                if n == 1 { "" } else { "s" },
                if so_far { " so far" } else { "" },
                if u > 0 && !so_far { format!(", {u} not read") } else { String::new() }
            ),
        }),
    }
}

/// The chart's top in a unit fit for `max_bytes`: 1, 2, 3, 4, 5, 6 or 8 times a power of ten
/// of that unit, at or above it (with a little headroom). Returns (top in bytes, unit name,
/// bytes per unit).
pub fn chart_scale(max_bytes: u64) -> (u64, &'static str, u64) {
    let (unit, per) = if max_bytes >= format::GB { ("GB", format::GB) } else if max_bytes >= format::MB { ("MB", format::MB) } else { ("KB", format::KB) };
    let v = (max_bytes as f64 * 1.05 / per as f64).max(1.0);
    let mag = 10f64.powf(v.log10().floor());
    let top = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0].iter().map(|m| m * mag).find(|t| *t >= v - 1e-9).unwrap_or(10.0 * mag);
    ((top * per as f64).round() as u64, unit, per)
}

fn scale_label(bytes: u64, unit: &str, per: u64) -> String {
    let v = bytes as f64 / per as f64;
    if (v - v.round()).abs() < 1e-9 { format!("{} {unit}", v.round() as u64) } else { format!("{v:.1} {unit}") }
}

/// The detail chart in the plot's own pixels: the span of history so far in whole minutes (one
/// to ten), 2 px columns, each the largest point in it (or the last one before it: memory stays
/// what it was between samples), filled from the baseline, its top edge in the accent.
fn chart(d: &mut DetailInfo, series: &[(u64, u64)], now: u64, (w, h): (f32, f32)) {
    let (w, h) = (w.floor() as i64, h.floor() as i64);
    if w < 20 || h < 24 {
        return;
    }
    let first = series.first().map(|p| p.0).unwrap_or(now);
    let span = (now.saturating_sub(first).div_ceil(60_000) * 60_000).clamp(60_000, CHART_SPAN_MAX_MS);
    d.x_left = s(format!("−{} min", span / 60_000));
    let (top, base) = (6i64, h - 1);
    let mid = (top + base) / 2;
    d.y_top_at = top as f32;
    d.y_mid_at = mid as f32;
    let rect = |x0: i64, y0: i64, x1: i64, y1: i64| format!("M{x0} {y0}H{x1}V{y1}H{x0}Z");
    let mut grid = rect(0, top, w, top + 1);
    grid.push_str(&rect(0, mid, w, mid + 1));
    grid.push_str(&rect(0, base, w, base + 1));
    d.grid = s(grid);
    if series.is_empty() {
        d.empty = s("Measuring…");
        return;
    }
    let max = series.iter().map(|p| p.1).max().unwrap_or(0).max(1);
    let (ymax, unit, per) = chart_scale(max);
    d.y_top = s(scale_label(ymax, unit, per));
    d.y_mid = s(scale_label(ymax / 2, unit, per));
    let y = |b: u64| -> i64 { base - ((b as f64 / ymax as f64).min(1.0) * (base - top) as f64).round() as i64 };
    let cols = (w / 2).max(1) as usize;
    let from = now as i64 - span as i64;
    let per_col = span as f64 / cols as f64;
    let (mut area, mut line) = (String::new(), String::new());
    // Each point in its column (one at exactly now in the last), the largest per column.
    let col_of = |t: u64| -> Option<usize> { (t as i64 >= from).then(|| ((((t as i64 - from) as f64) / per_col) as usize).min(cols - 1)) };
    let mut largest: Vec<Option<u64>> = vec![None; cols];
    let mut latest: Vec<Option<u64>> = vec![None; cols];
    let mut carried: Vec<Option<u64>> = vec![None; cols];
    for &(t, v) in series {
        if let Some(c) = col_of(t) {
            largest[c] = Some(largest[c].map_or(v, |b| b.max(v)));
            latest[c] = Some(v);
        }
    }
    // Between points memory stays what it was (from the last point before the column, which
    // may lie before the span), up to the newest point; after it, nothing yet.
    let before = series.iter().rev().find(|p| (p.0 as i64) < from).map(|p| p.1);
    let newest_col = series.last().and_then(|p| col_of(p.0));
    let mut last = before;
    for c in 0..cols {
        if newest_col.is_some_and(|n| c > n) {
            break;
        }
        carried[c] = largest[c].or(last);
        last = latest[c].or(last);
    }
    for (c, cell) in carried.iter().enumerate() {
        let Some(v) = *cell else { continue };
        let x = w - (cols - c) as i64 * 2;
        let yv = y(v).min(base - 1);
        area.push_str(&rect(x, yv, x + 2, base));
        line.push_str(&rect(x, (yv - 1).max(top), x + 2, yv + 1));
    }
    d.area = s(area);
    d.line = s(line);
}
