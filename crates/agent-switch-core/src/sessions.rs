//! Session history across the per-profile isolated homes.
//!
//! Claude Code stores transcripts under `<home>/projects/<project-slug>/*.jsonl`;
//! Codex stores rollouts under `<home>/sessions/YYYY/MM/DD/rollout-*.jsonl`.
//! Both are plain JSON lines. The parsing here is deliberately tolerant:
//! an unknown shape still yields a session row (id from the file name,
//! mtime for ordering) with best-effort cwd/preview fields.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
#[cfg(test)]
use std::time::Duration;
use std::time::SystemTime;

use crate::engine::Engine;
use crate::error::{Error, Result};
use crate::profile_store::ProfileStore;

/// One resumable conversation found in a profile's isolated home.
#[derive(Clone)]
pub struct Session {
    /// Session id (Claude transcript uuid / Codex session_meta id; falls
    /// back to the file name).
    pub session_id: String,
    /// Profile (home dir) the session belongs to.
    pub profile_id: String,
    /// The isolated home dir that actually contains the transcript
    /// (`<pool-root>/<home>`). Normally the profile's current home — but a
    /// transcript still sitting in the 0.4.9 `runtime/` leftover root (a
    /// home a running session kept locked) or in a pre-0.4.10 dir name
    /// lives in a DIFFERENT dir: resuming must launch there, or the CLI
    /// would not find the conversation.
    pub home: PathBuf,
    pub engine: Engine,
    /// Working directory the session was run in (best effort).
    pub cwd: Option<String>,
    /// First user message, flattened and truncated (best effort).
    pub preview: String,
    /// CLI version that wrote this transcript (`version` in Claude JSONL,
    /// `payload.cli_version` in Codex rollouts). Used to resume a session on
    /// the CLI snapshot it was created with; None for very old transcripts.
    pub cli_version: Option<String>,
    /// Last activity (file mtime).
    pub modified: SystemTime,
}

impl Session {
    /// CLI arguments that resume this session inside its home + cwd:
    /// Claude → `claude --resume <id>`, Codex → `codex resume <id>`.
    pub fn resume_args(&self) -> Vec<String> {
        match self.engine {
            Engine::Claude => vec!["--resume".to_string(), self.session_id.clone()],
            Engine::Codex => vec!["resume".to_string(), self.session_id.clone()],
        }
    }
}

/// How many head lines of a transcript are inspected for metadata.
const MAX_LINES: usize = 400;
/// Preview length cap (chars).
const PREVIEW_CAP: usize = 120;

/// Below this many transcripts the per-file work is so small that spawning
/// threads costs more than it saves, so we parse serially.
const PARALLEL_PARSE_MIN: usize = 8;

/// Stable discriminator for de-duplication keys.
fn engine_key(engine: Engine) -> u8 {
    if engine == Engine::Claude {
        0
    } else {
        1
    }
}

/// All sessions across every per-profile home (`rt/<home>`), newest first.
///
/// Each transcript's head is parsed independently and the final order is by
/// mtime (order-independent), so for larger pools the reads run on a bounded
/// set of scoped threads — one worker per core, each handling a slice of the
/// files. This is the hot path behind the Sessions page's 4 s poll.
struct CachedSessionEntry {
    mtime: SystemTime,
    size: u64,
    session: Option<Session>,
}

fn session_cache() -> &'static Mutex<HashMap<PathBuf, CachedSessionEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedSessionEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn list_sessions(store: &ProfileStore) -> Result<Vec<Session>> {
    let entries = session_file_entries(store)?;
    let live_paths: HashSet<PathBuf> = entries.iter().map(|(p, _, _, _)| p.clone()).collect();
    let mut out: Vec<Session> = if entries.len() <= PARALLEL_PARSE_MIN {
        entries
            .into_iter()
            .filter_map(|(path, engine, profile_id, home)| {
                session_from_file(&path, engine, &profile_id, &home)
            })
            .collect()
    } else {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .min(entries.len());
        let per_worker = (entries.len() + workers - 1) / workers;
        std::thread::scope(|s| {
            let mut handles = Vec::new();
            for chunk in entries.chunks(per_worker) {
                let chunk = chunk.to_vec();
                handles.push(s.spawn(move || {
                    chunk
                        .into_iter()
                        .filter_map(|(path, engine, profile_id, home)| {
                            session_from_file(&path, engine, &profile_id, &home)
                        })
                        .collect::<Vec<_>>()
                }));
            }
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap_or_default())
                .collect()
        })
    };
    // Evict stale entries for deleted transcript files so cache stays bounded.
    if let Ok(mut cache) = session_cache().lock() {
        if cache.len() > live_paths.len().saturating_add(64) {
            cache.retain(|k, _| live_paths.contains(k));
        }
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified));
    // Codex writes a NEW rollout file on every resume but keeps the SAME
    // session id (`session_meta.payload.id`) and copies the full history into
    // the new file. Listing one row per file made the pool show several rows
    // that all resumed the same conversation. Keep only the newest file for
    // a `(profile, engine, session id)` — it is the complete snapshot.
    let mut seen: HashSet<(String, u8, String)> = HashSet::new();
    out.retain(|s| seen.insert((s.profile_id.clone(), engine_key(s.engine), s.session_id.clone())));
    Ok(out)
}

/// Find one session by id across all homes.
///
/// The id the UI reports is normally the transcript's file name (Claude:
/// `<session-id>.jsonl`; Codex: the trailing uuid of the rollout stem), so we
/// first narrow to the file whose NAME already matches and parse only that —
/// instead of re-reading up to 400 head lines of every session in the pool on
/// each pin / resume / title / delete. If no name-matching file parses to the
/// requested id (a rare content-derived-id mismatch) we fall back to the full
/// scan so the answer is identical to what the pool itself lists.
pub fn find_session(store: &ProfileStore, session_id: &str) -> Result<Session> {
    // Several Codex rollout snapshots can carry the same session id (one per
    // resume). The newest snapshot is the complete conversation, so return
    // that one — never an older file that merely happens to be scanned first.
    let mut newest: Option<Session> = None;
    for (path, engine, profile_id, home) in session_file_entries(store)? {
        let stem = file_stem(&path);
        let name_matches = match engine {
            Engine::Claude => stem == session_id,
            // The root id appears either at the end of the first rollout or
            // before the `_<new-id>` suffix Codex appends on resume.
            Engine::Codex => stem == session_id || stem.contains(session_id),
        };
        if !name_matches {
            continue;
        }
        if let Some(s) = session_from_file(&path, engine, &profile_id, &home) {
            if s.session_id == session_id
                && newest
                    .as_ref()
                    .map(|best| s.modified > best.modified)
                    .unwrap_or(true)
            {
                newest = Some(s);
            }
        }
    }
    if let Some(session) = newest {
        return Ok(session);
    }
    for s in list_sessions(store)? {
        if s.session_id == session_id {
            return Ok(s);
        }
    }
    Err(Error::Other(format!("session not found: {session_id}")))
}

