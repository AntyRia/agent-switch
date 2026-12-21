//! Built-in update channel shared by the CLI and the GUI: check the
//! official GitHub releases for a newer version, download and verify the
//! package for this platform, and install it.
//!
//! Check state is cached in `<config_root>/update-check.json`, so a check
//! on every launch costs one tiny file read; the network is only hit when
//! the cache is older than `CACHE_TTL` (and, after a failure, never more
//! often than once per `FAIL_BACKOFF` unless forced).

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::profile_store::config_root;

/// The public repository the updater reads from.
pub const REPO: &str = "AntyRia/agent-switch";
pub const RELEASES_URL: &str = "https://github.com/AntyRia/agent-switch/releases";
const LATEST_WEB_URL: &str = "https://github.com/AntyRia/agent-switch/releases/latest";
const API_URL: &str = "https://api.github.com/repos/AntyRia/agent-switch/releases/latest";
const USER_AGENT: &str = "agent-switch-updater";
const CACHE_FILE: &str = "update-check.json";
/// How long a successful check stays fresh before re-querying the API
/// (unauthenticated GitHub allows 60 req/h per IP; 6 h is a quiet share).
pub const CACHE_TTL: Duration = Duration::from_secs(6 * 3600);
/// After a failed check, non-forced checks wait this long before retrying
/// (a dead network must not add latency to every launch).
const FAIL_BACKOFF: Duration = Duration::from_secs(3600);
/// Whole-operation cap for package downloads.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

/// The kind of package to fetch for this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageKind {
    /// The packaged app (macOS DMG / Windows NSIS installer).
    Gui,
    /// The standalone CLI binary (ZIP).
    Cli,
}

/// One downloadable release asset.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
}

/// One GitHub release — only the fields the updater needs; the API returns
/// many more and serde ignores the rest.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Release {
    pub tag_name: String,
    pub html_url: String,
    pub assets: Vec<Asset>,
}

impl Release {
    /// The version without the leading "v" (e.g. "0.2.4").
    pub fn version(&self) -> &str {
        self.tag_name.trim_start_matches('v')
    }
}

/// The outcome of a version check.
pub enum CheckOutcome {
    /// The latest non-prerelease release is known (fresh fetch or cache).
    Known {
        release: Release,
        /// True when served from the local cache (possibly stale after a
        /// failed network fetch).
        cached: bool,
    },
    /// The API was unreachable and no cached answer exists — callers stay
    /// silent instead of surfacing an error.
    Unavailable,
}

/// The running binary's version (all three crates bump in lockstep).
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// True when `latest_tag` (e.g. "v0.2.4") is strictly newer than the
/// running version.
pub fn is_newer(latest_tag: &str) -> bool {
    compare_versions(latest_tag, current_version()) == std::cmp::Ordering::Greater
}

/// Compare two dotted versions; a "v" prefix is tolerated. A pre-release
/// suffix (0.2.4-rc.1) sorts BEFORE the plain release 0.2.4.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    fn parse(v: &str) -> (u64, u64, u64, Option<&str>) {
        let v = v.trim().trim_start_matches('v');
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (v, None),
        };
        let mut parts = core.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
        (
            parts.next().unwrap_or(0),
            parts.next().unwrap_or(0),
            parts.next().unwrap_or(0),
            pre,
        )
    }
    let pa = parse(a);
    let pb = parse(b);
    pa.0.cmp(&pb.0)
        .then_with(|| pa.1.cmp(&pb.1))
        .then_with(|| pa.2.cmp(&pb.2))
        .then_with(|| match (pa.3, pb.3) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(_), None) => std::cmp::Ordering::Less,
            (Some(x), Some(y)) => x.cmp(y),
        })
}

/// Check for a newer official release.
///
/// `force` bypasses both the freshness cache and the failure backoff (the
/// "check now" button and the `update` command). `timeout` caps the
/// network call. This function never panics: unreachable API without a
/// cache yields `Unavailable`.
pub fn check(force: bool, timeout: Duration) -> CheckOutcome {
    let mut cache = load_cache_at(&cache_path());
    if !force {
        // Fresh cache: answer without any network.
        if let (Some(rel), Some(ts)) = (&cache.release, cache.fetched_at) {
            if elapsed_since(ts).map(|d| d < CACHE_TTL).unwrap_or(false) {
                return CheckOutcome::Known {
                    release: rel.clone(),
                    cached: true,
                };
            }
        }
        // Recent failure: stay on the (stale) cache or stay silent.
        if let Some(ts) = cache.failed_at {
            if elapsed_since(ts).map(|d| d < FAIL_BACKOFF).unwrap_or(false) {
                return match cache.release.take() {
                    Some(r) => CheckOutcome::Known {
                        release: r,
                        cached: true,
                    },
                    None => CheckOutcome::Unavailable,
                };
            }
        }
    }
    match fetch_latest(timeout) {
        Ok(release) => {
            cache.release = Some(release.clone());
            cache.fetched_at = Some(now_unix());
            cache.failed_at = None;
            store_cache_at(&cache_path(), &cache);
            CheckOutcome::Known {
                release,
                cached: false,
            }
        }
        Err(_) => {
            cache.failed_at = Some(now_unix());
            store_cache_at(&cache_path(), &cache);
            match cache.release {
                Some(r) => CheckOutcome::Known {
                    release: r,
                    cached: true,
                },
                None => CheckOutcome::Unavailable,
            }
        }
    }
}

