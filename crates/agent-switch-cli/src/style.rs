//! Minimal ANSI colour for the CLI — the states that differ get a colour,
//! everything else stays plain.
//!
//! Gating, in order: `NO_COLOR` (any value) and `TERM=dumb` disable; then
//! the output must be a real terminal (a pipe or a log file never sees a
//! control character). On Windows the console gets `ENABLE_VIRTUAL_TERMINAL_PROCESSING`
//! first, because PowerShell 5.1 / legacy conhost print raw escapes without
//! it; Windows Terminal already understands them.

use std::io::{self, IsTerminal};
use std::sync::OnceLock;

use agent_switch_core::{lang, sessions::SessionActivity};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    Green,
    Red,
    Yellow,
    Cyan,
    /// Grey — secondary info (hints, ids, previews).
    Dim,
    /// Bold — headers and verdicts.
    Bold,
}

impl Color {
    fn sgr(self) -> &'static str {
        match self {
            Color::Green => "\x1b[32m",
            Color::Red => "\x1b[31m",
            Color::Yellow => "\x1b[33m",
            Color::Cyan => "\x1b[36m",
            Color::Dim => "\x1b[2m",
            Color::Bold => "\x1b[1m",
        }
    }
}

const RESET: &str = "\x1b[0m";

/// Whether colours are on: cached per process (the terminal does not become
/// a pipe mid-run, and the VT mode does not change either).
fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        #[cfg(windows)]
        enable_vt();
        if std::env::var_os("NO_COLOR").is_some() {
            return false;
        }
        if std::env::var("TERM").map(|t| t == "dumb").unwrap_or(false) {
            return false;
        }
        io::stdout().is_terminal()
    })
}

/// Turn on VT processing so the SGR sequences render on conhost /
/// PowerShell 5.1 instead of printing as `←[32m`. Best effort: a console
/// that refuses the mode simply stays plain. The current mode is read
/// first so quick-edit / insert-mode and the other console flags survive —
/// only the VT bit is added.
#[cfg(windows)]
fn enable_vt() {
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
        STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };
    unsafe {
        for handle in [
            GetStdHandle(STD_OUTPUT_HANDLE),
            GetStdHandle(STD_ERROR_HANDLE),
        ] {
            if handle.is_null() {
                continue;
            }
            let mut mode: u32 = 0;
            if GetConsoleMode(handle, &mut mode) != 0 {
                SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
            }
        }
    }
}

/// `text` in `color` — plain when colours are off.
pub fn paint(color: Color, text: &str) -> String {
    if enabled() {
        format!("{}{text}{RESET}", color.sgr())
    } else {
        text.to_string()
    }
}

pub fn green(text: &str) -> String {
    paint(Color::Green, text)
}
pub fn red(text: &str) -> String {
    paint(Color::Red, text)
}
pub fn yellow(text: &str) -> String {
    paint(Color::Yellow, text)
}
pub fn cyan(text: &str) -> String {
    paint(Color::Cyan, text)
}
pub fn dim(text: &str) -> String {
    paint(Color::Dim, text)
}
pub fn bold(text: &str) -> String {
    paint(Color::Bold, text)
}

/// A ✓ / ✗ verdict mark in its colour (the project's plain symbols keep
/// their shape; only the colour changes).
pub fn mark(ok: bool) -> String {
    if ok {
        green("✓")
    } else {
        red("✗")
    }
}

/// Whether `c` occupies two terminal columns (CJK / fullwidth ranges).
fn is_fullwidth(c: char) -> bool {
    matches!(
        c as u32,
        0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x3FFFD
    )
}

/// The visual width of `text` in terminal columns — a CJK character counts
/// 2. Tables align on this, not on `chars().count()`: the store's profile
/// names are Chinese, and char counting would slide every column after it.
pub fn width(text: &str) -> usize {
    text.chars()
        .map(|c| if is_fullwidth(c) { 2 } else { 1 })
        .sum()
}

/// Pad `text` with spaces up to `target` DISPLAY columns (a text already
/// wider than the target stays as it is — the caller sizes columns from
/// the widest cell).
pub fn pad(text: &str, target: usize) -> String {
    let mut out = text.to_string();
    for _ in width(text)..target {
        out.push(' ');
    }
    out
}

/// Truncate to `cap` DISPLAY columns, char-safe, with an ellipsis (one
/// column) when something was cut.
pub fn truncate(text: &str, cap: usize) -> String {
    if width(text) <= cap {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let cw = if is_fullwidth(ch) { 2 } else { 1 };
        if used + cw >= cap {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    out
}

/// The session state in its state colour — the one place the sessions
/// table and the resume picker differ per row. The label is bilingual and
/// padded to `width` DISPLAY columns BEFORE the colour wraps it, so the
/// escape sequences never break the column alignment (`{:>n}` would count
/// them as characters).
pub fn session_state(activity: &SessionActivity, width: usize) -> String {
    let (label, color) = match activity {
        SessionActivity::Closed => (lang::t("已关闭", "closed"), Color::Dim),
        SessionActivity::Running => (lang::t("运行中", "running"), Color::Green),
        SessionActivity::Starting => (lang::t("启动中", "starting"), Color::Yellow),
        SessionActivity::Background { .. } => (lang::t("后台", "background"), Color::Cyan),
        SessionActivity::Unknown => (lang::t("未知", "unknown"), Color::Yellow),
    };
    paint(color, &pad(label, width))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_state_pads_before_colouring() {
        // Width 11: stripping the escape sequences must leave exactly 11
        // DISPLAY columns — the colour wraps the padded text, never the
        // reverse (an outer `{:<n}` would count the sequences as chars and
        // misalign the column; CJK labels count 2 columns per char).
        for activity in [
            SessionActivity::Running,
            SessionActivity::Closed,
            SessionActivity::Starting,
            SessionActivity::Background {
                attach_id: "job".into(),
            },
            SessionActivity::Unknown,
        ] {
            let rendered = session_state(&activity, 11);
            let mut plain = String::new();
            let mut skip = false;
            for ch in rendered.chars() {
                if ch == '\x1b' {
                    skip = true;
                    continue;
                }
                if skip {
                    if ch == 'm' {
                        skip = false;
                    }
                    continue;
                }
                plain.push(ch);
            }
            assert_eq!(width(&plain), 11, "padded to 11 display columns: {plain:?}");
        }
    }

    #[test]
    fn width_and_truncate_count_cjk_as_two() {
        assert_eq!(width("running"), 7);
        assert_eq!(width("运行中"), 6);
        assert_eq!(width("本地破甲qwen4"), 8 + 5);
        // Truncation caps the DISPLAY width and adds the ellipsis.
        let t = truncate("本地破甲qwen4-extended-name", 12);
        assert_eq!(width(&t), 12);
        assert!(t.ends_with('…'));
        // Nothing wider than the cap is untouched.
        assert_eq!(truncate("short", 12), "short");
    }

    #[test]
    fn pad_fills_to_the_display_width() {
        assert_eq!(width(&pad("运行中", 11)), 11);
        assert_eq!(pad("running", 11), "running    ");
        // A wider text is never shrunk.
        assert_eq!(pad("a-very-long-text", 4), "a-very-long-text");
    }

    #[test]
    fn paint_is_plain_without_a_terminal() {
        // The test harness pipes stdout: colours must be off, so paint()
        // returns the text unchanged (no escape sequences anywhere).
        assert!(!enabled());
        assert_eq!(green("x"), "x");
        assert_eq!(mark(true), "✓");
    }
}