/// Resolve a session id from an exact id or a unique PREFIX of it — the
/// tables and pickers show 8-char short ids, so typing those should work.
/// An ambiguous prefix errors with the candidates listed; an unknown one
/// says so plainly.
pub fn resolve_session_id(store: &ProfileStore, id_or_prefix: &str) -> Result<String> {
    let pool = list_sessions(store)?;
    if let Some(s) = pool.iter().find(|s| s.session_id == id_or_prefix) {
        return Ok(s.session_id.clone());
    }
    let hits: Vec<&str> = pool
        .iter()
        .map(|s| s.session_id.as_str())
        .filter(|id| id.starts_with(id_or_prefix))
        .collect();
    match hits.len() {
        1 => Ok(hits[0].to_string()),
        0 => Err(Error::Other(format!("no session matches '{id_or_prefix}'"))),
        _ => Err(Error::Other(format!(
            "ambiguous session prefix '{id_or_prefix}': {}",
            hits.join(", ")
        ))),
    }
}

/// Enumerate every session file as `(path, engine, profile_id, home)`
/// without reading any transcript content. `list_sessions` maps these
/// through `session_from_file`; `find_session` uses them to narrow to the
/// one file whose name matches before paying for a full parse. `home` is
/// the pool-root subdir that actually holds the transcript — resuming a
/// session must launch the CLI inside THAT dir, not the profile's current
/// home.
///
/// Since 0.4.10 the home dir is named with the profile's COMPACT token, not
/// its id, so dir names are resolved back to ids via the profile list (a
/// legacy full-id dir, or an unknown dir, falls back to the dir name).
///
/// Every pool root is scanned — the active root first, then the 0.4.9
/// `runtime/` leftovers a still-running session keeps from migrating. A
/// file present in two roots (same profile, engine and name) is listed
/// once, with the active root's copy winning.
pub(crate) fn session_file_entries(
    store: &ProfileStore,
) -> Result<Vec<(PathBuf, Engine, String, PathBuf)>> {
    let mut out: Vec<(PathBuf, Engine, String, PathBuf)> = Vec::new();
    let _ = store.ensure_runtime_root();
    let mut id_by_dir_name: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    if let Ok(profiles) = store.list() {
        for p in profiles {
            id_by_dir_name.insert(p.id.clone(), p.id.clone());
            id_by_dir_name.insert(crate::runtime::compact_home_name(&p.id), p.id);
        }
    }
    let mut seen: HashSet<(String, u8, String)> = HashSet::new();
    for root in store.pool_roots() {
        if !root.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(&root)?.flatten() {
            let home_root = entry.path();
            if !home_root.is_dir() {
                continue;
            }
            let Some(dir_name) = home_root.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let profile_id = id_by_dir_name
                .get(dir_name)
                .cloned()
                .unwrap_or_else(|| dir_name.to_string());
            for (path, engine, stem) in home_session_files(&home_root) {
                // The same transcript can sit in the active root and in a
                // legacy leftover root; list it once, active root first.
                if seen.insert((profile_id.clone(), engine_key(engine), stem)) {
                    out.push((path, engine, profile_id.clone(), home_root.clone()));
                }
            }
        }
    }
    Ok(out)
}

/// `(path, engine, file stem)` for every session file inside one home dir
/// (a per-profile isolated home, whatever pool root it lives in).
fn home_session_files(home_root: &Path) -> Vec<(PathBuf, Engine, String)> {
    let mut out = Vec::new();
    for engine in [Engine::Claude, Engine::Codex] {
        let home = home_root.join(engine.home_dir_name());
        if !home.is_dir() {
            continue;
        }
        let files = match engine {
            Engine::Claude => session_files_claude(&home),
            Engine::Codex => session_files_codex(&home),
        };
        for path in files {
            let stem = file_stem(&path);
            out.push((path, engine, stem));
        }
    }
    out
}

/// Parse one transcript file into a `Session`, filling in the profile id,
/// engine, home dir and file mtime. Returns `None` for an unparseable file.
fn session_from_file(
    path: &Path,
    engine: Engine,
    profile_id: &str,
    home: &Path,
) -> Option<Session> {
    let meta = std::fs::metadata(path).ok();
    let mtime = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);

    if let Ok(cache) = session_cache().lock() {
        if let Some(entry) = cache.get(path) {
            if entry.mtime == mtime && entry.size == size {
                return entry.session.clone().map(|mut s| {
                    s.profile_id = profile_id.to_string();
                    s.home = home.to_path_buf();
                    s
                });
            }
        }
    }

    let parsed = match engine {
        Engine::Claude => parse_claude_session(path),
        Engine::Codex => parse_codex_session(path),
    }
    .map(|mut s| {
        s.profile_id = profile_id.to_string();
        s.engine = engine;
        s.home = home.to_path_buf();
        s.modified = mtime;
        s
    });

    if let Ok(mut cache) = session_cache().lock() {
        cache.insert(
            path.to_path_buf(),
            CachedSessionEntry {
                mtime,
                size,
                session: parsed.clone(),
            },
        );
    }
    parsed
}

// ---------------------------------------------------------------------------
// Session meta: user-side state (pin order + custom titles) for the pool.
// Kept in one small JSON file at the config root — the transcript files
// themselves are never rewritten by these operations.
// ---------------------------------------------------------------------------