/// The last known release from the local cache, if any — no network, no
/// freshness gate. The new-version notice is served from this so a command
/// never stalls on it; a stale notice self-corrects (`is_newer` compares
/// against the CURRENT version, which changes on update).
pub fn cached_release() -> Option<Release> {
    load_cache_at(&cache_path()).release
}

/// The package asset for THIS machine, if the release ships one.
pub fn asset_for(release: &Release, kind: PackageKind) -> Option<Asset> {
    let v = release.version();
    let name = match (kind, std::env::consts::OS) {
        (PackageKind::Gui, "macos") => match std::env::consts::ARCH {
            "aarch64" => format!("Agent.Switch_{v}_aarch64.dmg"),
            _ => format!("Agent.Switch_{v}_x64.dmg"),
        },
        (PackageKind::Gui, "windows") => format!("Agent.Switch_{v}_x64-setup.exe"),
        (PackageKind::Cli, "macos") => match std::env::consts::ARCH {
            "aarch64" => format!("agent-switch-{v}-aarch64-apple-darwin.zip"),
            _ => format!("agent-switch-{v}-x86_64-apple-darwin.zip"),
        },
        (PackageKind::Cli, "windows") => format!("agent-switch-{v}-x86_64-pc-windows-msvc.zip"),
        (PackageKind::Cli, "linux") => match std::env::consts::ARCH {
            "aarch64" => format!("agent-switch-{v}-aarch64-unknown-linux-gnu.zip"),
            _ => format!("agent-switch-{v}-x86_64-unknown-linux-gnu.zip"),
        },
        // No packaged build for this combination (e.g. the GUI on Linux).
        _ => return None,
    };
    release.assets.iter().find(|a| a.name == name).cloned()
}

/// Stream `url` to `dest`, calling `progress(done_bytes, total_bytes)`
/// (total 0 when the server sent no Content-Length). Returns the bytes
/// written.
pub fn download(url: &str, dest: &Path, mut progress: impl FnMut(u64, u64)) -> Result<u64> {
    let mut file = fs::File::create(dest)?;
    let resp = client_for(url)
        .get(url)
        .timeout(DOWNLOAD_TIMEOUT)
        .set("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| Error::Other(download_error(&e, url)))?;
    let total = resp
        .header("content-length")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let mut reader = resp.into_reader();
    let mut buf = [0u8; 64 * 1024];
    let mut done: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| Error::Other(format!(
                "the download was interrupted: {e} — you can also fetch it manually from {RELEASES_URL}"
            )))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        done += n as u64;
        progress(done, total);
    }
    Ok(done)
}

/// The HTTP client for a request. Release traffic goes through a proxy when
/// one is configured (see [`crate::http::proxy_for`] for the resolution
/// order), but loopback and `NO_PROXY` hosts always connect directly — the
/// update e2e test downloads from 127.0.0.1 and must not be routed through a
/// proxy.
fn client_for(url: &str) -> ureq::Agent {
    crate::http::agent_for(url)
}

/// A clear, actionable message for a failed release download: states whether a
/// proxy was in use, and always points at the release page for a manual
/// download.
fn download_error(e: &ureq::Error, url: &str) -> String {
    let proxy = crate::http::proxy_for(url);
    let mut msg = if matches!(e, ureq::Error::Transport(_)) {
        match &proxy {
            Some(p) => format!(
                "Could not download the update — the connection failed while using the proxy {p}."
            ),
            None => "Could not download the update — the connection to GitHub timed out or was \
                     refused."
                .to_string(),
        }
    } else {
        format!("The download failed: {e}.")
    };
    msg.push_str(match &proxy {
        Some(_) => " Make sure that proxy can reach GitHub, or download the package manually from ",
        None => {
            " If your network needs a proxy to reach GitHub, set one in Settings (or \
                 HTTPS_PROXY, or your proxy tool's \"System Proxy\" on Windows) and retry; \
                 otherwise download the package manually from "
        }
    });
    msg.push_str(RELEASES_URL);
    msg
}

/// The SHA-256 of a file, lowercase hex.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex_encode(&h.finalize()))
}

