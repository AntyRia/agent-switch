//! The interactive UI language.
//!
//! `AGENT_SWITCH_LANG` (zh / en, prefix-tolerant: "zh-CN", "en-US" …)
//! overrides everything; without it the machine decides — the Windows
//! user locale (`GetUserDefaultLocaleName`, e.g. "zh-CN"; a terminal
//! rarely sets LANG) or `LC_ALL` / `LC_LANG` / `LANG` on Unix — and an
//! unrecognised locale falls back to English. The GUI carries its own
//! toggle (persisted in the browser profile, defaulting to Chinese); the
//! CLI follows the machine, and the env var is the escape hatch both ways.

use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Zh,
    En,
}

impl Lang {
    /// The `zh` string when the UI language is Chinese, the `en` string
    /// otherwise — the single helper every interactive label goes through.
    pub fn pick<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        match self {
            Lang::Zh => zh,
            Lang::En => en,
        }
    }
}

/// The active language's string — the ergonomic form of [`Lang::pick`] for
/// call sites that do not hold a `Lang` value.
pub fn t<'a>(zh: &'a str, en: &'a str) -> &'a str {
    current().pick(zh, en)
}

/// The active UI language. The env override is read every call (cheap, and
/// tests set it); the OS locale query is cached — it cannot change mid-run.
pub fn current() -> Lang {
    std::env::var("AGENT_SWITCH_LANG")
        .ok()
        .as_deref()
        .and_then(parse)
        .unwrap_or_else(os_locale)
}

/// "zh" / "zh-CN" / "zh_Hans" … → Zh; "en" / "en-US" … → En; anything
/// else (including "C" / "POSIX" / empty) → None.
fn parse(raw: &str) -> Option<Lang> {
    let raw = raw.trim().to_ascii_lowercase();
    if raw.starts_with("zh") {
        Some(Lang::Zh)
    } else if raw.starts_with("en") {
        Some(Lang::En)
    } else {
        None
    }
}

fn os_locale() -> Lang {
    static OS: OnceLock<Lang> = OnceLock::new();
    *OS.get_or_init(detect_os_locale)
}

#[cfg(windows)]
fn detect_os_locale() -> Lang {
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
    // LOCALE_NAME_MAX_LENGTH (the Win32 documented bound) — windows-sys
    // 0.60 does not re-export the constant.
    const LOCALE_NAME_MAX_LENGTH: i32 = 85;
    let mut buf = [0u16; LOCALE_NAME_MAX_LENGTH as usize];
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), LOCALE_NAME_MAX_LENGTH) };
    if len > 0 {
        let name = String::from_utf16_lossy(&buf[..len as usize]);
        if let Some(lang) = parse(&name) {
            return lang;
        }
    }
    Lang::En
}

#[cfg(not(windows))]
fn detect_os_locale() -> Lang {
    for var in ["LC_ALL", "LC_LANG", "LANG"] {
        if let Some(lang) = std::env::var(var).ok().as_deref().and_then(parse) {
            return lang;
        }
    }
    Lang::En
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_prefixes_and_rejects_others() {
        assert_eq!(parse("zh"), Some(Lang::Zh));
        assert_eq!(parse("ZH-cn"), Some(Lang::Zh));
        assert_eq!(parse(" zh-Hans "), Some(Lang::Zh));
        assert_eq!(parse("en"), Some(Lang::En));
        assert_eq!(parse("en-US"), Some(Lang::En));
        assert_eq!(parse("C"), None);
        assert_eq!(parse("POSIX"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn pick_follows_the_language() {
        assert_eq!(Lang::Zh.pick("开新会话", "Run a new session"), "开新会话");
        assert_eq!(
            Lang::En.pick("开新会话", "Run a new session"),
            "Run a new session"
        );
    }

    #[test]
    fn current_honours_the_env_override() {
        std::env::set_var("AGENT_SWITCH_LANG", "zh");
        assert_eq!(current(), Lang::Zh);
        std::env::set_var("AGENT_SWITCH_LANG", "en");
        assert_eq!(current(), Lang::En);
        // An unparseable override falls through to the machine locale.
        std::env::set_var("AGENT_SWITCH_LANG", "de");
        assert!(matches!(current(), Lang::Zh | Lang::En));
        std::env::remove_var("AGENT_SWITCH_LANG");
    }
}
