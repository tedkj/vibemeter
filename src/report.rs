//! Plain text for sharing: one app's cost (Copy report) and the whole table (`--report`).
//! Both say what was measured and how: private bytes, CPU as a share of the machine.

use crate::format::{bytes, count, elide, percent};
use crate::sample::{AppStat, Frame};
use crate::tags;

/// An app's processes as a tree: (depth, index into the frame's processes), each parent
/// before its children, siblings by start time. A member whose parent is not in the app (an
/// instance's root, a helper adopted from a dead parent) is at depth 0.
pub fn tree(f: &Frame, a: &AppStat) -> Vec<(usize, usize)> {
    let members = &a.members;
    let parent_of = |i: usize| -> Option<usize> {
        let p = &f.procs[i];
        members.iter().copied().find(|&j| j != i && f.procs[j].pid == p.ppid && f.procs[j].start < p.start)
    };
    let parents: Vec<Option<usize>> = members.iter().map(|&i| parent_of(i)).collect();
    let by_start = |v: &mut Vec<usize>| v.sort_by_key(|&i| (f.procs[i].start, f.procs[i].pid));
    let mut tops: Vec<usize> = members.iter().zip(&parents).filter(|(_, p)| p.is_none()).map(|(&i, _)| i).collect();
    by_start(&mut tops);
    let mut out = Vec::with_capacity(members.len());
    let mut stack: Vec<(usize, usize)> = tops.into_iter().rev().map(|i| (0, i)).collect();
    while let Some((d, i)) = stack.pop() {
        out.push((d, i));
        let mut kids: Vec<usize> = members.iter().zip(&parents).filter(|(_, p)| **p == Some(i)).map(|(&j, _)| j).collect();
        by_start(&mut kids);
        for k in kids.into_iter().rev() {
            stack.push((d + 1, k));
        }
    }
    out
}

/// The one line to share: "Slack uses 1.24 GB of memory in 5 processes (Electron)."
pub fn headline(a: &AppStat) -> String {
    let n = a.members.len();
    let procs = if n == 1 { "1 process".to_string() } else { format!("{} processes", count(n as u64)) };
    let names = a.tags.names();
    let engines = if names.is_empty() { String::new() } else { format!(" ({})", names.join(", ")) };
    format!("{} uses {} of memory in {procs}{engines}.", a.name, bytes(a.private))
}

/// Copy report: the headline, the numbers, where it is, and its processes.
pub fn app_text(f: &Frame, a: &AppStat, version: &str) -> String {
    let cpus = f.totals.cpus;
    let mut s = headline(a);
    s.push('\n');
    let cpu = match a.cpu {
        Some(c) => format!("CPU {} % of the machine ({} % of one core)", percent(c / cpus.max(1) as f64), percent(c)),
        None => "CPU not measured yet".to_string(),
    };
    s.push_str(&format!("{cpu} · working set {} · {} threads · {} handles\n", bytes(a.working_set), count(a.threads), count(a.handles)));
    if let Some(v) = &a.version {
        let parts: Vec<&str> = [v.version.as_str(), v.company.as_str()].into_iter().filter(|x| !x.is_empty()).collect();
        if !parts.is_empty() {
            s.push_str(&format!("{} {}\n", a.name, parts.join(" · ")));
        }
    }
    if let Some(p) = &a.path {
        s.push_str(&format!("{}\n", crate::procs::shown_path(p)));
    }
    s.push_str("\nProcesses (PID, private, CPU of one core, role):\n");
    let rows = tree(f, a);
    let name_w = rows.iter().map(|&(d, i)| d.min(6) * 2 + f.procs[i].name.chars().count().min(40)).max().unwrap_or(0).max(8);
    let root_set: Vec<usize> = a.roots.clone();
    for (d, i) in rows {
        let p = &f.procs[i];
        let name = format!("{}{}", "  ".repeat(d.min(6)), elide(&p.name, 40));
        let cpu = f.cpu[i].map(|c| format!("{} %", percent(c))).unwrap_or_default();
        let kind = tags::kind(p, root_set.contains(&i));
        s.push_str(format!("  {name:<name_w$}  {:>6}  {:>9}  {:>7}  {kind}\n", p.pid, bytes(p.private), cpu).trim_end());
        s.push('\n');
    }
    s.push_str(&format!("\nMeasured by VibeMeter {version}: private bytes, the memory committed to these processes alone.\n"));
    s
}

/// `--report`: every app, largest first, and the machine's totals.
pub fn table_text(f: &Frame, show_windows: bool, version: &str, when: &str) -> String {
    let t = &f.totals;
    let mut apps: Vec<&AppStat> = f.apps.iter().filter(|a| show_windows || !a.windows).collect();
    apps.sort_by(|a, b| b.private.cmp(&a.private).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())).then_with(|| a.key.cmp(&b.key)));
    // Both numbers: every process on the PC, and how many of them the apps counted hold (the
    // Windows group is not one of them), so the PROCS column adds up to one of them (FEC7).
    let held: usize = f.apps.iter().filter(|a| !a.windows).map(|a| a.members.len()).sum();
    let mut s = format!("VibeMeter {version} · {when} · {} processes, {} of them in {} apps\n", count(t.processes as u64), count(held as u64), count(t.apps as u64));
    let cpu = t.cpu.map(|c| format!("{} %", percent(c))).unwrap_or_else(|| "—".into());
    s.push_str(&format!(
        "Memory in use {} of {} RAM · committed (RAM + page file) {} · CPU {cpu} · browser engines {} in {} apps\n\n",
        bytes(t.ram_total.saturating_sub(t.ram_available)),
        bytes(t.ram_total),
        bytes(t.commit),
        bytes(t.engines_private),
        t.engines_apps
    ));
    s.push_str(&format!("{:<40}  {:>9}  {:>11}  {:>5}  {:>5}  ENGINE\n", "APP", "PRIVATE", "WORKING SET", "CPU %", "PROCS"));
    for a in apps {
        let cpu = a.cpu.map(|c| percent(c / t.cpus.max(1) as f64)).unwrap_or_default();
        let line = format!(
            "{:<40}  {:>9}  {:>11}  {:>5}  {:>5}  {}",
            elide(&a.name, 40),
            bytes(a.private),
            bytes(a.working_set),
            cpu,
            a.members.len(),
            a.tags.names().join(", ")
        );
        s.push_str(line.trim_end());
        s.push('\n');
    }
    s.push_str("\nPrivate: memory committed to the app's processes alone. CPU: share of all cores.\n");
    s
}
