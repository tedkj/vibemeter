//! Numbers as the window and the reports write them. Memory in Windows' units (1 KB = 1024
//! bytes, as Task Manager counts), three significant figures at most: precise enough to compare,
//! steady enough not to flicker on every refresh.

pub const KB: u64 = 1024;
pub const MB: u64 = 1024 * KB;
pub const GB: u64 = 1024 * MB;

/// "0 B", "812 KB", "7.9 MB", "48.2 MB", "312 MB", "1.24 GB", "12.5 GB", "120 GB".
pub fn bytes(b: u64) -> String {
    let f = b as f64;
    if b < KB {
        format!("{b} B")
    } else if b < MB {
        format!("{} KB", (f / KB as f64).round() as u64)
    } else if b < 100 * MB {
        format!("{:.1} MB", f / MB as f64)
    } else if b < 1000 * MB {
        format!("{} MB", (f / MB as f64).round() as u64)
    } else if b < 10 * GB {
        format!("{:.2} GB", f / GB as f64)
    } else if b < 100 * GB {
        format!("{:.1} GB", f / GB as f64)
    } else {
        format!("{} GB", (f / GB as f64).round() as u64)
    }
}

/// A share as a percentage with one decimal ("0.4", "12.0"); `cores` of `cpus` for CPU.
pub fn percent(share: f64) -> String {
    format!("{:.1}", (share * 100.0).max(0.0))
}

/// CPU in a table cell: the share of the whole machine (all cores), as Task Manager shows it.
/// Empty before there are two samples to compare.
pub fn cpu_cell(cores: Option<f64>, cpus: u32) -> String {
    match cores {
        Some(c) => percent(c / cpus.max(1) as f64),
        None => String::new(),
    }
}

/// A count with thin grouping: "9 120", "312".
pub fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

/// Local seconds since 1970 of a FILETIME (100 ns since 1601, UTC).
fn local_secs(filetime: u64, offset_s: i64) -> i64 {
    (filetime / 10_000_000) as i64 - 11_644_473_600 + offset_s
}

/// A FILETIME as local "2026-10-19 14:03".
pub fn date_time(filetime: u64, offset_s: i64) -> String {
    let t = local_secs(filetime, offset_s);
    let (day, secs) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    let (y, m, d) = civil(day);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", secs / 3600, secs % 3600 / 60)
}

/// A FILETIME as local "14:03" today, else "2026-10-18 14:03".
pub fn started(filetime: u64, now_filetime: u64, local_offset_s: i64) -> String {
    if filetime == 0 {
        return String::new();
    }
    let same_day = local_secs(filetime, local_offset_s).div_euclid(86_400) == local_secs(now_filetime, local_offset_s).div_euclid(86_400);
    let full = date_time(filetime, local_offset_s);
    if same_day { full[11..].to_string() } else { full }
}

/// Days since 1970-01-01 to a calendar date (Howard Hinnant's algorithm).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// How long ago, roughly: "3 min", "2 h 10 min", "4 days".
pub fn age(ms: u64) -> String {
    let m = ms / 60_000;
    if m < 1 {
        "under a minute".into()
    } else if m < 60 {
        format!("{m} min")
    } else if m < 48 * 60 {
        let (h, r) = (m / 60, m % 60);
        if r == 0 { format!("{h} h") } else { format!("{h} h {r} min") }
    } else {
        format!("{} days", m / 1440)
    }
}

/// `s` cut to `n` characters, an ellipsis at the end when it was longer.
pub fn elide(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
    t.push('…');
    t
}
