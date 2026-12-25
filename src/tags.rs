//! What an app is called, which engines it runs, and what each of its processes is for. Pure
//! rules over `Proc` facts (modules, command lines, version info, files next to the exe).

use crate::procs::{Mods, Proc};

/// Engine tags, as bits. Factual names only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Tags(pub u16);

impl Tags {
    pub const ELECTRON: u16 = 1;
    pub const CHROMIUM: u16 = 2;
    pub const WEBVIEW2: u16 = 4;
    pub const CEF: u16 = 8;
    pub const QT_WEBENGINE: u16 = 16;
    pub const DOTNET: u16 = 32;
    pub const JAVA: u16 = 64;
    pub const VIBEWARE: u16 = 128;

    /// In the order they are shown.
    pub const ALL: [(u16, &'static str); 8] = [
        (Tags::VIBEWARE, "VibeWare"),
        (Tags::ELECTRON, "Electron"),
        (Tags::CHROMIUM, "Chromium"),
        (Tags::WEBVIEW2, "WebView2"),
        (Tags::CEF, "CEF"),
        (Tags::QT_WEBENGINE, "Qt WebEngine"),
        (Tags::DOTNET, ".NET"),
        (Tags::JAVA, "Java"),
    ];

    /// Engines embedded in an app (what the BROWSER ENGINES tile adds up). A Chromium browser
    /// is the engine itself, not an app with one inside: it is not counted.
    pub const EMBEDDED: u16 = Tags::ELECTRON | Tags::WEBVIEW2 | Tags::CEF | Tags::QT_WEBENGINE;

    pub fn has(self, bit: u16) -> bool {
        self.0 & bit != 0
    }

    pub fn names(self) -> Vec<&'static str> {
        Tags::ALL.iter().filter(|(b, _)| self.has(*b)).map(|(_, n)| *n).collect()
    }

    pub fn embedded_engine(self) -> bool {
        self.0 & Tags::EMBEDDED != 0
    }
}

fn lower(s: &str) -> String {
    s.to_lowercase()
}

/// A VibeWare app: our name in its version info, and a "Vibe" product.
pub fn is_vibeware(p: &Proc) -> bool {
    p.version.as_ref().is_some_and(|v| v.company == "Ted K. Johansen" && v.product.starts_with("Vibe"))
}

/// The engines an app's processes run.
pub fn app_tags(members: &[&Proc], roots: &[&Proc]) -> Tags {
    collect_tags(members.iter().copied(), roots.iter().copied())
}

/// The sampler already has indexes into its process list. Read them without making
/// separate lists of member and root references for every app.
pub(crate) fn collect_tags<'a>(members: impl Iterator<Item = &'a Proc>, roots: impl Iterator<Item = &'a Proc>) -> Tags {
    let mut t = 0u16;
    let mut chromium_kids = false;
    let mut cef_dir = false;
    let mut electron = false;
    // Who made the app is its own exe's business: a VibeWare tool run from a terminal does not
    // make the terminal VibeWare.
    for r in roots {
        electron |= r.dir.electron;
        if is_vibeware(r) {
            t |= Tags::VIBEWARE;
        }
    }
    for p in members {
        let name = lower(&p.name);
        let webview_runtime = name == "msedgewebview2.exe";
        let qt_helper = name == "qtwebengineprocess.exe";
        if webview_runtime || p.mods.has(Mods::WEBVIEW2) {
            t |= Tags::WEBVIEW2;
        }
        if qt_helper || p.mods.has(Mods::QT_WEBENGINE) {
            t |= Tags::QT_WEBENGINE;
        }
        if p.mods.has(Mods::CEF) {
            t |= Tags::CEF;
        }
        if p.mods.has(Mods::DOTNET) {
            t |= Tags::DOTNET;
        }
        if p.mods.has(Mods::JAVA) || name == "java.exe" || name == "javaw.exe" {
            t |= Tags::JAVA;
        }
        // Chromium's helper processes (`--type=`), but not the WebView2 runtime's or Qt
        // WebEngine's own (an embedded engine is named as itself).
        if p.cmd.typ.is_some() && !webview_runtime && !qt_helper {
            chromium_kids = true;
            cef_dir |= p.dir.cef;
            electron |= p.cmd.app_path || p.dir.electron;
        }
    }
    if electron {
        t |= Tags::ELECTRON;
    } else if chromium_kids {
        if cef_dir {
            t |= Tags::CEF;
        } else if t & Tags::CEF == 0 {
            t |= Tags::CHROMIUM;
        }
    }
    Tags(t)
}

/// An app's name: its product name, else its file description (Windows' own exes all say
/// "Microsoft® Windows® Operating System"), else the exe's name without ".exe".
pub fn app_name(p: &Proc) -> String {
    if let Some(v) = &p.version {
        let generic = v.product.is_empty() || v.product.contains("Operating System");
        if !generic {
            return v.product.clone();
        }
        if !v.description.is_empty() {
            return v.description.clone();
        }
    }
    let n: &str = &p.name;
    // Split only where a character starts: a name ending in CJK (no ".exe") has no character
    // boundary 4 bytes from its end, and a byte slice there panics.
    let stem = match n.len().checked_sub(4).and_then(|i| n.split_at_checked(i)) {
        Some((stem, ext)) if !stem.is_empty() && ext.eq_ignore_ascii_case(".exe") => stem,
        _ => n,
    };
    if stem.is_empty() { format!("PID {}", p.pid) } else { stem.to_string() }
}

/// What a process does in its app, in a word or two: "renderer", "utility: network",
/// "WebView2", "console", a service's name, "main" for the app's own process.
pub fn kind(p: &Proc, is_root: bool) -> String {
    if let Some(t) = &p.cmd.typ {
        if p.cmd.extension {
            return "extension".into();
        }
        return match &p.cmd.sub {
            Some(s) if &**t == "utility" => format!("utility: {s}"),
            _ => t.to_string(),
        };
    }
    if p.cmd.webview {
        return "WebView2".into();
    }
    if p.cmd.content {
        return "content".into();
    }
    if p.name.eq_ignore_ascii_case("conhost.exe") {
        return "console".into();
    }
    if let Some(first) = p.services.first() {
        return if p.services.len() > 1 { format!("{first} +{}", p.services.len() - 1) } else { first.to_string() };
    }
    if !p.readable {
        return "protected".into();
    }
    if is_root { "main".into() } else { String::new() }
}
