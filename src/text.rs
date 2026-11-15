//! The family's `text` names for outside text as it may be shown, which VibeMeter keeps in
//! `procs` (the template's `clean_max` is `procs::clean`, the same rules): About's install check
//! (`check`, `trust`) calls them by these names, as in every VibeWare app.

/// Outside text as it may be shown, at most `max` characters (`procs::clean`).
pub fn clean_max(s: &str, max: usize) -> String {
    crate::procs::clean(s, max)
}

/// UTF-16 from Windows as shown text: a lone surrogate becomes U+FFFD, then cleaned.
pub fn clean_wide(w: &[u16], max: usize) -> String {
    clean_max(&String::from_utf16_lossy(w), max)
}
