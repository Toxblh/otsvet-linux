//! otsvetd's log: every line goes to stderr (the journal, when otsvetd runs as the systemd unit) and the last ones are
//! kept here too. `eprintln!` in otsvetd is this (main.rs).

use std::collections::VecDeque;
use std::sync::Mutex;

/// The lines kept: the ones a report carries.
pub const LINES: usize = 200;
/// A line kept at most this long (bytes, on a character boundary): one endless line cannot take the whole log.
const LINE_BYTES: usize = 400;

static LAST: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

#[cfg(test)]
thread_local! {
    /// Every line said on this thread: a test on a current-thread runtime reads here what it alone logged (`LAST` is
    /// every test's, and only the last of them).
    static SAID: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The lines said on this thread so far.
#[cfg(test)]
pub fn said() -> Vec<String> {
    SAID.with(|t| t.borrow().clone())
}

/// Says `s` on stderr and keeps it, with the time of day (UTC).
pub fn line(s: String) {
    std::eprintln!("{s}");
    #[cfg(test)]
    SAID.with(|t| t.borrow_mut().push(s.clone()));
    keep(&s);
}

fn keep(s: &str) {
    let mut cut = s.len().min(LINE_BYTES);
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    let stamped = format!("{} {}", clock(), &s[..cut]);
    let Ok(mut last) = LAST.lock() else { return };
    if last.len() == LINES {
        last.pop_front();
    }
    last.push_back(stamped);
}

/// `HH:MM:SS` of now, UTC.
fn clock() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        % 86_400;
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

/// The lines kept, oldest first. Never waits (a panic may come while a line is being kept): empty then.
pub fn last() -> Vec<String> {
    LAST.try_lock()
        .map(|l| l.iter().cloned().collect())
        .unwrap_or_default()
}
