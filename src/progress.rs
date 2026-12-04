//! Progress bars on stderr for long-running commands (`ingest`, `reindex`,
//! `replicate`, `verify --full`).
//!
//! Bars are drawn only when stderr is a terminal. While a bar is shown,
//! everything else printed to stderr must go through [`say!`], which prints
//! above the bar instead of through it.
//!
//! `castle` run over SSH by `replicate` has no terminal; it [`forward`]s its
//! bars instead, as lines on stderr that the other end draws ([`Remote`]).

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};

/// The bars being drawn, newest last, with the ids of the [`Progress`] that own
/// them. `say!` prints above the newest. Hidden bars are never registered.
static ACTIVE: Mutex<Vec<(u64, ProgressBar)>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(0);
/// Set by [`forward`].
static FORWARD: AtomicBool = AtomicBool::new(false);
/// Set by [`only_this_thread`].
static ONLY: Mutex<Option<std::thread::ThreadId>> = Mutex::new(None);

/// Starts the stderr lines that stand for bars when they are forwarded.
const FORWARDED: &str = "\u{1}castle-progress ";

/// `eprintln!`, but printed above the progress bar if one is shown.
macro_rules! say {
    ($($arg:tt)*) => {
        $crate::progress::print(format_args!($($arg)*))
    };
}

/// From now on, `say!` prints only on this thread; the others' lines are
/// dropped. For work left running after an interrupt, which would only
/// report the files deleted under it.
pub fn only_this_thread() {
    *ONLY.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::thread::current().id());
}

#[doc(hidden)]
pub fn print(args: fmt::Arguments) {
    let only = *ONLY.lock().unwrap_or_else(|e| e.into_inner());
    if only.is_some_and(|id| id != std::thread::current().id()) {
        return;
    }
    // Suspend outside the lock: a bar finished meanwhile just runs the closure.
    let active = active().last().map(|(_, bar)| bar.clone());
    match active {
        Some(bar) => bar.suspend(|| eprintln!("{args}")),
        None => eprintln!("{args}"),
    }
}

fn active() -> MutexGuard<'static, Vec<(u64, ProgressBar)>> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// A progress bar or spinner, shown until it is dropped. Create it before
/// starting threads that may `say!` something, and drop it after joining them.
pub struct Progress {
    bar: ProgressBar,
    /// Set if this bar is drawn, and so registered in `ACTIVE`.
    id: Option<u64>,
    /// Set if this bar is forwarded instead.
    forwarded: Option<Forwarded>,
}

struct Forwarded {
    id: u64,
    pos: AtomicU64,
    /// When the position was last sent.
    sent: Mutex<Instant>,
}

/// Forward bars from now on rather than drawing them: for `castle` run over
/// SSH, whose stderr the other end reads with [`Remote`].
pub fn forward() {
    FORWARD.store(true, Ordering::Relaxed);
}

#[derive(Clone, Copy)]
enum Kind {
    Count,
    Bytes,
    Spinner,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Count => "count",
            Kind::Bytes => "bytes",
            Kind::Spinner => "spinner",
        }
    }
}

impl Progress {
    /// A bar counting `len` items, labelled `what` (e.g. "ingesting"). Hidden
    /// if there is nothing to count.
    pub fn bar(len: u64, what: &str) -> Self {
        Self::new(Kind::Count, Some(len), what)
    }

    /// A bar counting `len` bytes, labelled `what` (e.g. "copying"). Hidden if
    /// there is nothing to count.
    pub fn bytes(len: u64, what: &str) -> Self {
        Self::new(Kind::Bytes, Some(len), what)
    }

    /// A spinner counting files whose number is not known yet, labelled
    /// `what` (e.g. "scanning").
    pub fn spinner(what: &str) -> Self {
        Self::new(Kind::Spinner, None, what)
    }

    fn new(kind: Kind, len: Option<u64>, what: &str) -> Self {
        if len == Some(0) {
            return Self::hidden();
        }
        if FORWARD.load(Ordering::Relaxed) {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let len = len.map_or("-".to_string(), |n| n.to_string());
            say!("{FORWARDED}new {id} {} {len} {what}", kind.name());
            return Progress {
                bar: ProgressBar::hidden(),
                id: None,
                forwarded: Some(Forwarded {
                    id,
                    pos: AtomicU64::new(0),
                    sent: Mutex::new(Instant::now()),
                }),
            };
        }
        let template = match kind {
            Kind::Count => {
                "{spinner:.cyan} {prefix:.bold} [{bar:20.cyan/blue}] {human_pos}/{human_len}{msg} \
                 · {elapsed}, eta {eta}"
            }
            Kind::Bytes => {
                "{spinner:.cyan} {prefix:.bold} [{bar:20.cyan/blue}] {bytes}/{total_bytes}{msg} \
                 · {binary_bytes_per_sec}, eta {eta}"
            }
            Kind::Spinner => "{spinner:.cyan} {prefix:.bold} {human_pos} files{msg}",
        };
        let style = ProgressStyle::with_template(template)
            .expect("valid template")
            .progress_chars("━╸─");
        Self::show(target(), len, style, what)
    }

