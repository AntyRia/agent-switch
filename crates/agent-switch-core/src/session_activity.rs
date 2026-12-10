//! Session ownership comes from agent arguments and Claude's live registry,
//! never from a terminal host. Locks cover only the short startup race.

use crate::{
    error::{Error, Result},
    profile_store::ProfileStore,
    session_process::{self, Snapshot},
};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionActivity {
    Closed,
    Starting,
    Running,
    Background { attach_id: String },
    Unknown,
}

impl SessionActivity {
    pub fn is_open(&self) -> bool {
        !matches!(self, Self::Closed)
    }
    pub fn label(&self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Background { .. } => "background",
            Self::Unknown => "unknown",
        }
    }
}

pub struct SessionActivities {
    states: BTreeMap<String, SessionActivity>,
    complete: bool,
}

impl SessionActivities {
    pub fn get(&self, id: &str) -> SessionActivity {
        self.states.get(id).cloned().unwrap_or(if self.complete {
            SessionActivity::Closed
        } else {
            SessionActivity::Unknown
        })
    }
    pub fn open_ids(&self) -> HashSet<String> {
        self.states
            .iter()
            .filter(|(_, state)| state.is_open())
            .map(|(id, _)| id.clone())
            .collect()
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
}

pub fn open_lock_path(store: &ProfileStore, id: &str) -> PathBuf {
    store.root.join("sessions-open").join(format!("{id}.json"))
}

/// Ownership token prevents an old launcher or terminal from removing a lock
/// belonging to a later launch of the same session.
pub struct SessionOpenGuard {
    path: PathBuf,
    token: String,
    retained: bool,
}

impl SessionOpenGuard {
    pub fn acquire(store: &ProfileStore, id: &str) -> Result<Self> {
        if !valid_id(id) {
            return Err(Error::Other("invalid session id".into()));
        }
        let path = open_lock_path(store, id);
        std::fs::create_dir_all(path.parent().unwrap())?;
        let guard = Self {
            path,
            token: uuid::Uuid::new_v4().to_string(),
            retained: false,
        };
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&guard.path)
            .map_err(|_| Error::Other("session already open or starting".into()))?;
        use std::io::Write;
        // `launcher_pid` lets a later resume tell a stale lock (its launcher
        // died — the window was killed) from a fresh one that is still
        // starting, without waiting out the 60 s grace.
        let written = file.write_all(serde_json::json!({"opened_at": SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs(), "launch_id": guard.token, "launcher_pid": std::process::id()}).to_string().as_bytes());
        if let Err(error) = written {
            drop(file);
            let _ = std::fs::remove_file(&guard.path);
            return Err(error.into());
        }
        Ok(guard)
    }

    /// The terminal owns cleanup after a successful spawn; failed CLI startup
    /// releases the lock even though PowerShell itself remains open.
    pub(crate) fn wrap_script(&self, path: &std::path::Path) -> Result<()> {
        let script = std::fs::read_to_string(path)?;
        let script = script.trim_start_matches('\u{feff}');
        let lock = self.path.to_string_lossy();
        let wrapped = if cfg!(windows) {
            let lock = lock.replace('\'', "''");
            format!("\u{feff}$ErrorActionPreference = 'Stop'\ntry {{\n{script}\n}} finally {{\n  $asLock = '{lock}'\n  if (Test-Path -LiteralPath $asLock) {{\n    try {{\n      $asOwner = Get-Content -LiteralPath $asLock -Raw | ConvertFrom-Json\n      if ($asOwner.launch_id -eq '{}') {{ Remove-Item -LiteralPath $asLock -ErrorAction SilentlyContinue }}\n    }} catch {{ }}\n  }}\n}}\n", self.token)
        } else {
            let lock = lock.replace('\'', "'\\''");
            let body = script
                .trim_start_matches("#!/bin/sh\n")
                .lines()
                .map(|line| {
                    line.strip_prefix("exec '")
                        .map(|tail| format!("'{tail}"))
                        .unwrap_or_else(|| line.to_string())
                })
                .collect::<Vec<_>>()
                .join("\n");
            format!("#!/bin/sh\nAS_SESSION_LOCK='{lock}'\ntrap 'if grep -q \"{}\" \"$AS_SESSION_LOCK\" 2>/dev/null; then rm -f -- \"$AS_SESSION_LOCK\"; fi' EXIT\n{body}", self.token)
        };
        std::fs::write(path, wrapped)?;
        Ok(())
    }