/// Pinned session ids (most recently pinned first) and custom titles.
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct SessionMeta {
    /// Pinned session ids, most recently pinned first.
    pub pinned: Vec<String>,
    /// Custom display titles keyed by session id.
    pub titles: BTreeMap<String, String>,
}

impl SessionMeta {
    pub fn is_pinned(&self, id: &str) -> bool {
        self.pinned.iter().any(|p| p == id)
    }
}

/// `<config-root>/sessions-meta.json`
pub fn meta_path(store: &ProfileStore) -> PathBuf {
    store.root.join("sessions-meta.json")
}

/// Load session meta; a missing or corrupt file yields the default.
pub fn load_meta(store: &ProfileStore) -> SessionMeta {
    std::fs::read_to_string(meta_path(store))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_meta(store: &ProfileStore, meta: &SessionMeta) -> Result<()> {
    let json = serde_json::to_string_pretty(meta)
        .map_err(|e| Error::Other(format!("failed to serialize session meta: {e}")))?;
    let path = meta_path(store);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Error::Other(format!("failed to create config dir: {e}")))?;
    }
    let tmp = path.with_file_name(format!(".sessions-meta.json.tmp-{}", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, json)
        .map_err(|e| Error::Other(format!("failed to write session meta: {e}")))?;
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::Other(format!("failed to commit session meta: {e}")));
    }
    Ok(())
}

/// Pin (most recently pinned first) or unpin a session.
pub fn set_pinned(store: &ProfileStore, session_id: &str, pinned: bool) -> Result<()> {
    let mut meta = load_meta(store);
    meta.pinned.retain(|p| p != session_id);
    if pinned {
        meta.pinned.insert(0, session_id.to_string());
    }
    save_meta(store, &meta)
}

/// Set a session's custom title; an empty title clears it.
pub fn set_title(store: &ProfileStore, session_id: &str, title: &str) -> Result<()> {
    let mut meta = load_meta(store);
    let title = title.trim().to_string();
    if title.is_empty() {
        meta.titles.remove(session_id);
    } else {
        meta.titles.insert(session_id.to_string(), title);
    }
    save_meta(store, &meta)
}

// ---------------------------------------------------------------------------
// "Open" state: while the CLI process launched for a session is still
// running, the session is OPEN and must not be resumed again — a second
// process writing the same transcript would corrupt it.
//
// Detection: every launch that resumes a session carries the session id in
// the launched process command line (GUI resume writes a per-session
// `resume-<id>.ps1/.sh` start script, CLI resume passes the id as an
// argument). A lock file at `<root>/sessions-open/<id>.json` protects the
// short startup interval until actual agent ownership can be verified.
// ---------------------------------------------------------------------------

pub use crate::session_activity::{
    clear_open_lock, mark_session_open, open_lock_path, open_session_ids, session_activities,
    session_is_open, stop_stale_owner, SessionActivity, SessionOpenGuard, StoppedOwner,
};

/// A background owner must be attached, never resumed into a second writer.
/// Called again at launch time; the GUI's last poll is only a display hint.
///
/// A session's recorded owner is stopped on resume — a new open takes it
/// over (the VS Code dead loop is gone for good). Only a lock whose
/// launcher is still alive ("starting") or an owner that survived the stop
/// blocks with "already open".
pub fn resume_arguments(store: &ProfileStore, id: &str, engine: Engine) -> Result<Vec<String>> {
    resume_arguments_with(store, id, engine).map(|(args, _)| args)
}

/// Like [`resume_arguments`], but also reports what a takeover had to stop
/// — the CLI prints it so the reopen is not a silent mystery.
pub fn resume_arguments_with(
    store: &ProfileStore,
    id: &str,
    engine: Engine,
) -> Result<(Vec<String>, Option<StoppedOwner>)> {
    let activity = session_activities(store).get(id);
    crate::logging::info(&format!("resume {id}: activity {}", activity.label()));
    match activity {
        SessionActivity::Running | SessionActivity::Starting | SessionActivity::Unknown => {
            match stop_stale_owner(store, id) {
                Some(report) => {
                    if !report.is_empty() {
                        crate::logging::info(&format!(
                            "resume {id}: took over a stale owner — {}",
                            report.describe()
                        ));
                    }
                    Ok((default_resume_args(id, engine), Some(report)))
                }
                None => Err(Error::Other(
                    "session already open or starting / 会话正在运行或启动中".into(),
                )),
            }
        }
        other => resume_arguments_for(other, id, engine).map(|args| (args, None)),
    }
}

/// The engine's default resume arguments: claude → `--resume <id>`,
/// codex → `resume <id>`.
fn default_resume_args(id: &str, engine: Engine) -> Vec<String> {
    match engine {
        Engine::Claude => vec!["--resume".to_string(), id.to_string()],
        Engine::Codex => vec!["resume".to_string(), id.to_string()],
    }
}

/// Identify a resume request before taking its exclusive launch guard.
/// A fork reads the source but does not acquire ownership of that source.
pub fn resume_session_id(args: &[String]) -> Option<String> {
    if args.iter().any(|arg| arg == "--fork-session") {
        return None;
    }
    args.iter().enumerate().find_map(|(index, arg)| {
        let value = arg.strip_prefix("--resume=").or_else(|| {
            matches!(arg.as_str(), "--resume" | "resume")
                .then(|| args.get(index + 1).map(String::as_str))
                .flatten()
        })?;
        let name = value.rsplit(['/', '\\']).next()?;
        let id = name.strip_suffix(".jsonl").unwrap_or(name);
        (!id.is_empty() && !id.starts_with('-')).then(|| id.to_string())
    })
}

fn resume_arguments_for(
    activity: SessionActivity,
    id: &str,
    engine: Engine,
) -> Result<Vec<String>> {
    match activity {
        SessionActivity::Background { attach_id } if engine == Engine::Claude => {
            Ok(vec!["attach".into(), attach_id])
        }
        SessionActivity::Closed => Ok(default_resume_args(id, engine)),
        SessionActivity::Unknown => Err(Error::Other("cannot verify session ownership; retry after checking the running CLI / 无法确认会话状态，请检查运行中的 CLI 后重试".into())),
        _ => Err(Error::Other("session already open or starting / 会话正在运行或启动中".into())),
    }
}