/// Parse `<64-hex>  <file>` lines (any whitespace run between the two).
pub fn parse_sums(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let (digest, name) = line.split_once(char::is_whitespace)?;
            let digest = digest.trim();
            if digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()) {
                Some((
                    digest.to_ascii_lowercase(),
                    name.trim().trim_start_matches('*').to_string(),
                ))
            } else {
                None
            }
        })
        .collect()
}

/// Verify `file` against the release's SHA256SUMS.txt when it lists
/// `asset_name`: Ok(Some(digest)) = verified, Ok(None) = the release ships
/// no checksum for this asset (verification not possible), Err = mismatch
/// or a broken checksum file.
pub fn verify_against_sums(
    release: &Release,
    asset_name: &str,
    file: &Path,
) -> Result<Option<String>> {
    let Some(sums_asset) = release.assets.iter().find(|a| a.name == "SHA256SUMS.txt") else {
        return Ok(None);
    };
    let tmp = file.with_extension("sums.tmp");
    download(&sums_asset.browser_download_url, &tmp, |_, _| {})?;
    let text = fs::read_to_string(&tmp)?;
    let _ = fs::remove_file(&tmp);
    // parse_sums yields (digest, name) pairs.
    let Some(expected) = parse_sums(&text)
        .into_iter()
        .find(|(_, name)| name == asset_name)
        .map(|(digest, _)| digest)
    else {
        return Ok(None);
    };
    let actual = sha256_file(file)?;
    if !actual.eq_ignore_ascii_case(&expected) {
        return Err(Error::Other(format!(
            "checksum mismatch for {asset_name}: expected {expected}, got {actual}"
        )));
    }
    Ok(Some(actual))
}

/// Fail-closed wrapper around [`verify_against_sums`]: refuses to proceed
/// when the release ships no SHA-256 checksum for `asset_name`, unless
/// `AGENT_SWITCH_ALLOW_UNVERIFIED_UPDATE=1` is explicitly set.
pub fn verify_against_sums_strict(
    release: &Release,
    asset_name: &str,
    file: &Path,
) -> Result<String> {
    match verify_against_sums(release, asset_name, file)? {
        Some(digest) => Ok(digest),
        None => {
            if std::env::var("AGENT_SWITCH_ALLOW_UNVERIFIED_UPDATE")
                .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            {
                Ok(sha256_file(file)?)
            } else {
                Err(Error::Other(format!(
                    "release {} does not publish a SHA-256 checksum for {asset_name}; refusing unverified install (set AGENT_SWITCH_ALLOW_UNVERIFIED_UPDATE=1 to override)",
                    release.tag_name
                )))
            }
        }
    }
}

/// Extract the CLI binary from a release ZIP to `dest` (the binary may sit
/// at the zip root or in a top-level folder).
pub fn extract_cli_binary(zip_path: &Path, dest: &Path) -> Result<()> {
    let wanted = if cfg!(windows) {
        "agent-switch.exe"
    } else {
        "agent-switch"
    };
    if extract_named(zip_path, wanted, dest)? {
        Ok(())
    } else {
        Err(Error::Other(format!(
            "binary '{wanted}' not found in {}",
            zip_path.display()
        )))
    }
}

/// The short-alias CLI binary shipped next to the main one (`ags`).
pub fn cli_alias_name() -> &'static str {
    if cfg!(windows) {
        "ags.exe"
    } else {
        "ags"
    }
}

/// Like [`extract_cli_binary`] for the alias; `Ok(false)` when the zip
/// ships none (a release older than the alias).
pub fn extract_cli_alias(zip_path: &Path, dest: &Path) -> Result<bool> {
    extract_named(zip_path, cli_alias_name(), dest)
}

/// The main CLI binary's file name for this platform.
pub fn main_binary_name() -> &'static str {
    if cfg!(windows) {
        "agent-switch.exe"
    } else {
        "agent-switch"
    }
}

/// Install the CLI binaries from a release ZIP into the directory that
/// holds `current`: the main slot always, the alias slot when the package
/// carries one (a pre-alias release does not). Each entry goes to its OWN
/// slot — the zip's main binary refreshes agent-switch(.exe), its alias
/// binary refreshes ags(.exe) — so an update invoked through the alias
/// still refreshes the long name, and neither entry can collide on the
/// same ".old" rename (v0.4.23's `ags update` aimed the main entry at the
/// alias file and died with "access denied", leaving the long name stale).
/// The new bytes are staged as "<entry>.new" next to each slot, keeping the
/// replacing rename in-directory. Returns whether the alias slot was
/// installed (false = the package carries no alias).
pub fn install_pair(zip_path: &Path, current: &Path) -> Result<bool> {
    let dir = current
        .parent()
        .ok_or_else(|| Error::Other("the current binary has no directory".into()))?;
    let install = |slot: &Path, entry: &str| -> Result<bool> {
        let staged = dir.join(format!("{entry}.new"));
        if !extract_named(zip_path, entry, &staged)? {
            // The package carries no such entry — leave this slot alone.
            return Ok(false);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))?;
        }
        replace_binary(slot, &staged)?;
        Ok(true)
    };
    install(&dir.join(main_binary_name()), main_binary_name())?;
    let alias = cli_alias_name();
    install(&dir.join(alias), alias)
}

