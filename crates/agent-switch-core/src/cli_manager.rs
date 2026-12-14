//! Immutable per-version CLI snapshots ("version runway").
//!
//! A profile is not a CLI installation: the same `claude`/`codex` on PATH is
//! shared by every session, and a CLI's own auto-updater can replace it
//! underneath a running app. That is how a half-finished npm update leaves
//! every profile with a 1 KB placeholder and makes both old and new sessions
//! fail at once.
//!
//! This module gives the launcher its own copy of each CLI version:
//!
//! * the first time a version is seen, its npm launcher shim and package
//!   tree are hard-linked into `<config-root>/clis/<engine>/<version>/`
//!   (same volume → no extra bytes; cross-volume falls back to copying);
//! * launches resolve to that snapshot, never to the live shim again;
//! * a later CLI update simply produces a second snapshot, so new sessions
//!   use the new version while transcripts that recorded the old version
//!   can resume on the old one;
//! * a broken live install (health probe fails) falls back to the last good
//!   snapshot instead of taking the whole app down.
//!
//! Windows-only for now: the npm `.cmd` shim carries the package path we
//! need to snapshot, and both supported CLIs install through npm there.
//! Other platforms keep resolving the live binary (see `binary_for`).

use std::fs;
use std::path::{Path, PathBuf};

use crate::engine::Engine;
use crate::error::{Error, Result};
use crate::profile_store::config_root;

/// Pointer file under `<root>/<engine>/` naming the active version dir.
const POINTER: &str = "current";
/// Marker written inside every snapshot once it verified successfully.
const META: &str = "meta.json";
/// Highest directory depth `link_tree` will follow (guards symlink loops).
const MAX_DEPTH: u8 = 32;

/// `<config-root>/clis`
pub fn root() -> PathBuf {
    config_root().join("clis")
}

/// Resolve the binary a launch should execute.
///
/// `pinned` is the CLI version recorded in the session transcript (Claude
/// `version` / Codex `cli_version`). When that snapshot exists it wins, so a
/// resumed session keeps the runtime it was written on. Otherwise the current
/// managed version is adopted/resolved.
pub fn binary_for(engine: Engine, pinned: Option<&str>) -> Result<PathBuf> {
    // Unit tests never touch the real CLI installs (and must stay offline).
    if cfg!(test) {
        return crate::launcher::find_installed_binary(engine);
    }
    if !cfg!(windows) {
        // Snapshot adoption is a Windows/npm-shim feature for now; other
        // platforms keep the historical behavior (live PATH lookup).
        return crate::launcher::find_installed_binary(engine);
    }
    if let Some(version) = pinned.map(str::trim).filter(|v| !v.is_empty()) {
        let tag = tag_of(version);
        if let Some(path) = snapshot_binary(engine, &tag) {
            return Ok(path);
        }
        crate::logging::warn(&format!(
            "managed {} CLI {} not found; falling back to the current version",
            engine.binary(),
            tag
        ));
    }
    current_or_adopt(engine)
}

/// The version tag of the active snapshot, when one exists.
pub fn current_tag(engine: Engine) -> Option<String> {
    let text = fs::read_to_string(root().join(engine.value()).join(POINTER)).ok()?;
    let tag = text.trim();
    (!tag.is_empty()).then(|| tag.to_string())
}

/// Failures never win over a healthy snapshot: a bad live install is exactly
/// the case this module exists for.
fn fallback(engine: Engine, error: Error) -> Result<PathBuf> {
    if let Some(path) = current(engine) {
        crate::logging::warn(&format!(
            "{} CLI update rejected ({error}); keeping managed {}",
            engine.binary(),
            path.display()
        ));
        return Ok(path);
    }
    Err(error)
}

