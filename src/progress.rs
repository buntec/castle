//! Progress bars on stderr for long-running commands (`ingest`, `reindex`,
//! `verify --full`).
//!
//! Bars are drawn only when stderr is a terminal, so logs and pipes see plain
//! lines. While a bar is shown, everything else printed to stderr must go
//! through [`say!`], which prints above the bar instead of through it.

use std::fmt;
use std::sync::Mutex;
use std::time::Duration;

use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};

/// The bar being shown, if any. One at a time: commands run one phase after
/// another.
static ACTIVE: Mutex<Option<ProgressBar>> = Mutex::new(None);

/// `eprintln!`, but printed above the progress bar if one is shown.
macro_rules! say {
    () => {
        $crate::progress::print(format_args!(""))
    };
    ($($arg:tt)*) => {
        $crate::progress::print(format_args!($($arg)*))
    };
}

#[doc(hidden)]
pub fn print(args: fmt::Arguments) {
    let active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match active {
        Some(bar) => bar.suspend(|| eprintln!("{args}")),
        None => eprintln!("{args}"),
    }
}

/// A progress bar or spinner, shown until it is dropped.
pub struct Progress(ProgressBar);

impl Progress {
    /// A bar counting `len` items, labelled `what` (e.g. "ingesting").
    pub fn bar(len: u64, what: &str) -> Self {
        let style = ProgressStyle::with_template(
            "{spinner:.cyan} {prefix:.bold} [{bar:30.cyan/blue}] {human_pos}/{human_len} \
             {msg}  {elapsed} (eta {eta})",
        )
        .expect("valid template")
        .progress_chars("━╸─");
        Self::show(
            ProgressBar::with_draw_target(Some(len), target()),
            style,
            what,
        )
    }

    /// A spinner counting items whose number is not known yet, labelled
    /// `what` (e.g. "scanning").
    pub fn spinner(what: &str) -> Self {
        let style =
            ProgressStyle::with_template("{spinner:.cyan} {prefix:.bold} {human_pos} files {msg}")
                .expect("valid template");
        Self::show(ProgressBar::with_draw_target(None, target()), style, what)
    }

    fn show(bar: ProgressBar, style: ProgressStyle, what: &str) -> Self {
        bar.set_style(style);
        bar.set_prefix(what.to_string());
        if !bar.is_hidden() {
            bar.enable_steady_tick(Duration::from_millis(100));
        }
        *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some(bar.clone());
        Progress(bar)
    }

    pub fn inc(&self, n: u64) {
        self.0.inc(n);
    }

    pub fn set_message(&self, msg: impl Into<std::borrow::Cow<'static, str>>) {
        if !self.0.is_hidden() {
            self.0.set_message(msg);
        }
    }

    /// Whether the bar is not drawn (stderr is not a terminal). Callers then
    /// print occasional plain progress lines instead.
    pub fn is_hidden(&self) -> bool {
        self.0.is_hidden()
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.0.finish_and_clear();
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