/// Delete a session's transcript file(s) from the profile homes and drop
/// its meta entries. Only files under the pool roots whose name matches
/// the session id are ever removed; returns how many files were deleted.
pub fn delete_session(store: &ProfileStore, session_id: &str) -> Result<usize> {
    if session_is_open(store, session_id) {
        // A window that died unexpectedly can still "own" the transcript:
        // take it over (stop the orphaned owner, prune the lock) before
        // refusing.
        stop_stale_owner(store, session_id);
        if session_is_open(store, session_id) {
            return Err(Error::Other(
                "cannot delete a running, starting, or unverified session".into(),
            ));
        }
    }
    let _ = store.ensure_runtime_root();
    let mut removed = 0usize;
    for root in store.pool_roots() {
        if !root.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(&root)?.flatten() {
            let home_root = entry.path();
            if !home_root.is_dir() {
                continue;
            }
            for engine in [Engine::Claude, Engine::Codex] {
                let home = home_root.join(engine.home_dir_name());
                if !home.is_dir() {
                    continue;
                }
                let files = match engine {
                    Engine::Claude => session_files_claude(&home),
                    Engine::Codex => session_files_codex(&home),
                };
                for path in files {
                    let stem = file_stem(&path);
                    let matches = match engine {
                        // Claude transcripts are named exactly `<session-id>.jsonl`
                        // or declare `sessionId` in their header.
                        Engine::Claude => {
                            stem == session_id
                                || session_from_file(&path, engine, "", &home_root)
                                    .is_some_and(|s| s.session_id == session_id)
                        }
                        // Codex rollouts carry the authoritative id in `session_meta`
                        // (fast via the mtime/size cache); also check exact stem / `-<id>`
                        // suffix so unparseable rollouts can still be removed safely without
                        // matching arbitrary short substrings inside unrelated filenames.
                        Engine::Codex => {
                            stem == session_id
                                || stem.ends_with(&format!("-{session_id}"))
                                || rollout_session_id(&stem) == session_id
                                || session_from_file(&path, engine, "", &home_root)
                                    .is_some_and(|s| s.session_id == session_id)
                        }
                    };
                    if matches {
                        std::fs::remove_file(&path).map_err(|e| {
                            Error::Other(format!("failed to delete {}: {e}", path.display()))
                        })?;
                        if let Ok(mut cache) = session_cache().lock() {
                            cache.remove(&path);
                        }
                        removed += 1;
                    }
                }
            }
        }
    }
    if removed == 0 {
        return Err(Error::Other(format!(
            "session file not found: {session_id}"
        )));
    }
    // Drop stale meta so the state file does not grow unbounded.
    let mut meta = load_meta(store);
    meta.pinned.retain(|p| p != session_id);
    meta.titles.remove(session_id);
    save_meta(store, &meta)?;
    Ok(removed)
}

/// Delete every session that is neither pinned nor currently open, in a
/// single pass over the runtime homes (unlike `delete_session`, which is
/// per-id and re-scans the homes each call). Pinned sessions and sessions
/// with a live open lock are skipped; individual removal failures (e.g. a
/// file locked by a process we could not see) are logged and skipped.
/// Returns how many sessions were removed.
pub fn clear_unpinned_sessions(store: &ProfileStore) -> Result<usize> {
    let meta = load_meta(store);
    let activity = session_activities(store);
    let open_ids = activity.open_ids();
    let keep: std::collections::HashSet<&str> = meta.pinned.iter().map(|s| s.as_str()).collect();

    let _ = store.ensure_runtime_root();
    let mut removed: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut failed = 0usize;
    for root in store.pool_roots() {
        if !root.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(&root)?.flatten() {
            let home_root = entry.path();
            if !home_root.is_dir() {
                continue;
            }
            for engine in [Engine::Claude, Engine::Codex] {
                let home = home_root.join(engine.home_dir_name());
                if !home.is_dir() {
                    continue;
                }
                let files = match engine {
                    Engine::Claude => session_files_claude(&home),
                    Engine::Codex => session_files_codex(&home),
                };
                for path in files {
                    let stem = file_stem(&path);
                    let parsed_id = session_from_file(&path, engine, "", &home_root)
                        .map(|s| s.session_id);
                    let id = parsed_id.unwrap_or_else(|| match engine {
                        Engine::Claude => stem.clone(),
                        Engine::Codex => rollout_session_id(&stem),
                    });
                    // Protect every snapshot belonging to a pinned or currently-open
                    // session, matching by both authoritative parsed session_id and stem.
                    let protected = |pid: &str| {
                        id == pid
                            || match engine {
                                Engine::Claude => stem == pid,
                                Engine::Codex => {
                                    stem == pid
                                        || stem.ends_with(&format!("-{pid}"))
                                        || stem.contains(pid)
                                }
                            }
                    };
                    if keep.iter().any(|pid| protected(pid))
                        || open_ids.iter().any(|pid| protected(pid))
                    {
                        continue;
                    }
                    if let Err(e) = std::fs::remove_file(&path) {
                        failed += 1;
                        crate::logging::warn(&format!(
                            "clear_unpinned: failed to delete {}: {e}",
                            path.display()
                        ));
                        continue;
                    }
                    if let Ok(mut cache) = session_cache().lock() {
                        cache.remove(&path);
                    }
                    removed.insert(id);
                }
            }
        }
    }
    if failed > 0 {
        crate::logging::warn(&format!(
            "clear_unpinned: {failed} file(s) could not be deleted and were skipped"
        ));
    }
    // Drop the custom titles of the removed sessions; pinned ids can never
    // have been removed (they were kept), so the pin list is left alone.
    if !removed.is_empty() {
        let mut meta = load_meta(store);
        meta.titles.retain(|k, _| !removed.contains(k));
        save_meta(store, &meta)?;
    }
    Ok(removed.len())
}

/// `<home>/projects/<project-slug>/*.jsonl`
fn session_files_claude(home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let projects = home.join("projects");
    if let Ok(dirs) = std::fs::read_dir(&projects) {
        for d in dirs.flatten() {
            if d.path().is_dir() {
                jsonl_files(&d.path(), &mut out);
            }
        }
    }
    out
}