    fn hidden() -> Self {
        Progress {
            bar: ProgressBar::hidden(),
            id: None,
            forwarded: None,
        }
    }

    /// Register the bar before anything draws it (the builders used here do
    /// not), so a concurrent `say!` never writes through it.
    fn show(
        target: ProgressDrawTarget,
        len: Option<u64>,
        style: ProgressStyle,
        what: &str,
    ) -> Self {
        let bar = ProgressBar::with_draw_target(len, target)
            .with_style(style)
            .with_prefix(what.to_string());
        if bar.is_hidden() {
            return Progress {
                bar,
                id: None,
                forwarded: None,
            };
        }
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        active().push((id, bar.clone()));
        bar.enable_steady_tick(Duration::from_millis(100));
        Progress {
            bar,
            id: Some(id),
            forwarded: None,
        }
    }

    pub fn inc(&self, n: u64) {
        self.bar.inc(n);
        if let Some(f) = &self.forwarded {
            f.pos.fetch_add(n, Ordering::Relaxed);
            // A few times a second is enough to draw it smoothly.
            let mut sent = f.sent.lock().unwrap_or_else(|e| e.into_inner());
            if sent.elapsed() >= Duration::from_millis(100) {
                *sent = Instant::now();
                // Read under the lock, so positions sent never go back.
                let pos = f.pos.load(Ordering::Relaxed);
                say!("{FORWARDED}pos {} {pos}", f.id);
            }
        }
    }

    fn set_position(&self, pos: u64) {
        self.bar.set_position(pos);
    }

    /// Show `msg()` after the count; it should start with a separator such as
    /// " · ". Not even built while the bar is hidden.
    pub fn set_message(&self, msg: impl FnOnce() -> String) {
        if self.id.is_some() {
            self.bar.set_message(msg());
        }
    }

    /// Whether the bar is not drawn (stderr is not a terminal, or there is
    /// nothing to count, or it is forwarded).
    pub fn is_hidden(&self) -> bool {
        self.id.is_none()
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        // Clear first: until then, `say!` must keep suspending the bar.
        self.bar.finish_and_clear();
        if let Some(id) = self.id {
            active().retain(|(other, _)| *other != id);
        }
        if let Some(f) = &self.forwarded {
            say!("{FORWARDED}end {}", f.id);
        }
    }
}

/// Draws the bars of a `castle` that [`forward`]s them, from the lines of its
/// stderr, and prints its other lines with `say!`. Drop it to clear the bars.
#[derive(Default)]
pub struct Remote {
    bars: HashMap<u64, Progress>,
}

impl Remote {
    /// Handle one line of the other end's stderr. Returns it unless it was
    /// about a bar.
    pub fn line<'a>(&mut self, line: &'a str) -> Option<&'a str> {
        let Some(rest) = line.strip_prefix(FORWARDED) else {
            say!("{line}");
            return Some(line);
        };
        let mut words = rest.splitn(5, ' ');
        let what = words.next();
        let id = words.next().and_then(|w| w.parse::<u64>().ok());
        match (what, id) {
            (Some("new"), Some(id)) => {
                let kind = words.next();
                let len = words.next().and_then(|w| w.parse::<u64>().ok());
                let label = words.next().unwrap_or("");
                let bar = match kind {
                    Some("bytes") => Progress::bytes(len.unwrap_or(0), label),
                    Some("count") => Progress::bar(len.unwrap_or(0), label),
                    _ => Progress::spinner(label),
                };
                self.bars.insert(id, bar);
            }
            (Some("pos"), Some(id)) => {
                if let (Some(bar), Some(pos)) = (
                    self.bars.get(&id),
                    words.next().and_then(|w| w.parse().ok()),
                ) {
                    bar.set_position(pos);
                }
            }
            (Some("end"), Some(id)) => {
                self.bars.remove(&id);
            }
            _ => {}
        }
        None
    }
}