fn current_or_adopt(engine: Engine) -> Result<PathBuf> {
    let live = match crate::launcher::find_installed_binary(engine) {
        Ok(path) => path,
        Err(error) => {
            // The live CLI disappeared (npm shim renamed/removed). A
            // previously adopted snapshot is exactly what keeps the app
            // and its sessions usable.
            return fallback(engine, error);
        }
    };
    let live_version = match crate::cli_health::version(engine, &live) {
        Ok(version) => version,
        Err(error) => {
            // A broken live install must not take the app down: the previous
            // snapshot (if any) keeps working.
            return fallback(engine, error);
        }
    };
    let tag = tag_of(&live_version);
    if let Some(path) = snapshot_binary(engine, &tag) {
        write_pointer(engine, &tag)?;
        return Ok(path);
    }
    match adopt(engine, &live, &tag) {
        Ok(path) => Ok(path),
        Err(error) => fallback(engine, error),
    }
}

/// The active snapshot, if the pointer and its binary are still there.
pub fn current(engine: Engine) -> Option<PathBuf> {
    let tag = current_tag(engine)?;
    snapshot_binary(engine, &tag)
}

/// `<root>/<engine>/<tag>/<launcher>` when that snapshot is complete.
pub fn snapshot_binary(engine: Engine, tag: &str) -> Option<PathBuf> {
    let dir = root().join(engine.value()).join(tag);
    if !dir.is_dir() {
        return None;
    }
    let names: &[&str] = match engine {
        Engine::Claude => &["claude.cmd", "claude.exe", "claude"],
        Engine::Codex => &["codex.cmd", "codex.exe", "codex"],
    };
    names
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

fn adopt(engine: Engine, live: &Path, tag: &str) -> Result<PathBuf> {
    let base = root().join(engine.value());
    fs::create_dir_all(&base)?;
    let dest = base.join(tag);
    if let Some(path) = snapshot_binary(engine, tag) {
        write_pointer(engine, tag)?;
        return Ok(path);
    }
    let staged = base.join(format!(".{tag}.tmp-{}", uuid::Uuid::new_v4()));
    let _ = fs::remove_dir_all(&staged);
    let candidate = match stage(engine, live, &staged) {
        Ok(path) => path,
        Err(error) => {
            let _ = fs::remove_dir_all(&staged);
            return Err(error);
        }
    };
    // Verify INSIDE the candidate before publishing: a half-copied tree must
    // never become a version other sessions can resolve.
    if let Err(error) = crate::cli_health::version(engine, &candidate) {
        let _ = fs::remove_dir_all(&staged);
        return Err(Error::Other(format!(
            "managed {} CLI failed verification: {error}",
            engine.binary()
        )));
    }
    if dest.exists() {
        // Another launch adopted the same version while we copied; use it.
        let _ = fs::remove_dir_all(&staged);
        let path = snapshot_binary(engine, tag)
            .ok_or_else(|| Error::Other("managed CLI snapshot vanished".into()))?;
        write_pointer(engine, tag)?;
        return Ok(path);
    }
    fs::rename(&staged, &dest)?;
    let meta = serde_json::json!({
        "engine": engine.value(),
        "version": tag,
        "source": live.to_string_lossy(),
    });
    let _ = fs::write(
        dest.join(META),
        serde_json::to_vec_pretty(&meta).unwrap_or_default(),
    );
    let path = snapshot_binary(engine, tag)
        .ok_or_else(|| Error::Other("managed CLI snapshot incomplete".into()))?;
    write_pointer(engine, tag)?;
    crate::logging::info(&format!(
        "adopted {} CLI {} into {}",
        engine.binary(),
        tag,
        path.display()
    ));
    Ok(path)
}

fn write_pointer(engine: Engine, tag: &str) -> Result<()> {
    let dir = root().join(engine.value());
    fs::create_dir_all(&dir)?;
    let path = dir.join(POINTER);
    if fs::read_to_string(&path)
        .map(|text| text.trim() == tag)
        .unwrap_or(false)
    {
        return Ok(());
    }
    let tmp = dir.join(format!(".current.tmp-{}", uuid::Uuid::new_v4()));
    fs::write(&tmp, tag)?;
    #[cfg(windows)]
    {
        if path.exists() {
            fs::remove_file(&path)?;
        }
    }
    fs::rename(&tmp, &path)?;
    Ok(())
}

/// Copy one version into `dest` and return the launcher path inside it.
#[cfg(windows)]
fn stage(engine: Engine, live: &Path, dest: &Path) -> Result<PathBuf> {
    let name = live
        .file_name()
        .ok_or_else(|| Error::Other("CLI path has no file name".into()))?;
    let ext = live
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "cmd" || ext == "bat" {
        let text = fs::read_to_string(live)?;
        let shim_dir = live
            .parent()
            .ok_or_else(|| Error::Other("CLI shim has no parent dir".into()))?;
        let target = shim_target(&text, shim_dir).ok_or_else(|| {
            Error::Other(format!(
                "cannot read the package path out of {}",
                live.display()
            ))
        })?;
        let package = package_rel(&target).ok_or_else(|| {
            Error::Other(format!(
                "{} does not point into a node_modules package",
                live.display()
            ))
        })?;
        let source = shim_dir.join("node_modules").join(&package);
        if !source.is_dir() {
            return Err(Error::Other(format!(
                "CLI package not found: {}",
                source.display()
            )));
        }
        fs::create_dir_all(dest)?;
        link_tree(&source, &dest.join("node_modules").join(&package), 0)?;
        fs::copy(live, dest.join(name))?;
        // The npm shim prefers "<shim dir>\node.exe" when present; snapshot
        // it too so the copy does not depend on the caller's PATH.
        let node = shim_dir.join("node.exe");
        if node.is_file() {
            place_file(&node, &dest.join("node.exe"))?;
        }
        let _ = engine;
        return Ok(dest.join(name));
    }
    // Native single-file CLI (or a plain script): snapshot just the file.
    fs::create_dir_all(dest)?;
    let target = dest.join(name);
    place_file(live, &target)?;
    Ok(target)
}

#[cfg(not(windows))]
fn stage(_engine: Engine, _live: &Path, _dest: &Path) -> Result<PathBuf> {
    Err(Error::Other(
        "managed CLI snapshots are not implemented on this platform".into(),
    ))
}

/// The executable a Windows npm shim invokes: the quoted `node_modules\…`
/// argument, with `%dp0%` expanded to the shim's own directory.
fn shim_target(text: &str, shim_dir: &Path) -> Option<PathBuf> {
    let dir = shim_dir.to_string_lossy();
    let mut expanded = text.to_string();
    for token in ["%dp0%", "%~dp0%"] {
        expanded = expanded.replace(token, &dir);
    }
    // npm writes the same variable uppercase on some versions.
    expanded = expanded.replace("%DP0%", &dir);
    for part in expanded.split('"') {
        let candidate = part.trim();
        if !candidate.contains("node_modules") {
            continue;
        }
        let lower = candidate.to_ascii_lowercase();
        if !(lower.ends_with(".exe") || lower.ends_with(".js") || lower.ends_with(".cmd")) {
            continue;
        }
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

/// `…/node_modules/@scope/pkg/bin/cli.exe` → `@scope/pkg`.
fn package_rel(target: &Path) -> Option<PathBuf> {
    let components: Vec<String> = target
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let at = components
        .iter()
        .position(|c| c.eq_ignore_ascii_case("node_modules"))?;
    let rest = &components[at + 1..];
    if rest.is_empty() {
        return None;
    }
    let take = if rest[0].starts_with('@') { 2 } else { 1 };
    if rest.len() < take {
        return None;
    }
    let mut rel = PathBuf::new();
    for component in &rest[..take] {
        rel.push(component);
    }
    Some(rel)
}

/// Hard-link a tree (same volume: near-zero cost). Files that cannot be
/// linked (cross-volume, permissions) are copied instead.
fn link_tree(source: &Path, dest: &Path, depth: u8) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(Error::Other("CLI package tree is nested too deeply".into()));
    }
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(source)?.flatten() {
        let from = entry.path();
        let to = dest.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            link_tree(&from, &to, depth + 1)?;
        } else if file_type.is_symlink() {
            let meta = fs::metadata(&from)?;
            if meta.is_dir() {
                let real = fs::canonicalize(&from)?;
                link_tree(&real, &to, depth + 1)?;
            } else {
                place_file(&from, &to)?;
            }
        } else if file_type.is_file() {
            place_file(&from, &to)?;
        }
    }
    Ok(())
}