    pub fn retain(mut self) {
        self.retained = true;
    }
}

impl Drop for SessionOpenGuard {
    fn drop(&mut self) {
        if !self.retained {
            let owner = std::fs::read_to_string(&self.path)
                .ok()
                .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
            if owner.as_ref().and_then(|v| v["launch_id"].as_str()) == Some(self.token.as_str()) {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

pub fn mark_session_open(store: &ProfileStore, id: &str) -> Result<()> {
    SessionOpenGuard::acquire(store, id)?.retain();
    Ok(())
}

pub fn clear_open_lock(store: &ProfileStore, id: &str) {
    if valid_id(id) {
        let _ = std::fs::remove_file(open_lock_path(store, id));
    }
}

pub fn session_activities(store: &ProfileStore) -> SessionActivities {
    inspect(store, session_process::snapshot())
}

fn inspect(store: &ProfileStore, snapshot: Snapshot) -> SessionActivities {
    let mut states = BTreeMap::new();
    for process in &snapshot.processes {
        for id in session_process::claimed_sessions(process) {
            if valid_id(&id) {
                states.insert(id, SessionActivity::Running);
            }
        }
    }
    // Read only session ownership metadata. Never read job providerEnv or keys.
    for record in session_records(store) {
        let id = record.session_id;
        let Some(process) = snapshot
            .processes
            .iter()
            .find(|p| p.pid == record.pid && session_process::is_agent(&p.name))
        else {
            continue;
        };
        let claimed = session_process::claimed_sessions(process);
        if !claimed.is_empty() && !claimed.iter().any(|claimed| *claimed == id) {
            continue;
        }
        let identity = match (record.proc_start.as_deref(), process.start.as_deref()) {
            (Some(recorded), Some(actual)) => recorded == actual,
            _ => claimed.iter().any(|claimed| claimed == &id),
        };
        if !identity {
            if process.start.is_none() {
                states.entry(id).or_insert(SessionActivity::Unknown);
            }
            continue;
        }
        let state = if record.background {
            let attach_id = record.job_id.unwrap_or_else(|| id.clone());
            SessionActivity::Background { attach_id }
        } else {
            SessionActivity::Running
        };
        states.insert(id, state);
    }
    if let Ok(locks) = std::fs::read_dir(store.root.join("sessions-open")) {
        for entry in locks.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|id| valid_id(id))
            else {
                continue;
            };
            if states.contains_key(id) {
                continue;
            }
            let state = if !snapshot.complete {
                SessionActivity::Unknown
            } else {
                let modified = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                if SystemTime::now()
                    .duration_since(modified)
                    .unwrap_or_default()
                    < Duration::from_secs(60)
                {
                    SessionActivity::Starting
                } else {
                    // A concurrently replaced lock must survive this stale snapshot.
                    if path.metadata().and_then(|m| m.modified()).ok() == Some(modified) {
                        let _ = std::fs::remove_file(&path);
                    }
                    SessionActivity::Closed
                }
            };
            states.insert(id.to_string(), state);
        }
    }
    SessionActivities {
        states,
        complete: snapshot.complete,
    }
}

pub fn session_is_open(store: &ProfileStore, id: &str) -> bool {
    session_activities(store).get(id).is_open()
}
pub fn open_session_ids(store: &ProfileStore) -> HashSet<String> {
    session_activities(store).open_ids()
}

// ---------------------------------------------------------------------------
// Registry records + takeover: a window killed mid-session (VS Code closed
// unexpectedly) leaves its CLI running with a dead shell above it. The
// resume path stops that stale owner instead of failing forever.
// ---------------------------------------------------------------------------

/// One claude registry record: `.claude/sessions/*.json` under a profile
/// home — the live session → process mapping Claude writes while running.
struct SessionRecord {
    session_id: String,
    pid: u32,
    proc_start: Option<String>,
    background: bool,
    job_id: Option<String>,
}

/// Every registry record across every pool root (a home left in the 0.4.9
/// `runtime/` dir still owns its running session). Read-only: never the job
/// providerEnv or keys. Corrupt / foreign records are skipped.
fn session_records(store: &ProfileStore) -> Vec<SessionRecord> {
    let _ = store.ensure_runtime_root(); // migrate a 0.4.9 `runtime/` root once
    let mut out = Vec::new();
    for root in store.pool_roots() {
        let Ok(profiles) = std::fs::read_dir(&root) else {
            continue;
        };
        for profile in profiles.flatten() {
            let Ok(records) = std::fs::read_dir(profile.path().join(".claude/sessions")) else {
                continue;
            };
            for record in records.flatten() {
                if record.path().extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                let Some(value) = std::fs::read_to_string(record.path())
                    .ok()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                else {
                    continue;
                };
                let Some(session_id) = value["sessionId"].as_str().filter(|id| valid_id(id)) else {
                    continue;
                };
                let Some(pid) = value["pid"].as_u64().and_then(|p| u32::try_from(p).ok()) else {
                    continue;
                };
                out.push(SessionRecord {
                    session_id: session_id.to_string(),
                    pid,
                    proc_start: value["procStart"].as_str().map(str::to_string),
                    background: matches!(value["kind"].as_str(), Some("bg" | "background")),
                    job_id: value["jobId"]
                        .as_str()
                        .filter(|id| valid_id(id))
                        .map(str::to_string),
                });
            }
        }
    }
    out
}

/// What a takeover stopped — logged, never shown raw.
#[derive(Debug, Default)]
pub struct StoppedOwner {
    /// (pid, name) of every process that was terminated.
    pub killed: Vec<(u32, String)>,
    /// True when a stale open lock had to be removed.
    pub lock_pruned: bool,
}

impl StoppedOwner {
    /// True when nothing had to be stopped (the session was already free).
    pub fn is_empty(&self) -> bool {
        self.killed.is_empty() && !self.lock_pruned
    }
    /// One line for the log: "claude.exe (pid 4242), pruned a stale open lock".
    pub fn describe(&self) -> String {
        let mut parts: Vec<String> = self
            .killed
            .iter()
            .map(|(pid, name)| format!("{name} (pid {pid})"))
            .collect();
        // A takeover stops a whole process tree; the note stays readable.
        if parts.len() > 3 {
            let extra = parts.len() - 3;
            parts.truncate(3);
            parts.push(format!("+{extra} more"));
        }
        if self.lock_pruned {
            parts.push(crate::lang::t("清掉了过期的打开锁", "pruned a stale open lock").into());
        }
        parts.join(", ")
    }
}

/// Take over a session whose recorded owner is stale: stop the orphaned
/// owner processes and prune the launch lock, so the session reopens instead
/// of failing forever with "session already open" — the dead loop a killed
/// window used to leave behind.
///
/// Returns `Some(report)` when the caller may proceed with a fresh resume
/// (even when nothing had to be killed: an unverifiable session with no
/// owner is resumable), `None` when a live, hosted owner still holds it.
pub fn stop_stale_owner(store: &ProfileStore, id: &str) -> Option<StoppedOwner> {
    stop_stale_owner_with(store, id, &session_process::snapshot())
}

/// The takeover against a given snapshot (tests inject one; the public
/// entrypoint always scans the live process table).
pub(crate) fn stop_stale_owner_with(
    store: &ProfileStore,
    id: &str,
    snapshot: &Snapshot,
) -> Option<StoppedOwner> {
    let mut report = StoppedOwner::default();

    // Owner candidates: (a) processes whose command line claims the id,
    // (b) live claude registry records pointing at the id (a background or
    // freshly started session whose command line carries no resume flag).
    let mut owners: Vec<u32> = Vec::new();
    for process in &snapshot.processes {
        if session_process::claimed_sessions(process)
            .iter()
            .any(|c| c == id)
            && !owners.contains(&process.pid)
        {
            owners.push(process.pid);
        }
    }
    for record in session_records(store) {
        if record.session_id != id {
            continue;
        }
        let Some(process) = snapshot
            .processes
            .iter()
            .find(|p| p.pid == record.pid && session_process::is_agent(&p.name))
        else {
            continue;
        };
        // A record whose process was recycled (start time disagrees) is stale.
        if let (Some(recorded), Some(actual)) =
            (record.proc_start.as_deref(), process.start.as_deref())
        {
            if recorded != actual {
                continue;
            }
        }
        if !owners.contains(&record.pid) {
            owners.push(record.pid);
        }
    }
    crate::logging::info(&format!("takeover {id}: owners {owners:?}"));

    // Stop EVERY recorded owner — a new open takes the session over, and
    // "hosted vs orphaned" is not a distinction worth adjudicating here: a
    // VS Code window that closed unexpectedly leaves the old CLI alive
    // under a persistent server pty (its chain reaches systemd with every
    // process alive, yet the window the user sees is long gone). The stop
    // covers the owner's whole subtree (killing the npm shim must not leave
    // the native CLI writing the transcript) and the agent-switch launchers
    // in its ancestry.
    for pid in owners.clone() {
        let (_, launchers) = session_process::orphan_chain(&snapshot.processes, pid);
        let mut stops: Vec<u32> = Vec::new();
        let mut seen = HashSet::new();
        for stop in session_process::descendant_tree(&snapshot, pid)
            .into_iter()
            .chain(launchers)
        {
            if seen.insert(stop) {
                stops.push(stop);
            }
        }
        for stop in stops {
            let name = snapshot
                .processes
                .iter()
                .find(|p| p.pid == stop)
                .map(|p| p.name.clone())
                .unwrap_or_default();
            if session_process::kill_process(stop) {
                report.killed.push((stop, name.clone()));
                crate::logging::info(&format!("takeover {id}: stopped {name} (pid {stop})"));
            } else {
                crate::logging::info(&format!(
                    "takeover {id}: {name} (pid {stop}) survived the stop"
                ));
            }
        }
    }

    // The open lock belongs to this session's launch. Prune it when its
    // launcher died (otherwise it blocks every reopen for the whole 60 s
    // grace) or an owner had to be stopped.
    let lock_path = open_lock_path(store, id);
    if lock_path.exists() {
        let launcher_gone = read_lock_launcher_pid(&lock_path)
            .map(|pid| !session_process::is_alive(pid))
            .unwrap_or(true);
        if !report.killed.is_empty() || launcher_gone {
            if std::fs::remove_file(&lock_path).is_ok() {
                report.lock_pruned = true;
            }
        }
    }

    if report.is_empty() && !owners.is_empty() {
        // Every owner is alive and hosted by a live terminal — the session is
        // genuinely open somewhere; the caller keeps its "already open"
        // error instead of silently starting a second writer.
        return None;
    }
    Some(report)
}

/// The `launcher_pid` of an open lock. None for locks written before the
/// field existed — treated as gone, so an old lock never blocks a takeover.
fn read_lock_launcher_pid(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| {
            v["launcher_pid"]
                .as_u64()
                .and_then(|p| u32::try_from(p).ok())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_process::Process;
    fn store() -> ProfileStore {
        ProfileStore {
            root: std::env::temp_dir().join(format!("as-activity-{}", uuid::Uuid::new_v4())),
        }
    }
    fn record(store: &ProfileStore, start: &str) {
        let dir = store.runtime_dir().join("p/.claude/sessions");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("42.json"), serde_json::json!({"pid":42,"procStart":start,"sessionId":"current","kind":"bg","jobId":"current"}).to_string()).unwrap();
    }
    fn snapshot() -> Snapshot {
        Snapshot {
            complete: true,
            processes: vec![Process {
                pid: 42,
                name: "claude.exe".into(),
                parent: None,
                start: Some("100".into()),
                command: Some("claude --session-id current --fork-session --resume source".into()),
            }],
        }
    }
    #[test]
    fn background_without_an_agent_switch_lock_is_attachable_and_source_is_closed() {
        let store = store();
        record(&store, "100");
        let activity = inspect(&store, snapshot());
        assert_eq!(
            activity.get("current"),
            SessionActivity::Background {
                attach_id: "current".into()
            }
        );
        assert_eq!(activity.get("source"), SessionActivity::Closed);
        let _ = std::fs::remove_dir_all(store.root);
    }
    #[test]
    fn reused_pid_does_not_make_a_stale_background_record_attachable() {
        let store = store();
        record(&store, "99");
        assert_eq!(
            inspect(&store, snapshot()).get("current"),
            SessionActivity::Running
        );
        let mut unrelated = snapshot();
        unrelated.processes[0].command = Some("claude --session-id unrelated".into());
        assert_eq!(
            inspect(&store, unrelated).get("current"),
            SessionActivity::Closed
        );
        let _ = std::fs::remove_dir_all(store.root);
    }
    #[test]
    fn failed_scan_is_unknown_and_never_prunes_or_allows_double_resume() {
        let store = store();
        mark_session_open(&store, "test").unwrap();
        let file = std::fs::File::options()
            .write(true)
            .open(open_lock_path(&store, "test"))
            .unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(120))
            .unwrap();
        let result = inspect(
            &store,
            Snapshot {
                complete: false,
                processes: vec![],
            },
        );
        assert_eq!(result.get("test"), SessionActivity::Unknown);
        assert_eq!(result.get("no-lock"), SessionActivity::Unknown);
        assert!(open_lock_path(&store, "test").exists());
        let _ = std::fs::remove_dir_all(store.root);
    }
    #[test]
    fn failed_launch_rolls_back_and_an_old_guard_cannot_remove_a_new_lock() {
        let store = store();
        let first = SessionOpenGuard::acquire(&store, "test").unwrap();
        assert!(SessionOpenGuard::acquire(&store, "test").is_err());
        clear_open_lock(&store, "test");
        let second = SessionOpenGuard::acquire(&store, "test").unwrap();
        drop(first);
        assert!(open_lock_path(&store, "test").exists());
        drop(second);
        assert!(!open_lock_path(&store, "test").exists());
        assert!(SessionOpenGuard::acquire(&store, "../escape").is_err());
        let _ = std::fs::remove_dir_all(store.root);
    }
    fn proc(
        pid: u32,
        name: &str,
        parent: Option<u32>,
        start: Option<&str>,
        command: Option<&str>,
    ) -> Process {
        Process {
            pid,
            name: name.into(),
            parent,
            start: start.map(str::to_string),
            command: command.map(str::to_string),
        }
    }

    /// An orphaned owner (its shell died with the window) is stopped and the
    /// launch lock pruned — the reopen succeeds instead of dead-looping.
    #[test]
    fn takeover_stops_an_orphaned_owner_and_prunes_the_lock() {
        let store = store();
        std::fs::create_dir_all(store.root.join("sessions-open")).unwrap();
        std::fs::write(
            open_lock_path(&store, "stale"),
            serde_json::json!({"opened_at": 0, "launch_id": "x", "launcher_pid": 999999999})
                .to_string(),
        )
        .unwrap();
        // claude.exe claims "stale"; its shell died with the window. The
        // pids sit above every platform's pid space and just below
        // i32::MAX: a low pid could name a live process (the test harness
        // itself in a small container), and libc's pid_t is i32 — a pid
        // above it would cast negative and `kill(-1, …)` would signal
        // every process, the harness included.
        let (owner, dead_shell) = (2_147_483_650u32, 2_147_483_651);
        let snap = Snapshot {
            complete: true,
            processes: vec![proc(
                owner,
                "claude.exe",
                Some(dead_shell),
                Some("100"),
                Some("claude --resume stale"),
            )],
        };
        let report = stop_stale_owner_with(&store, "stale", &snap).expect("proceed");
        assert!(report.killed.iter().any(|(pid, _)| *pid == owner));
        assert!(report.lock_pruned);
        assert!(!open_lock_path(&store, "stale").exists());
        let _ = std::fs::remove_dir_all(store.root);
    }

    /// A live terminal emulator in the ancestry no longer protects the
    /// owner: a new open takes the session over — the owner, its whole
    /// subtree and the agent-switch launchers in its chain are stopped,
    /// while the terminal's own chain stays alive.
    #[test]
    fn takeover_stops_a_hosted_owner_too() {
        let store = store();
        // Pids just below i32::MAX: dead on every platform (above any pid
        // space, so each kill reports success), and POSITIVE — pid_t is
        // i32, so a u32::MAX pid would cast negative and `kill(-1, …)`
        // would signal every process, the test harness included.
        let (owner, launcher, shell, term, child, grandchild) = (
            2_147_483_640u32,
            2_147_483_641,
            2_147_483_642,
            2_147_483_643,
            2_147_483_644,
            2_147_483_645,
        );
        let snap = Snapshot {
            complete: true,
            processes: vec![
                proc(
                    owner,
                    "claude.exe",
                    Some(launcher),
                    Some("100"),
                    Some("claude --resume hosted"),
                ),
                proc(launcher, "agent-switch.exe", Some(shell), Some("95"), None),
                proc(shell, "powershell.exe", Some(term), Some("90"), None),
                proc(term, "WindowsTerminal.exe", Some(1), Some("50"), None),
                proc(child, "codex.exe", Some(owner), Some("101"), None), // the owner's child
                proc(grandchild, "codex.exe", Some(child), Some("102"), None), // its grandchild
            ],
        };
        let report = stop_stale_owner_with(&store, "hosted", &snap).expect("proceed");
        let killed: Vec<u32> = report.killed.iter().map(|(pid, _)| *pid).collect();
        // The owner, its whole subtree and the launcher in the chain.
        assert!(killed.contains(&owner), "owner: {killed:?}");
        assert!(killed.contains(&child), "child: {killed:?}");
        assert!(killed.contains(&grandchild), "grandchild: {killed:?}");
        assert!(killed.contains(&launcher), "launcher: {killed:?}");
        // The terminal's own chain is NOT killed.
        assert!(!killed.contains(&shell), "powershell must live: {killed:?}");
        assert!(!killed.contains(&term), "terminal must live: {killed:?}");
        let _ = std::fs::remove_dir_all(store.root);
    }

    /// A fresh lock whose launcher is still alive means "starting" — the
    /// takeover leaves it alone.
    #[test]
    fn takeover_keeps_a_lock_whose_launcher_is_alive() {
        let store = store();
        std::fs::create_dir_all(store.root.join("sessions-open")).unwrap();
        std::fs::write(
            open_lock_path(&store, "starting"),
            serde_json::json!({"opened_at": 0, "launch_id": "x", "launcher_pid": std::process::id()})
                .to_string(),
        )
        .unwrap();
        let snap = Snapshot {
            complete: true,
            processes: vec![],
        };
        let report = stop_stale_owner_with(&store, "starting", &snap).expect("proceeds to acquire");
        assert!(report.is_empty());
        assert!(open_lock_path(&store, "starting").exists());
        let _ = std::fs::remove_dir_all(store.root);
    }

    /// A lock whose launcher died (the window was killed) is pruned even
    /// when no owner process survives — the 60 s grace no longer applies.
    #[test]
    fn takeover_prunes_a_lock_whose_launcher_died() {
        let store = store();
        std::fs::create_dir_all(store.root.join("sessions-open")).unwrap();
        // A definitely-dead pid: far above every platform's pid space, so
        // no recycled process can answer for it (a just-reaped pid could).
        let dead_pid = 999_999_999u32;
        std::fs::write(
            open_lock_path(&store, "orphan-lock"),
            serde_json::json!({"opened_at": 0, "launch_id": "x", "launcher_pid": dead_pid})
                .to_string(),
        )
        .unwrap();
        let snap = Snapshot {
            complete: true,
            processes: vec![],
        };
        let report = stop_stale_owner_with(&store, "orphan-lock", &snap).expect("proceed");
        assert!(report.lock_pruned);
        assert!(!open_lock_path(&store, "orphan-lock").exists());
        let _ = std::fs::remove_dir_all(store.root);
    }

    #[test]
    fn failed_cli_releases_its_lock_even_if_the_terminal_remains_open() {
        let store = store();
        let guard = SessionOpenGuard::acquire(&store, "failed").unwrap();
        #[cfg(windows)]
        let (path, contents) = (
            store.root.join("failure.ps1"),
            "& $env:ComSpec /D /C 'exit 23'\n",
        );
        #[cfg(not(windows))]
        let (path, contents) = (
            store.root.join("failure.sh"),
            "#!/bin/sh\nexec '/bin/sh' '-c' 'exit 23'\n",
        );
        std::fs::write(&path, contents).unwrap();
        guard.wrap_script(&path).unwrap();
        guard.retain();
        #[cfg(windows)]
        let result = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&path)
            .status()
            .unwrap();
        #[cfg(not(windows))]
        let result = std::process::Command::new("sh")
            .arg(&path)
            .status()
            .unwrap();
        let _ = result;
        assert!(!open_lock_path(&store, "failed").exists());
        #[cfg(windows)]
        {
            // PowerShell terminating errors must also run the finally block.
            let guard = SessionOpenGuard::acquire(&store, "failed").unwrap();
            std::fs::write(&path, "throw 'simulated startup error'\n").unwrap();
            guard.wrap_script(&path).unwrap();
            guard.retain();
            let result = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
                .arg(&path)
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(!result.success());
            assert!(!open_lock_path(&store, "failed").exists());
        }
        let _ = std::fs::remove_dir_all(store.root);
    }
}