/// Extract one named binary from a release ZIP (root or one folder deep);
/// `Ok(false)` when the archive carries no such file.
fn extract_named(zip_path: &Path, wanted: &str, dest: &Path) -> Result<bool> {
    let file = fs::File::open(zip_path)?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| Error::Other(format!("zip open failed: {e}")))?;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| Error::Other(format!("zip read failed: {e}")))?;
        let name = entry.name();
        let stem = name.rsplit('/').next().unwrap_or(name);
        if entry.is_file() && stem == wanted {
            let mut out = fs::File::create(dest)?;
            std::io::copy(&mut entry, &mut out)?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Atomically replace `current` (the running binary's path) with `new_bin`.
/// A running Windows exe cannot be deleted in place, so it is renamed
/// aside first (the process keeps its open handle) and the leftover is
/// removed by the next launch via [`remove_stale_old`].
pub fn replace_binary(current: &Path, new_bin: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        let old = with_suffix(current, "old");
        let moved_old = if current.exists() {
            fs::rename(current, &old)?;
            true
        } else {
            false
        };
        if let Err(e) = fs::rename(new_bin, current) {
            // Roll back so the user is never left without a binary.
            if moved_old {
                let _ = fs::rename(&old, current);
            }
            return Err(e.into());
        }
        // May fail while this process still runs; retried at next start.
        let _ = fs::remove_file(&old);
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        fs::rename(new_bin, current)?;
        Ok(())
    }
}

/// Remove a leftover "<binary>.old" from a previous Windows self-update.
/// Best-effort: called at every CLI start. The alias binary updated
/// alongside the main one leaves its own leftover — cleaned the same way.
pub fn remove_stale_old(current: &Path) {
    let _ = fs::remove_file(with_suffix(current, "old"));
    if let Some(dir) = current.parent() {
        let alias = dir.join(cli_alias_name());
        let _ = fs::remove_file(with_suffix(&alias, "old"));
    }
}

/// The .app bundle for an executable path (None outside a packaged
/// bundle, e.g. a dev build).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn macos_bundle_from(exe: &Path) -> Option<PathBuf> {
    // exe = <bundle>/Contents/MacOS/<binary> — three levels up reach the
    // .app; two only reach Contents.
    let bundle = exe.parent()?.parent()?.parent()?;
    matches!(bundle.extension().and_then(|e| e.to_str()), Some("app")).then(|| bundle.to_path_buf())
}

/// The .app bundle of the running GUI (None outside a packaged bundle,
/// e.g. a dev build).
#[cfg(target_os = "macos")]
pub fn macos_bundle() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| macos_bundle_from(&exe))
}

/// Write the detached macOS self-update script and spawn it (fire and
/// forget — it survives the app's exit). Returns the script path.
///
/// The script waits for `app_pid` to exit, refuses to run while another
/// instance of the app is alive, then mounts the DMG, replaces the bundle
/// (rm + ditto), strips the quarantine xattr and relaunches the app.
#[cfg(target_os = "macos")]
fn sh_quote(s: &str) -> String {
    s.replace('\'', "'\\''")
}