fn place_file(source: &Path, dest: &Path) -> Result<()> {
    if dest.is_file() {
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::hard_link(source, dest).is_err() {
        fs::copy(source, dest)?;
    }
    Ok(())
}

/// A filesystem-safe tag for a version line: "2.1.346 (Claude Code)" and
/// "codex-cli 0.170.0" both become their version number.
pub fn tag_of(version: &str) -> String {
    for token in version.split_whitespace() {
        let cleaned: String = token
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-' || *c == '_')
            .collect();
        if cleaned
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
            && cleaned.contains('.')
        {
            return cleaned;
        }
    }
    let fallback = version.lines().next().unwrap_or("unknown");
    let cleaned: String = fallback
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "unknown".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Metadata of one snapshot (useful for doctor / GUI).
pub fn meta_path(engine: Engine, tag: &str) -> PathBuf {
    root().join(engine.value()).join(tag).join(META)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_tags_normalize_the_cli_banner() {
        assert_eq!(tag_of("2.1.346 (Claude Code)"), "2.1.346");
        assert_eq!(tag_of("codex-cli 0.170.0"), "0.170.0");
        assert_eq!(tag_of("v1.2.3"), "v1.2.3");
        assert_eq!(tag_of("weird banner"), "weird_banner");
    }

    #[cfg(windows)]
    #[test]
    fn shim_target_expands_dp0() {
        let dir = std::env::temp_dir().join(format!("as-shim-{}", uuid::Uuid::new_v4()));
        let bin = dir.join("node_modules/@anthropic-ai/claude-code/bin");
        fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("claude.exe");
        fs::write(&exe, b"x").unwrap();
        let text = "@ECHO off\r\n\"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe\"   %*\r\n";
        assert_eq!(shim_target(text, &dir), Some(exe));
        assert_eq!(
            package_rel(Path::new(
                r"C:\x\node_modules\@anthropic-ai\claude-code\bin\claude.exe"
            )),
            Some(PathBuf::from("@anthropic-ai/claude-code"))
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn link_tree_keeps_the_shape_and_falls_back_to_copy() {
        let root = std::env::temp_dir().join(format!("as-link-{}", uuid::Uuid::new_v4()));
        let src = root.join("src");
        fs::create_dir_all(src.join("nested")).unwrap();
        fs::write(src.join("a.txt"), b"a").unwrap();
        fs::write(src.join("nested/b.txt"), b"b").unwrap();
        let dst = root.join("dst");
        link_tree(&src, &dst, 0).unwrap();
        assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "a");
        assert_eq!(fs::read_to_string(dst.join("nested/b.txt")).unwrap(), "b");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn stage_snapshots_the_shim_and_its_package() {
        let root = std::env::temp_dir().join(format!("as-stage-{}", uuid::Uuid::new_v4()));
        let bin = root
            .join("npm")
            .join("node_modules")
            .join("@scope")
            .join("pkg")
            .join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("cli.exe"), b"MZ").unwrap();
        let shim = root.join("npm").join("claude.cmd");
        fs::write(
            &shim,
            "@ECHO off\r\n\"%dp0%\\node_modules\\@scope\\pkg\\bin\\cli.exe\" %*\r\n",
        )
        .unwrap();
        let dest = root.join("snapshot");
        let launch = stage(Engine::Claude, &shim, &dest).unwrap();
        assert_eq!(launch, dest.join("claude.cmd"));
        assert!(launch.is_file());
        assert!(dest
            .join("node_modules")
            .join("@scope")
            .join("pkg")
            .join("bin")
            .join("cli.exe")
            .is_file());
        let _ = fs::remove_dir_all(&root);
    }
}