/// `<home>/sessions/YYYY/MM/DD/rollout-*.jsonl` (three nested date dirs).
fn session_files_codex(home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let sessions = home.join("sessions");
    if let Ok(years) = std::fs::read_dir(&sessions) {
        for y in years.flatten() {
            if !y.path().is_dir() {
                continue;
            }
            if let Ok(months) = std::fs::read_dir(y.path()) {
                for m in months.flatten() {
                    if !m.path().is_dir() {
                        continue;
                    }
                    if let Ok(days) = std::fs::read_dir(m.path()) {
                        for d in days.flatten() {
                            if d.path().is_dir() {
                                jsonl_files(&d.path(), &mut out);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

/// Push every `*.jsonl` file directly inside `dir` (non-recursive).
fn jsonl_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for f in entries.flatten() {
            let p = f.path();
            if p.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                out.push(p);
            }
        }
    }
}

/// Claude transcript: each record carries top-level `sessionId`/`cwd`; the
/// first `type:"user"` record's message is the preview.
///
/// The head is *streamed*, not read wholesale: parsing stops as soon as both
/// the cwd and the first user message are known, so a well-behaved transcript
/// costs a handful of lines instead of the full `MAX_LINES`. This is the hot
/// path behind the Sessions page's 4 s poll.
fn parse_claude_session(path: &Path) -> Option<Session> {
    let fallback_id = file_stem(path);
    let mut session_id = fallback_id.clone();
    let mut cwd: Option<String> = None;
    let mut preview = String::new();
    let mut cli_version: Option<String> = None;
    if let Ok(file) = std::fs::File::open(path) {
        use std::io::BufRead;
        for line in std::io::BufReader::new(file).lines().take(MAX_LINES) {
            let Ok(line) = line else { continue };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            if cli_version.is_none() {
                if let Some(version) = v.get("version").and_then(|x| x.as_str()) {
                    if version.chars().any(|c| c.is_ascii_digit()) {
                        cli_version = Some(version.to_string());
                    }
                }
            }
            if session_id == fallback_id {
                if let Some(sid) = v.get("sessionId").and_then(|x| x.as_str()) {
                    if !sid.is_empty() {
                        session_id = sid.to_string();
                    }
                }
            }
            if cwd.is_none() {
                cwd = v.get("cwd").and_then(|x| x.as_str()).map(|s| s.to_string());
            }
            if preview.is_empty() && v.get("type").and_then(|x| x.as_str()) == Some("user") {
                if let Some(msg) = v.get("message") {
                    if let Some(text) = extract_message_text(msg) {
                        preview = text;
                    }
                }
            }
            if cwd.is_some() && !preview.is_empty() {
                break;
            }
        }
    }
    Some(Session {
        session_id,
        profile_id: String::new(),
        engine: Engine::Claude,
        cwd,
        preview,
        cli_version,
        // Filled in by `session_from_file`, which knows the home dir.
        home: PathBuf::new(),
        modified: SystemTime::UNIX_EPOCH,
    })
}

/// Codex rollout: the first line is `session_meta` (payload.id / payload.cwd);
/// user messages arrive as `response_item` with payload.type "message".
///
/// Streamed like `parse_claude_session`: the read stops once the metadata and
/// the first user message are both captured.
fn parse_codex_session(path: &Path) -> Option<Session> {
    let fallback_id = rollout_session_id(&file_stem(path));
    let mut session_id = fallback_id.clone();
    let mut cwd: Option<String> = None;
    let mut preview = String::new();
    let mut cli_version: Option<String> = None;
    if let Ok(file) = std::fs::File::open(path) {
        use std::io::BufRead;
        for line in std::io::BufReader::new(file).lines().take(MAX_LINES) {
            let Ok(line) = line else { continue };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            match v.get("type").and_then(|x| x.as_str()) {
                Some("session_meta") => {
                    let p = v.get("payload");
                    if let Some(version) =
                        p.and_then(|p| p.get("cli_version")).and_then(|x| x.as_str())
                    {
                        if version.chars().any(|c| c.is_ascii_digit()) {
                            cli_version = Some(version.to_string());
                        }
                    }
                    if let Some(id) = p.and_then(|p| p.get("id")).and_then(|x| x.as_str()) {
                        if !id.is_empty() {
                            session_id = id.to_string();
                        }
                    }
                    if cwd.is_none() {
                        cwd = p
                            .and_then(|p| p.get("cwd"))
                            .and_then(|x| x.as_str())
                            .map(|s| s.to_string());
                    }
                }
                Some("response_item") if preview.is_empty() => {
                    if let Some(p) = v.get("payload") {
                        let is_user_message = p.get("type").and_then(|x| x.as_str())
                            == Some("message")
                            && p.get("role").and_then(|x| x.as_str()) == Some("user");
                        if is_user_message {
                            if let Some(text) = extract_message_text(p) {
                                preview = text;
                            }
                        }
                    }
                }
                _ => {}
            }
            if cwd.is_some() && !preview.is_empty() {
                break;
            }
        }
    }
    Some(Session {
        session_id,
        profile_id: String::new(),
        engine: Engine::Codex,
        cwd,
        preview,
        cli_version,
        // Filled in by `session_from_file`, which knows the home dir.
        home: PathBuf::new(),
        modified: SystemTime::UNIX_EPOCH,
    })
}

/// `message.content` may be a string or an array of blocks (Claude:
/// `{type:"text",text}`; Codex: `{type:"input_text",text}`).
fn extract_message_text(message: &serde_json::Value) -> Option<String> {
    let content = message.get("content")?;
    let raw = match content {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| {
                b.get("text")
                    .or_else(|| b.get("input_text"))
                    .and_then(|t| t.as_str())
                    .map(|t| t.to_string())
            })
            .collect::<Vec<_>>()
            .join(" "),
        _ => return None,
    };
    flatten_preview(&raw)
}

/// Collapse whitespace and cap the length (char-safe).
fn flatten_preview(raw: &str) -> Option<String> {
    let flat: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = flat.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.chars().take(PREVIEW_CAP).collect())
    }
}

/// File stem without extension.
fn file_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string()
}

/// `rollout-2026-09-10T10-00-00-<uuid>` → the trailing uuid when present,
/// otherwise the whole stem.
fn rollout_session_id(stem: &str) -> String {
    match stem.rsplit('-').next() {
        Some(last) if last.len() >= 32 => last.to_string(),
        _ => stem.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> PathBuf {
        std::env::temp_dir().join(format!(
            "as-sess-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ))
    }

    #[test]
    fn background_resume_attaches_without_forking_or_starting_a_second_writer() {
        assert_eq!(
            resume_arguments_for(
                SessionActivity::Background {
                    attach_id: "job-id".into()
                },
                "full-session-id",
                Engine::Claude
            )
            .unwrap(),
            ["attach", "job-id"]
        );
        assert_eq!(
            resume_arguments_for(SessionActivity::Closed, "session", Engine::Claude).unwrap(),
            ["--resume", "session"]
        );
        assert_eq!(
            resume_arguments_for(SessionActivity::Closed, "session", Engine::Codex).unwrap(),
            ["resume", "session"]
        );
        for activity in [
            SessionActivity::Running,
            SessionActivity::Starting,
            SessionActivity::Unknown,
        ] {
            assert!(resume_arguments_for(activity, "session", Engine::Claude).is_err());
        }
    }

    #[test]
    fn resume_requests_lock_the_destination_and_never_the_fork_source() {
        let parse = |args: &[&str]| {
            resume_session_id(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(parse(&["--resume=session"]), Some("session".into()));
        assert_eq!(parse(&["resume", "session"]), Some("session".into()));
        assert_eq!(
            parse(&["--resume", r"D:\会话 记录\session.jsonl"]),
            Some("session".into())
        );
        assert_eq!(parse(&["--resume", "source", "--fork-session"]), None);
        assert_eq!(parse(&["--resume", "--verbose"]), None);
        assert_eq!(parse(&["attach", "job"]), None);
    }

    #[test]
    fn running_session_cannot_be_deleted_or_unlocked() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        mark_session_open(&store, "running").unwrap();
        assert!(delete_session(&store, "running").is_err());
        assert!(open_lock_path(&store, "running").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn claude_session_parsed() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        let dir = store
            .runtime_dir()
            .join("myprofile")
            .join(".claude")
            .join("projects");
        let proj = dir.join("C--Users-demo");
        std::fs::create_dir_all(&proj).unwrap();
        let file = proj.join("11111111-2222-3333-4444-555555555555.jsonl");
        std::fs::write(
            &file,
            r#"{"type":"user","sessionId":"11111111-2222-3333-4444-555555555555","cwd":"C:\\Users\\demo","message":{"role":"user","content":"hello there  how are you?"}}
{"type":"assistant","sessionId":"11111111-2222-3333-4444-555555555555","cwd":"C:\\Users\\demo","message":{"role":"assistant","content":[{"type":"text","text":"hi"}]}}"#,
        )
        .unwrap();

        let sessions = list_sessions(&store).unwrap();
        assert_eq!(sessions.len(), 1);
        let s = &sessions[0];
        assert_eq!(s.session_id, "11111111-2222-3333-4444-555555555555");
        assert_eq!(s.profile_id, "myprofile");
        assert!(matches!(s.engine, Engine::Claude));
        assert_eq!(s.cwd.as_deref(), Some("C:\\Users\\demo"));
        assert!(s.preview.starts_with("hello there"));
        assert_eq!(
            s.resume_args(),
            vec!["--resume", "11111111-2222-3333-4444-555555555555"]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn codex_session_parsed() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        let dir = store
            .runtime_dir()
            .join("gptprof")
            .join(".codex")
            .join("sessions")
            .join("2026")
            .join("09")
            .join("10");
        std::fs::create_dir_all(&dir).unwrap();
        let file =
            dir.join("rollout-2026-09-10T10-00-00-99999999-8888-7777-6666-555555555555.jsonl");
        std::fs::write(
            &file,
            r#"{"type":"session_meta","payload":{"id":"99999999-8888-7777-6666-555555555555","cwd":"/home/dev/proj"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"fix the build"}]}}"#,
        )
        .unwrap();

        let sessions = list_sessions(&store).unwrap();
        assert_eq!(sessions.len(), 1);
        let s = &sessions[0];
        assert_eq!(s.session_id, "99999999-8888-7777-6666-555555555555");
        assert_eq!(s.profile_id, "gptprof");
        assert!(matches!(s.engine, Engine::Codex));
        assert_eq!(s.cwd.as_deref(), Some("/home/dev/proj"));
        assert_eq!(s.preview, "fix the build");
        assert_eq!(
            s.resume_args(),
            vec!["resume", "99999999-8888-7777-6666-555555555555"]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn codex_resume_snapshots_collapse_to_newest_and_delete_together() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        let dir = store
            .runtime_dir()
            .join("gptprof")
            .join(".codex")
            .join("sessions")
            .join("2026")
            .join("12")
            .join("08");
        std::fs::create_dir_all(&dir).unwrap();
        let id = "01a20c91-5421-7ab0-a8d6-f6864ea45842";
        let write = |name: &str, preview: &str| {
            let body = format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"/w\"}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"{preview}\"}}]}}}}"
            );
            std::fs::write(dir.join(name), body).unwrap();
        };
        // The first rollout plus the snapshot Codex writes when the user
        // resumes; both carry the same session id.
        write(&format!("rollout-2026-12-01T10-00-00-{id}.jsonl"), "old");
        std::thread::sleep(Duration::from_millis(40));
        write(
            &format!("rollout-2026-12-01T11-00-00-{id}_11111111-2222-3333-4444-555555555555.jsonl"),
            "newest",
        );

        let sessions = list_sessions(&store).unwrap();
        assert_eq!(sessions.len(), 1, "one row per conversation id");
        assert_eq!(sessions[0].session_id, id);
        assert_eq!(sessions[0].preview, "newest", "newest snapshot wins");
        assert_eq!(
            find_session(&store, id).unwrap().preview,
            "newest",
            "resume/rename target the newest snapshot"
        );

        // Deleting the row must remove every snapshot, otherwise the next
        // pool scan resurrects the same conversation.
        assert_eq!(delete_session(&store, id).unwrap(), 2);
        assert!(find_session(&store, id).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unknown_shapes_still_listed() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        let dir = store
            .runtime_dir()
            .join("p1")
            .join(".claude")
            .join("projects");
        let proj = dir.join("X");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("abc123.jsonl"), "not json at all\n").unwrap();
        let sessions = list_sessions(&store).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "abc123");
        assert!(sessions[0].preview.is_empty());
        assert!(sessions[0].cwd.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Create one claude transcript in a temp store; returns its id.
    fn seed_claude_session(store: &ProfileStore, profile: &str, id: &str) {
        let dir = store
            .runtime_dir()
            .join(profile)
            .join(".claude")
            .join("projects");
        let proj = dir.join("C--Users-demo");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(
            proj.join(format!("{id}.jsonl")),
            format!(
                r#"{{"type":"user","sessionId":"{id}","cwd":"C:\\Users\\demo","message":{{"role":"user","content":"hi"}}}}"#
            ),
        )
        .unwrap();
    }

    #[test]
    fn sessions_from_compact_home_report_the_full_profile_id() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        let id = "5c6479a1-b596-47fc-9525-12b0e6fd20b5";
        let profile = crate::profile::Profile {
            id: id.into(),
            name: "UUID profile".into(),
            description: String::new(),
            provider: crate::profile::ProviderConfig {
                provider_type: "openai-compatible".into(),
                base_url: "http://127.0.0.1:8000/v1".into(),
                api_key: Some("EMPTY".into()),
                api_key_env: None,
                ca_cert: None,
                auth_mode: None,
                use_proxy: false,
            },
            model: crate::profile::ModelConfig {
                default: "m".into(),
                effort: None,
                context_window: None,
                max_output_tokens: None,
                auto_compact_window: None,
                models: Vec::new(),
            },
            codex: crate::profile::CodexConfig {
                provider_name: id.into(),
            },
            cli: String::new(),
        };
        store.save(&profile, None).unwrap();
        // Transcript lives in the COMPACT-named home (the 0.4.10 layout).
        seed_claude_session(&store, &crate::runtime::compact_home_name(id), "sess-1");
        // A legacy full-id dir (pre-migration leftovers) must resolve too.
        seed_claude_session(&store, id, "sess-2");

        let sessions = list_sessions(&store).unwrap();
        assert_eq!(sessions.len(), 2);
        for s in &sessions {
            assert_eq!(s.profile_id, id, "dir name must map back to the id");
        }
        // The desktop's by-id enrichment keys off profile_id — it must be
        // the real id, not the dir token.
        assert!(find_session(&store, "sess-1").unwrap().profile_id == id);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn session_home_is_the_pool_dir_that_holds_the_transcript() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        let id = "5c6479a1-b596-47fc-9525-12b0e6fd20b5";
        let profile = crate::profile::Profile {
            id: id.into(),
            name: "UUID profile".into(),
            description: String::new(),
            provider: crate::profile::ProviderConfig {
                provider_type: "openai-compatible".into(),
                base_url: "http://127.0.0.1:8000/v1".into(),
                api_key: Some("EMPTY".into()),
                api_key_env: None,
                ca_cert: None,
                auth_mode: None,
                use_proxy: false,
            },
            model: crate::profile::ModelConfig {
                default: "m".into(),
                effort: None,
                context_window: None,
                max_output_tokens: None,
                auto_compact_window: None,
                models: Vec::new(),
            },
            codex: crate::profile::CodexConfig {
                provider_name: id.into(),
            },
            cli: String::new(),
        };
        store.save(&profile, None).unwrap();
        let compact = crate::runtime::compact_home_name(id);
        seed_claude_session(&store, &compact, "sess-1");
        // A full-id home (0.4.9 layout) migrates into the compact one on
        // the scan — the reported home is where the transcript NOW lives.
        seed_claude_session(&store, id, "sess-2");
        // An orphan home (profile deleted) keeps its name.
        seed_claude_session(&store, "orphan-home", "sess-3");

        let sessions = list_sessions(&store).unwrap();
        assert_eq!(sessions.len(), 3);
        let by_id: std::collections::HashMap<&str, &Path> = sessions
            .iter()
            .map(|s| (s.session_id.as_str(), s.home.as_path()))
            .collect();
        let rt = store.runtime_dir();
        assert_eq!(
            by_id.get("sess-1").copied(),
            Some(rt.join(&compact).as_path())
        );
        assert_eq!(
            by_id.get("sess-2").copied(),
            Some(rt.join(&compact).as_path())
        );
        assert_eq!(
            by_id.get("sess-3").copied(),
            Some(rt.join("orphan-home").as_path())
        );
        // The home is the pool dir itself — resuming must launch the CLI
        // inside it, and the engine dir is right there.
        for s in &sessions {
            assert!(
                s.home.join(".claude").is_dir(),
                "home must contain the engine dir: {:?}",
                s.home
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn session_meta_round_trip() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        assert!(load_meta(&store).pinned.is_empty());

        set_title(&store, "s1", "  my title  ").unwrap();
        set_pinned(&store, "s1", true).unwrap();
        set_pinned(&store, "s2", true).unwrap(); // s2 most recently pinned
        let meta = load_meta(&store);
        assert_eq!(meta.titles.get("s1").map(String::as_str), Some("my title"));
        assert_eq!(meta.pinned, vec!["s2".to_string(), "s1".to_string()]);
        assert!(meta.is_pinned("s1"));

        set_pinned(&store, "s1", false).unwrap();
        set_title(&store, "s1", "   ").unwrap(); // empty = clear
        let meta = load_meta(&store);
        assert_eq!(meta.pinned, vec!["s2".to_string()]);
        assert!(!meta.titles.contains_key("s1"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn session_meta_survives_corrupt_file() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        std::fs::create_dir_all(&store.root).unwrap();
        std::fs::write(meta_path(&store), "not json {").unwrap();
        let meta = load_meta(&store);
        assert!(meta.pinned.is_empty());
        // Saving over a corrupt file must succeed and produce valid JSON.
        set_pinned(&store, "x", true).unwrap();
        assert!(load_meta(&store).is_pinned("x"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_session_removes_claude_transcript_and_meta() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        seed_claude_session(&store, "p1", "aaa-111");
        set_pinned(&store, "aaa-111", true).unwrap();
        set_title(&store, "aaa-111", "keep me?").unwrap();

        let removed = delete_session(&store, "aaa-111").unwrap();
        assert_eq!(removed, 1);
        assert!(find_session(&store, "aaa-111").is_err());
        let meta = load_meta(&store);
        assert!(!meta.is_pinned("aaa-111"));
        assert!(!meta.titles.contains_key("aaa-111"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_session_removes_codex_rollout() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        let dir = store
            .runtime_dir()
            .join("gpt")
            .join(".codex")
            .join("sessions")
            .join("2026")
            .join("09")
            .join("10");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("rollout-2026-09-10T10-00-00-77777777-aaaa-bbbb-cccc-000000000000.jsonl"),
            r#"{"type":"session_meta","payload":{"id":"77777777-aaaa-bbbb-cccc-000000000000","cwd":"/w"}}"#,
        )
        .unwrap();
        // An unrelated rollout must survive.
        std::fs::write(
            dir.join("rollout-2026-09-10T11-00-00-88888888-aaaa-bbbb-cccc-000000000000.jsonl"),
            "{}",
        )
        .unwrap();

        let removed = delete_session(&store, "77777777-aaaa-bbbb-cccc-000000000000").unwrap();
        assert_eq!(removed, 1);
        let remaining: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|f| f.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(remaining.len(), 1);
        assert!(remaining[0].contains("88888888"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn delete_session_unknown_id_errors() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        std::fs::create_dir_all(&store.runtime_dir()).unwrap();
        assert!(delete_session(&store, "nope").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn clear_unpinned_keeps_pinned_and_open() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        seed_claude_session(&store, "p1", "keep-pinned");
        seed_claude_session(&store, "p1", "keep-open");
        seed_claude_session(&store, "p1", "gone-1");
        seed_claude_session(&store, "p1", "gone-2");
        set_pinned(&store, "keep-pinned", true).unwrap();
        set_title(&store, "gone-1", "a title").unwrap();
        mark_session_open(&store, "keep-open").unwrap();

        let removed = clear_unpinned_sessions(&store).unwrap();
        assert_eq!(removed, 2);
        assert!(find_session(&store, "keep-pinned").is_ok());
        assert!(find_session(&store, "keep-open").is_ok());
        assert!(find_session(&store, "gone-1").is_err());
        assert!(find_session(&store, "gone-2").is_err());
        let meta = load_meta(&store);
        assert!(!meta.titles.contains_key("gone-1"));
        assert!(meta.is_pinned("keep-pinned"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn clear_unpinned_nothing_to_clear() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        std::fs::create_dir_all(&store.runtime_dir()).unwrap();
        assert_eq!(clear_unpinned_sessions(&store).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn find_session_across_homes() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        let dir = store
            .runtime_dir()
            .join("p2")
            .join(".claude")
            .join("projects");
        let proj = dir.join("Y");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(
            proj.join("s-id-42.jsonl"),
            r#"{"sessionId":"s-id-42","cwd":"/w","type":"user","message":{"role":"user","content":"hi"}}"#,
        )
        .unwrap();
        let s = find_session(&store, "s-id-42").unwrap();
        assert_eq!(s.profile_id, "p2");
        assert!(find_session(&store, "nope").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_session_id_accepts_exact_ids_and_unique_prefixes() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        seed_claude_session(&store, "p1", "aaaa-1111");
        seed_claude_session(&store, "p1", "aaaa-2222");
        seed_claude_session(&store, "p1", "bbbb-3333");

        // Exact ids always win over the prefix path.
        assert_eq!(
            resolve_session_id(&store, "aaaa-1111").unwrap(),
            "aaaa-1111"
        );
        // A unique prefix resolves to the full id (the short-id ergonomics
        // every table and picker offers).
        assert_eq!(resolve_session_id(&store, "bbbb").unwrap(), "bbbb-3333");
        assert_eq!(resolve_session_id(&store, "aaaa-22").unwrap(), "aaaa-2222");
        // An ambiguous prefix lists the candidates instead of guessing.
        let err = resolve_session_id(&store, "aaaa").unwrap_err().to_string();
        assert!(
            err.contains("aaaa-1111") && err.contains("aaaa-2222"),
            "{err}"
        );
        // An unknown prefix says so.
        let err = resolve_session_id(&store, "zzzz").unwrap_err().to_string();
        assert!(err.contains("zzzz"), "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn open_lock_lifecycle() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        assert!(!session_is_open(&store, "abc"));
        mark_session_open(&store, "abc").unwrap();
        assert!(session_is_open(&store, "abc"));
        // The atomic create_new rejects a concurrent second open.
        assert!(mark_session_open(&store, "abc").is_err());
        assert!(open_session_ids(&store).contains("abc"));
        clear_open_lock(&store, "abc");
        assert!(!session_is_open(&store, "abc"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Terminal hosts can retain an id after the CLI/tab has exited.
    #[cfg(windows)]
    #[test]
    fn open_scan_ignores_terminal_hosts() {
        let root = temp_root();
        let store = ProfileStore { root: root.clone() };
        let id = format!("host-{}", uuid::Uuid::new_v4());
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/D", "/C"])
            .arg(format!("ping -n 4 127.0.0.1 >nul & rem --resume {id}"))
            .spawn()
            .unwrap();
        mark_session_open(&store, &id).unwrap();
        std::fs::File::options()
            .write(true)
            .open(open_lock_path(&store, &id))
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(120))
            .unwrap();
        assert!(!session_is_open(&store, &id));
        assert!(!open_lock_path(&store, &id).exists());
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn claude_transcript_records_the_cli_version() {
        let root = temp_root();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("s.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"user\",\"sessionId\":\"s1\",\"version\":\"2.1.346\"}\n",
        )
        .unwrap();
        let session = parse_claude_session(&path).unwrap();
        assert_eq!(session.cli_version.as_deref(), Some("2.1.346"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn codex_rollout_records_the_cli_version() {
        let root = temp_root();
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("rollout-2026-01-01T00-00-00-c1.jsonl");
        std::fs::write(
            &path,
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"c1\",\"cli_version\":\"0.170.0\"}}\n",
        )
        .unwrap();
        let session = parse_codex_session(&path).unwrap();
        assert_eq!(session.cli_version.as_deref(), Some("0.170.0"));
        let _ = std::fs::remove_dir_all(root);
    }
}