#[cfg(target_os = "macos")]
pub fn spawn_macos_updater(app_pid: u32, bundle: &Path, dmg: &Path) -> Result<PathBuf> {
    let script =
        std::env::temp_dir().join(format!("agent-switch-update-{}.sh", uuid::Uuid::new_v4()));
    let app_name = bundle
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Agent Switch.app");
    // Single-quote every interpolated path to eliminate shell injection, register
    // `trap cleanup EXIT`, and stage-then-swap so a failed copy never deletes the app.
    let text = format!(
        r###"#!/bin/sh
# Agent Switch self-updater — runs detached after the app exits.
APP='{app}'
DMG='{dmg}'
APP_NAME='{app_name}'
SCRIPT='{script}'
STAGED="${{APP}}.new.$$"
BACKUP="${{APP}}.bak.$$"
MOUNT=""
cleanup() {{
  [ -n "$MOUNT" ] && hdiutil detach "$MOUNT" -quiet 2>/dev/null
  rm -rf "$STAGED" "$BACKUP" "$DMG" "$SCRIPT" 2>/dev/null
}}
trap cleanup EXIT
# 1. Wait for the app process to exit (up to 2 minutes).
i=0
while [ "$i" -lt 240 ]; do
  if ! kill -0 {pid} 2>/dev/null; then break; fi
  i=$((i+1))
  sleep 0.5
done
kill -0 {pid} 2>/dev/null && exit 1
# 2. Refuse while another instance of this app is still running.
pgrep -f "$APP_NAME/Contents/MacOS" >/dev/null 2>&1 && exit 1
# 3. Mount the DMG, copy to a staging bundle first, then swap atomically.
MOUNT=$(hdiutil attach -nobrowse -noautoopen "$DMG" | awk -F'\t' '/\/Volumes\// {{print $NF; exit}}')
[ -n "$MOUNT" ] || exit 1
[ -d "$MOUNT/$APP_NAME" ] || exit 1
ditto "$MOUNT/$APP_NAME" "$STAGED" || exit 1
xattr -dr com.apple.quarantine "$STAGED" 2>/dev/null
mv "$APP" "$BACKUP" || exit 1
if ! mv "$STAGED" "$APP"; then
  mv "$BACKUP" "$APP" 2>/dev/null
  exit 1
fi
rm -rf "$BACKUP"
open "$APP"
"###,
        app = sh_quote(&bundle.to_string_lossy()),
        dmg = sh_quote(&dmg.to_string_lossy()),
        app_name = sh_quote(app_name),
        script = sh_quote(&script.to_string_lossy()),
        pid = app_pid,
    );
    fs::write(&script, text)?;
    let _ = std::process::Command::new("/bin/sh")
        .arg(&script)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(script)
}

/// Spawn a detached hidden `cmd` that waits 3 s (for the app to exit), runs
/// the NSIS installer, and cleans up the temporary download directory.
#[cfg(windows)]
pub fn spawn_windows_installer(exe: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let dir = exe
        .parent()
        .ok_or_else(|| Error::Other("installer path has no parent".into()))?;
    let name = exe
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Error::Other("installer path has no file name".into()))?;
    // Guard against cmd metacharacters in asset file names.
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' '))
    {
        return Err(Error::Other(format!("unsafe installer file name: {name}")));
    }
    let script = dir.join("agent-switch-update.cmd");
    // Wait for GUI exit, run installer waiting for completion, then delete temp files.
    let text = format!(
        "@echo off\r\nping -n 4 127.0.0.1 >nul\r\nstart \"\" /wait \"%~dp0{name}\"\r\nrd /s /q \"%~dp0\" >nul 2>&1\r\n"
    );
    fs::write(&script, text)?;
    let script_arg = script.to_string_lossy().into_owned();
    std::process::Command::new("cmd.exe")
        .args(["/C", script_arg.as_str()])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("agent-switch");
    path.with_file_name(format!("{name}.{suffix}"))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|b| [HEX[(*b >> 4) as usize], HEX[(b & 0xf) as usize]])
        .map(char::from)
        .collect()
}

fn fetch_latest(timeout: Duration) -> Result<Release> {
    match fetch_latest_via_api(timeout) {
        Ok(release) => Ok(release),
        Err(api_err) => {
            // Shared proxy / NAT exit IPs frequently exhaust GitHub's 60 req/h
            // unauthenticated REST API quota (HTTP 403). Fall back to GitHub's
            // web redirect (`releases/latest` -> `releases/tag/<tag>`) and the
            // release's `SHA256SUMS.txt`, neither of which hits api.github.com.
            fetch_latest_via_web(timeout).or(Err(api_err))
        }
    }
}

fn fetch_latest_via_api(timeout: Duration) -> Result<Release> {
    let mut req = client_for(API_URL)
        .get(API_URL)
        .timeout(timeout)
        .set("User-Agent", USER_AGENT);
    if let Some(token) = std::env::var("GITHUB_TOKEN")
        .ok()
        .or_else(|| std::env::var("GH_TOKEN").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        req = req.set("Authorization", &format!("Bearer {token}"));
    }
    let text = req
        .call()
        .map_err(|e| Error::Other(format!("release check failed: {e}")))?
        .into_string()
        .map_err(|e| Error::Other(format!("release check failed: {e}")))?;
    serde_json::from_str(&text).map_err(|e| Error::Other(format!("release check failed: {e}")))
}

