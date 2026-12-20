//! VibeMeter: what your apps really cost your computer. A VibeWare app: Rust and Slint on the
//! software renderer, one small exe, no runtime beside it.
//!
//! The engine (`procs`, `group`, `tags`, `sample`) measures; `report` and `format` say it in
//! words; `controller` ties it to the window, which only lays out and draws.

pub mod check;
pub mod cli;
// The command line's shared plumbing is the vibeware-cli library, the same for every
// VibeWare app; the module names are the ones these files had here.
pub use vibeware_cli::{cli_core, cli_guard, cli_runs};
pub mod controller;
pub mod fake;
pub mod format;
pub mod group;
pub mod host;
pub mod launch;
pub mod portable;
pub mod prefs;
pub mod procs;
pub mod report;
pub mod sample;
pub mod tags;
pub mod text;
pub mod trust;

use serde::{Deserialize, Serialize};
use slint::ComponentHandle;

slint::include_modules!();

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The refresh rates Options offers, in seconds (index = the Segmented's option).
pub const REFRESH_S: [u32; 3] = [1, 2, 5];

/// The optional columns (name, engine and private memory always show).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Columns {
    pub working_set: bool,
    pub cpu: bool,
    pub processes: bool,
    pub history: bool,
}

impl Default for Columns {
    fn default() -> Self {
        Columns { working_set: true, cpu: true, processes: true, history: true }
    }
}

/// What the window remembers between runs (prefs.json in %APPDATA%\com.tedkj.vibemeter, or in
/// VibeMeter-data\config beside a portable exe).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// "dark" or "light" once the user has picked one; until then the system's choice.
    pub theme: Option<String>,
    /// Seconds between refreshes: 1, 2 or 5.
    pub refresh_s: u32,
    /// The Windows group (system, services, other accounts) in the table.
    pub show_windows: bool,
    pub columns: Columns,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { theme: None, refresh_s: 2, show_windows: true, columns: Columns::default() }
    }
}

impl Prefs {
    pub fn dark(&self) -> bool {
        match self.theme.as_deref() {
            Some("dark") => true,
            Some("light") => false,
            _ => host::system_dark(),
        }
    }

    /// Only the values the window offers survive a hand-edited file; the rest fall back.
    pub fn sanitized(mut self) -> Prefs {
        if !REFRESH_S.contains(&self.refresh_s) {
            self.refresh_s = Prefs::default().refresh_s;
        }
        if !matches!(self.theme.as_deref(), None | Some("dark") | Some("light")) {
            self.theme = None;
        }
        self
    }
}

/// `--report`: two samples a second apart (CPU needs two), then every app as text, the
/// Windows group included.
pub fn report_now() -> String {
    report::table_text(&report_frame(), true, VERSION, &host::clock().date_time_text())
}

/// What `--report` prints from: every module list and exe file read at once (the
/// window's per-refresh caps left a report with almost no engine tags).
pub fn report_frame() -> sample::Frame {
    use procs::Source;
    let mut src = procs::System::for_report();
    let mut meter = sample::Meter::new();
    meter.update(src.sample());
    std::thread::sleep(std::time::Duration::from_millis(1000));
    meter.update(src.sample())
}

/// The window with its basics wired: its theme, About, copying. The controller adds the rest.
pub fn window(prefs: prefs::Store<Prefs>) -> Result<AppWindow, slint::PlatformError> {
    let ui = AppWindow::new()?;
    let p = prefs.load();
    ui.global::<Theme>().set_dark(p.dark());
    ui.set_version(VERSION.into());
    // The theme toggle is the controller's (it saves off the window's thread, onto the
    // window's own prefs, never onto defaults).
    ui.on_copy_text(|t| host::copy_text(&t).is_ok());
    Ok(ui)
}
