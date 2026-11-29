//! Progress bars on stderr for long-running commands (`ingest`, `reindex`,
//! `replicate`, `verify --full`).
//!
//! Bars are drawn only when stderr is a terminal. While a bar is shown,
//! everything else printed to stderr must go through [`say!`], which prints
//! above the bar instead of through it.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};

/// The bars being drawn, newest last, with the ids of the [`Progress`] that own
/// them. `say!` prints above the newest. Hidden bars are never registered.
static ACTIVE: Mutex<Vec<(u64, ProgressBar)>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// `eprintln!`, but printed above the progress bar if one is shown.
macro_rules! say {
    ($($arg:tt)*) => {
        $crate::progress::print(format_args!($($arg)*))
    };
}

#[doc(hidden)]
pub fn print(args: fmt::Arguments) {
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
}

impl Progress {
    /// A bar counting `len` items, labelled `what` (e.g. "ingesting"). Hidden
    /// if there is nothing to count.
    pub fn bar(len: u64, what: &str) -> Self {
        let style = ProgressStyle::with_template(
            "{spinner:.cyan} {prefix:.bold} [{bar:20.cyan/blue}] {human_pos}/{human_len}{msg} \
             · {elapsed}, eta {eta}",
        )
        .expect("valid template")
        .progress_chars("━╸─");
        if len == 0 {
            return Self::hidden();
        }
        Self::show(target(), Some(len), style, what)
    }

    /// A spinner counting files whose number is not known yet, labelled
    /// `what` (e.g. "scanning").
    pub fn spinner(what: &str) -> Self {
        let style =
            ProgressStyle::with_template("{spinner:.cyan} {prefix:.bold} {human_pos} files{msg}")
                .expect("valid template");
        Self::show(target(), None, style, what)
    }

    fn hidden() -> Self {
        Progress {
            bar: ProgressBar::hidden(),
            id: None,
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
            return Progress { bar, id: None };
        }
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        active().push((id, bar.clone()));
        bar.enable_steady_tick(Duration::from_millis(100));
        Progress { bar, id: Some(id) }
    }

    pub fn inc(&self, n: u64) {
        self.bar.inc(n);
    }

    /// Show `msg()` after the count; it should start with a separator such as
    /// " · ". Not even built while the bar is hidden.
    pub fn set_message(&self, msg: impl FnOnce() -> String) {
        if self.id.is_some() {
            self.bar.set_message(msg());
        }
    }

    /// Whether the bar is not drawn (stderr is not a terminal, or there is
    /// nothing to count).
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
            Progress::spinner("x"),
        ] {
            assert!(p.is_hidden());
            assert_eq!(active_id(), None, "hidden bars are not registered");
            p.set_message(|| unreachable!("not built while hidden"));
        }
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