/// Stderr, or nowhere in tests: they may run in a terminal, and bars from
/// parallel tests would only clutter it.
fn target() -> ProgressDrawTarget {
    if cfg!(test) {
        ProgressDrawTarget::hidden()
    } else {
        ProgressDrawTarget::stderr()
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use indicatif::TermLike;

    use super::*;

    /// Tests that register bars share `ACTIVE`, so they take turns.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn serial() -> MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A terminal that swallows everything, so bars count as drawn.
    #[derive(Debug)]
    struct NullTerm;

    impl TermLike for NullTerm {
        fn width(&self) -> u16 {
            80
        }
        fn move_cursor_up(&self, _: usize) -> io::Result<()> {
            Ok(())
        }
        fn move_cursor_down(&self, _: usize) -> io::Result<()> {
            Ok(())
        }
        fn move_cursor_right(&self, _: usize) -> io::Result<()> {
            Ok(())
        }
        fn move_cursor_left(&self, _: usize) -> io::Result<()> {
            Ok(())
        }
        fn write_line(&self, _: &str) -> io::Result<()> {
            Ok(())
        }
        fn write_str(&self, _: &str) -> io::Result<()> {
            Ok(())
        }
        fn clear_line(&self) -> io::Result<()> {
            Ok(())
        }
        fn flush(&self) -> io::Result<()> {
            Ok(())
        }
    }

    fn drawn(what: &str) -> Progress {
        let target = ProgressDrawTarget::term_like(Box::new(NullTerm));
        Progress::show(target, Some(200), ProgressStyle::default_bar(), what)
    }

    fn active_id() -> Option<u64> {
        active().last().map(|(id, _)| *id)
    }

    #[test]
    fn templates_are_valid_and_bars_are_hidden_in_tests_or_when_empty() {
        let _serial = serial();
        for p in [
            Progress::bar(0, "x"),
            Progress::bar(3, "x"),
            Progress::bytes(0, "x"),
            Progress::bytes(3, "x"),
            Progress::spinner("x"),
        ] {
            assert!(p.is_hidden());
            assert_eq!(active_id(), None, "hidden bars are not registered");
            p.set_message(|| unreachable!("not built while hidden"));
        }
    }

    #[test]
    fn forwarded_bars_are_drawn_and_other_lines_printed() {
        let _serial = serial();
        let mut remote = Remote::default();
        assert_eq!(remote.line("copied 2 blobs"), Some("copied 2 blobs"));
        for kind in ["count", "bytes", "spinner"] {
            let new = format!("{FORWARDED}new 7 {kind} 100 copying files");
            assert_eq!(remote.line(&new), None);
            assert!(remote.bars.contains_key(&7));
            assert_eq!(remote.line(&format!("{FORWARDED}pos 7 50")), None);
            assert_eq!(remote.line(&format!("{FORWARDED}end 7")), None);
            assert!(remote.bars.is_empty());
        }
        // Unknown or malformed ones are ignored.
        assert_eq!(remote.line(&format!("{FORWARDED}pos x y")), None);
        assert_eq!(remote.line(&format!("{FORWARDED}later 1")), None);
    }

    #[test]
    fn a_bar_unregisters_only_itself() {
        let _serial = serial();
        let old = drawn("old");
        assert!(!old.is_hidden());
        assert_eq!(active_id(), old.id);
        let new = drawn("new");
        assert_eq!(active_id(), new.id);
        drop(old);
        assert_eq!(
            active_id(),
            new.id,
            "an older bar must not clear a newer one"
        );
        say!("printed above a bar");
        drop(new);
        assert_eq!(active_id(), None);
        say!("printed without a bar");
    }

    #[test]
    fn dropping_a_newer_bar_hands_back_to_the_older() {
        let _serial = serial();
        let outer = drawn("outer");
        let inner = drawn("inner");
        assert_eq!(active_id(), inner.id);
        drop(inner);
        assert_eq!(
            active_id(),
            outer.id,
            "say! must still print above the outer bar"
        );
        drop(outer);
        assert_eq!(active_id(), None);
    }

    #[test]
    fn threads_print_while_a_bar_runs() {
        let _serial = serial();
        let p = drawn("busy");
        std::thread::scope(|s| {
            for t in 0..4 {
                let p = &p;
                s.spawn(move || {
                    for i in 0..50 {
                        say!("thread {t} line {i}");
                        p.inc(1);
                    }
                });
            }
        });
        drop(p);
        assert_eq!(active_id(), None);
    }
}