fn fetch_latest_via_web(timeout: Duration) -> Result<Release> {
    let resp = client_for(LATEST_WEB_URL)
        .head(LATEST_WEB_URL)
        .timeout(timeout)
        .set("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| Error::Other(format!("web release check failed: {e}")))?;
    let tag = parse_tag_from_release_url(resp.get_url())
        .ok_or_else(|| Error::Other(format!("unexpected redirect URL: {}", resp.get_url())))?;
    let sums_url = format!("{RELEASES_URL}/download/{tag}/SHA256SUMS.txt");
    let sums_text = client_for(&sums_url)
        .get(&sums_url)
        .timeout(timeout)
        .set("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| Error::Other(format!("failed to fetch SHA256SUMS.txt: {e}")))?
        .into_string()
        .map_err(|e| Error::Other(format!("failed to read SHA256SUMS.txt: {e}")))?;
    release_from_sums(&tag, &sums_text)
        .ok_or_else(|| Error::Other(format!("empty SHA256SUMS.txt for {tag}")))
}

fn parse_tag_from_release_url(url: &str) -> Option<String> {
    let clean = url.split(['?', '#']).next()?.trim_end_matches('/');
    let (_, tag) = clean.rsplit_once("/releases/tag/")?;
    if tag.is_empty() || tag.contains('/') {
        return None;
    }
    Some(tag.to_string())
}

fn release_from_sums(tag: &str, sums_text: &str) -> Option<Release> {
    let entries = parse_sums(sums_text);
    if entries.is_empty() {
        return None;
    }
    let mut assets: Vec<Asset> = entries
        .into_iter()
        .map(|(_, name)| Asset {
            browser_download_url: format!("{RELEASES_URL}/download/{tag}/{name}"),
            name,
        })
        .collect();
    if !assets.iter().any(|a| a.name == "SHA256SUMS.txt") {
        assets.push(Asset {
            name: "SHA256SUMS.txt".to_string(),
            browser_download_url: format!("{RELEASES_URL}/download/{tag}/SHA256SUMS.txt"),
        });
    }
    Some(Release {
        tag_name: tag.to_string(),
        html_url: format!("{RELEASES_URL}/tag/{tag}"),
        assets,
    })
}

fn cache_path() -> PathBuf {
    config_root().join(CACHE_FILE)
}

fn load_cache_at(path: &Path) -> CacheFile {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn store_cache_at(path: &Path, c: &CacheFile) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, serde_json::to_string(c).unwrap_or_default());
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn elapsed_since(ts: u64) -> Option<Duration> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH + Duration::from_secs(ts))
        .ok()
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CacheFile {
    /// Unix seconds of the last successful fetch (None = never).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fetched_at: Option<u64>,
    /// Unix seconds of the last failed fetch (retry backoff).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed_at: Option<u64>,
    /// The release from the last successful fetch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    release: Option<Release>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, assets: &[&str]) -> Release {
        Release {
            tag_name: tag.to_string(),
            html_url: format!("{RELEASES_URL}/{tag}"),
            assets: assets
                .iter()
                .map(|a| Asset {
                    name: a.to_string(),
                    browser_download_url: format!("https://example.invalid/{a}"),
                })
                .collect(),
        }
    }

    #[test]
    fn macos_bundle_from_reaches_the_app_three_levels_up() {
        // <bundle>/Contents/MacOS/<binary> — two levels up only reach
        // Contents, and the update flow rejected every packaged build.
        let exe = Path::new("/Applications/Agent Switch.app/Contents/MacOS/agent_switch_desktop");
        assert_eq!(
            macos_bundle_from(exe).as_deref(),
            Some(Path::new("/Applications/Agent Switch.app"))
        );
        // Same layout from a mounted DMG volume.
        let exe = Path::new(
            "/Volumes/Agent Switch 0.2.3/Agent Switch.app/Contents/MacOS/agent_switch_desktop",
        );
        assert_eq!(
            macos_bundle_from(exe).as_deref(),
            Some(Path::new("/Volumes/Agent Switch 0.2.3/Agent Switch.app"))
        );
        // Not inside a .app (dev build / bare binary).
        assert_eq!(
            macos_bundle_from(Path::new("/tmp/agent_switch_desktop")).as_deref(),
            None
        );
        assert_eq!(
            macos_bundle_from(Path::new("/tmp/Contents/MacOS/agent_switch_desktop")).as_deref(),
            None
        );
    }

    const MACOS_V023: &[&str] = &[
        "agent-switch-0.2.3-aarch64-apple-darwin.zip",
        "agent-switch-0.2.3-x86_64-apple-darwin.zip",
        "Agent.Switch_0.2.3_aarch64.dmg",
        "Agent.Switch_0.2.3_x64.dmg",
        "SHA256SUMS.txt",
    ];
    const WIN_V023: &[&str] = &[
        "agent-switch-0.2.3-x86_64-pc-windows-msvc.zip",
        "Agent.Switch_0.2.3_x64-setup.exe",
        "Agent.Switch.Setup.0.2.3.x64.msi",
    ];

    #[test]
    fn version_comparison() {
        use std::cmp::Ordering::*;
        assert_eq!(compare_versions("v0.2.4", "0.2.3"), Greater);
        assert_eq!(compare_versions("0.2.3", "0.2.3"), Equal);
        assert_eq!(compare_versions("0.2.3", "v0.2.4"), Less);
        assert_eq!(compare_versions("0.10.0", "0.9.9"), Greater);
        assert_eq!(compare_versions("1.0.0", "0.99.99"), Greater);
        // Pre-release sorts before its release.
        assert_eq!(compare_versions("0.2.4-rc.1", "0.2.4"), Less);
        assert_eq!(compare_versions("0.2.4", "0.2.4-rc.1"), Greater);
        assert_eq!(compare_versions("0.2.4-rc.1", "0.2.4-rc.2"), Less);
        // Malformed parts fall back to 0, never panic.
        assert_eq!(compare_versions("0.x.3", "0.0.3"), Equal);
        assert_eq!(compare_versions("", ""), Equal);
    }

    #[test]
    fn is_newer_tracks_running_version() {
        let cur = current_version();
        assert!(!is_newer(&format!("v{cur}")));
        // Bumping the last component always yields "newer".
        let parts: Vec<&str> = cur.split('.').collect();
        let last: u64 = parts.last().unwrap().parse().unwrap_or(0);
        let newer = format!("v{}.{}.{}", parts[0], parts[1], last + 1);
        assert!(is_newer(&newer));
    }

    #[test]
    fn asset_selection_matches_platform() {
        let r = release("v0.2.3", MACOS_V023);
        let name = |a: &Asset| a.name.clone();
        match std::env::consts::OS {
            "macos" => {
                let gui = asset_for(&r, PackageKind::Gui).expect("macos gui asset");
                assert!(gui.name.ends_with(".dmg"));
                let cli = asset_for(&r, PackageKind::Cli).expect("macos cli asset");
                assert!(cli.name.ends_with(".zip"));
                assert!(cli.name.contains("-apple-darwin"));
            }
            "windows" => {
                // The macOS release has no Windows assets.
                assert!(asset_for(&r, PackageKind::Gui).is_none());
                assert!(asset_for(&r, PackageKind::Cli).is_none());
            }
            _ => {}
        }
        let w = release("v0.2.3", WIN_V023);
        if std::env::consts::OS == "windows" {
            let gui = asset_for(&w, PackageKind::Gui).expect("windows gui asset");
            assert!(gui.name.ends_with("_x64-setup.exe"));
            let cli = asset_for(&w, PackageKind::Cli).expect("windows cli asset");
            assert!(name(&cli) == "agent-switch-0.2.3-x86_64-pc-windows-msvc.zip");
        }
        // A release without this platform's package yields None.
        assert!(asset_for(&w, PackageKind::Gui)
            .filter(|a| a.name.ends_with(".dmg"))
            .is_none());
    }

    #[test]
    fn sums_parsing() {
        let text = "6912fd72149ba451acb25aa4ef231b2389720e8f1f69514ef50ca04a6ba9c93a  Agent.Switch_0.2.3_aarch64.dmg\n\
                    1dd0e13e91f0a6307ee4a5e96304f49435333ecb27585bad3f2e80df741cc5b5  agent-switch-0.2.3-aarch64-apple-darwin.zip\n\
                    not-a-checksum  some-file\n\
                    \n";
        let sums = parse_sums(text);
        assert_eq!(sums.len(), 2);
        assert_eq!(sums[0].1, "Agent.Switch_0.2.3_aarch64.dmg");
        assert_eq!(
            sums[1].0,
            "1dd0e13e91f0a6307ee4a5e96304f49435333ecb27585bad3f2e80df741cc5b5"
        );
        // Binary-mode '*' prefix is stripped cleanly.
        let bin = parse_sums(
            "6912fd72149ba451acb25aa4ef231b2389720e8f1f69514ef50ca04a6ba9c93a *Agent.Switch_0.5.0_x64-setup.exe\n",
        );
        assert_eq!(bin.len(), 1);
        assert_eq!(bin[0].1, "Agent.Switch_0.5.0_x64-setup.exe");
    }

    #[test]
    fn parse_tag_from_release_url_extracts_tag() {
        assert_eq!(
            parse_tag_from_release_url("https://github.com/AntyRia/agent-switch/releases/tag/v0.5.0"),
            Some("v0.5.0".to_string())
        );
        assert_eq!(
            parse_tag_from_release_url(
                "https://github.com/AntyRia/agent-switch/releases/tag/v0.5.0/?foo=bar#top"
            ),
            Some("v0.5.0".to_string())
        );
        assert_eq!(
            parse_tag_from_release_url("https://github.com/AntyRia/agent-switch/releases"),
            None
        );
        assert_eq!(
            parse_tag_from_release_url("https://github.com/AntyRia/agent-switch/releases/tag/"),
            None
        );
    }

    #[test]
    fn release_from_sums_builds_assets_and_sums_entry() {
        let text = concat!(
            "fd7f96123479b5a61257d8f3fe3b5c6d679e07479e8ca01d28fa99473cd2e828  Agent.Switch_0.5.0_x64-setup.exe\n",
            "e4afc436de7547fe64376aaace6f17905d0530f0f451840e329e5e7e584b41fc  agent-switch-0.5.0-x86_64-pc-windows-msvc.zip\n",
        );
        let rel = release_from_sums("v0.5.0", text).expect("release");
        assert_eq!(rel.tag_name, "v0.5.0");
        assert_eq!(rel.html_url, format!("{RELEASES_URL}/tag/v0.5.0"));
        assert_eq!(rel.assets.len(), 3);
        assert_eq!(
            rel.assets[0].browser_download_url,
            format!("{RELEASES_URL}/download/v0.5.0/Agent.Switch_0.5.0_x64-setup.exe")
        );
        assert!(rel.assets.iter().any(|a| a.name == "SHA256SUMS.txt"));
        assert!(release_from_sums("v0.5.0", "").is_none());
    }

    #[test]
    fn sha256_of_known_bytes() {
        let dir = std::env::temp_dir().join(format!(
            "as-update-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.bin");
        fs::write(&f, b"abc").unwrap();
        // SHA-256("abc") is a well-known vector.
        assert_eq!(
            sha256_file(&f).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// A two-entry package zip (stored, no compression dependency), or —
    /// when `alias` is None — the main entry only (a pre-alias release).
    fn pair_zip(dir: &Path, name: &str, main: &[u8], alias: Option<&[u8]>) -> PathBuf {
        let zip_path = dir.join(name);
        let file = fs::File::create(&zip_path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file(main_binary_name().to_string(), opts)
            .unwrap();
        zip.write_all(main).unwrap();
        if let Some(alias_bytes) = alias {
            zip.start_file(cli_alias_name().to_string(), opts).unwrap();
            zip.write_all(alias_bytes).unwrap();
        }
        zip.finish().unwrap();
        zip_path
    }

    #[test]
    fn install_pair_fills_both_slots_from_either_entry_point() {
        let dir = std::env::temp_dir().join(format!(
            "as-install-pair-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&dir).unwrap();
        let zip_path = pair_zip(&dir, "pair.zip", b"NEW-MAIN", Some(b"NEW-ALIAS"));

        // Long-name install: current is the main slot.
        let current = dir.join(main_binary_name());
        fs::write(&current, b"OLD-MAIN").unwrap();
        let alias = dir.join(cli_alias_name());
        fs::write(&alias, b"OLD-ALIAS").unwrap();
        assert!(install_pair(&zip_path, &current).unwrap());
        assert_eq!(fs::read(&current).unwrap(), b"NEW-MAIN");
        assert_eq!(fs::read(&alias).unwrap(), b"NEW-ALIAS");

        // The alias path (v0.4.23's failure): current IS the alias slot —
        // the main entry must still land on the long-named binary instead
        // of colliding on the alias's ".old" rename.
        let dir2 = dir.join("via-alias");
        fs::create_dir_all(&dir2).unwrap();
        let alias2 = dir2.join(cli_alias_name());
        fs::write(&alias2, b"OLD-ALIAS").unwrap();
        let main2 = dir2.join(main_binary_name());
        fs::write(&main2, b"OLD-MAIN").unwrap();
        assert!(install_pair(&zip_path, &alias2).unwrap());
        assert_eq!(fs::read(&alias2).unwrap(), b"NEW-ALIAS");
        assert_eq!(fs::read(&main2).unwrap(), b"NEW-MAIN");

        // A pre-alias package carries no ags entry: the main slot still
        // updates and the alias reports as not installed.
        let zip_no_alias = pair_zip(&dir, "noalias.zip", b"MAIN-ONLY", None);
        let dir3 = dir.join("noalias");
        fs::create_dir_all(&dir3).unwrap();
        let current3 = dir3.join(main_binary_name());
        fs::write(&current3, b"OLD-MAIN").unwrap();
        assert!(!install_pair(&zip_no_alias, &current3).unwrap());
        assert_eq!(fs::read(&current3).unwrap(), b"MAIN-ONLY");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "as-update-cache-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let path = dir.join(CACHE_FILE);
        let c = CacheFile {
            fetched_at: Some(now_unix()),
            failed_at: None,
            release: Some(release("v0.2.4", &["SHA256SUMS.txt"])),
        };
        store_cache_at(&path, &c);
        let back = load_cache_at(&path);
        assert_eq!(back.release.as_ref().unwrap().version(), "0.2.4");
        assert!(back.fetched_at.is_some());
        assert!(back.failed_at.is_none());
        // A corrupt cache file reads as empty, never errors.
        fs::write(&path, "not json").unwrap();
        assert!(load_cache_at(&path).release.is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
