use std::path::PathBuf;

use crate::error::{Error, Result};

/// Locate the claude executable (process PATH, then well-known install
/// locations, then the login shell's PATH — see `resolve`).
pub fn find_claude() -> Result<PathBuf> {
    crate::resolve::resolve_binary("claude").ok_or(Error::ClaudeNotFound)
}

/// `claude --version` from the managed snapshot when one exists, otherwise
/// the live install. Deliberately non-adopting: the About/status probe must
/// stay cheap at app startup (the first profile launch adopts the snapshot).
pub fn claude_version() -> Option<String> {
    let path = crate::cli_manager::current(crate::engine::Engine::Claude)
        .or_else(|| find_claude().ok())?;
    crate::cli_health::version(crate::engine::Engine::Claude, &path).ok()
}
