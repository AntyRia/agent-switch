//! Only agent processes can own transcripts. Terminal hosts and shell command
//! lines can retain a session id long after its tab or CLI has exited.
//!
//! Every snapshot also carries the FULL pid → (name, parent) map, so a
//! session's owner can be checked for orphanhood: a window killed mid-session
//! (VS Code closed unexpectedly) leaves its CLI running with a dead shell
//! above it, and the resume path must be able to stop that stale owner
//! instead of failing forever with "session already open".

#[derive(Debug, Clone)]
pub(crate) struct Process {
    pub pid: u32,
    pub name: String,
    /// The recorded parent pid (ToolHelp `th32ParentProcessID` / `ps` ppid).
    /// None = no parent recorded (top of the tree or already reparented).
    pub parent: Option<u32>,
    /// Creation time (FILETIME decimal on Windows, /proc starttime on Linux).
    /// Fetched for DETAIL processes only — it feeds the pid-recycling guard
    /// in [`orphan_chain`].
    pub start: Option<String>,
    /// Full command line (DETAIL processes only).
    pub command: Option<String>,
}

pub(crate) struct Snapshot {
    pub processes: Vec<Process>,
    pub complete: bool,
}

pub(crate) fn is_agent(name: &str) -> bool {
    is_exact_agent_bin(name) || is_node_bin(name)
}

/// True for the dedicated `claude` / `codex` executables (excluding generic `node`).
fn is_exact_agent_bin(name: &str) -> bool {
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    matches!(name.as_str(), "claude" | "codex")
        || name.starts_with("claude.exe")
        || name.starts_with("codex.exe")
}

fn is_node_bin(name: &str) -> bool {
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    matches!(name.as_str(), "node" | "node.exe")
}

/// The terminal emulators themselves — the window. A live emulator ancestor
/// means the session is still visibly hosted somewhere (see
/// [`orphan_chain`]).
fn is_emulator(name: &str) -> bool {
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    matches!(
        name.as_str(),
        "conhost"
            | "conhost.exe"
            | "openconsole"
            | "openconsole.exe"
            | "windowsterminal"
            | "windowsterminal.exe"
            | "wt"
            | "wt.exe"
            | "terminal"
            | "terminal-bundle"
            | "gnome-terminal-server"
            | "konsole"
            | "xterm"
            | "xterm.exe"
            | "alacritty"
            | "kitty"
            | "wezterm"
            | "wezterm.exe"
    )
}

/// The shells and relays in front of a CLI: transparent for the ancestry
/// walk (they are wrappers, not the window the user sees).
fn is_shell(name: &str) -> bool {
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    matches!(
        name.as_str(),
        "powershell"
            | "powershell.exe"
            | "pwsh"
            | "pwsh.exe"
            | "cmd"
            | "cmd.exe"
            | "wslhost"
            | "wslhost.exe"
            | "wslrelay"
            | "wslrelay.exe"
            | "bash"
            | "bash.exe"
            | "sh"
            | "sh.exe"
            | "zsh"
            | "zsh.exe"
    )
}

/// A process that can host an agent-switch CLI: the terminal (or the shell,
/// conhost or WSL relay in front of it) the launcher opens the start
/// scripts in. Used to find the hosts of sessions a pool migration must
/// stop — their command lines carry the session id and the home path.
pub(crate) fn is_terminal_host(name: &str) -> bool {
    is_emulator(name) || is_shell(name)
}

/// The agent-switch binaries themselves. A CLI run spawns its engine as a
/// child, so an orphaned engine's ancestry walk passes through the launcher;
/// a dead terminal orphans the whole chain and the launcher is stopped with
/// the session it took over.
fn is_launcher(name: &str) -> bool {
    let name = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    matches!(
        name.as_str(),
        "agent-switch" | "agent-switch.exe" | "ags" | "ags.exe"
    )
}

/// Processes whose creation time and command line are worth fetching (the
/// expensive per-process work): the agents (ownership claims) and the
/// terminal hosts (the pool stop step matches their command lines). The
/// agent-switch launchers only need their creation time (the pid-recycling
/// guard); everything else is listed by pid / name / parent only — enough
/// for the ancestry walk, and cheap enough to scan every process on every
/// pool poll.
fn is_detail(name: &str) -> bool {
    is_agent(name) || is_terminal_host(name)
}

/// `complete` tracks the AGENT command lines only: an unreadable host or
/// launcher command line must not flip it — the ownership scan (and its
/// conservative "unknown" verdicts) depends solely on the agents being
/// readable, exactly as before the full-list snapshots.

/// Preserve quoted paths and backslashes; only actual CLI argument values
/// identify a session. A prompt mentioning an id is never an ownership claim.
fn words(command: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    for ch in command.chars() {
        if Some(ch) == quote {
            quote = None;
        } else if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if quote.is_none() && ch.is_whitespace() {
            if !word.is_empty() {
                args.push(std::mem::take(&mut word));
            }
        } else {
            word.push(ch);
        }
    }
    if !word.is_empty() {
        args.push(word);
    }
    args
}

pub(crate) fn claimed_sessions(process: &Process) -> Vec<String> {
    if !is_agent(&process.name) {
        return Vec::new();
    }
    let args = words(process.command.as_deref().unwrap_or_default());
    let name = process.name.to_ascii_lowercase();
    if matches!(name.as_str(), "node" | "node.exe")
        && !args.get(1).is_some_and(|s| {
            let s = s.replace('\\', "/").to_ascii_lowercase();
            s.contains("/claude-code/") || s.contains("/codex/")
        })
    {
        return Vec::new();
    }
    let value = |flag: &str| -> Option<String> {
        args.iter().enumerate().find_map(|(i, arg)| {
            arg.strip_prefix(&format!("{flag}="))
                .map(str::to_string)
                .or_else(|| (arg == flag).then(|| args.get(i + 1).cloned()).flatten())
        })
    };
    // A fork reads its source transcript but writes to its own new session.
    if let Some(id) = value("--session-id") {
        return vec![id];
    }
    if args.iter().any(|a| a == "--fork-session") {
        return Vec::new();
    }
    let id = value("--resume").or_else(|| value("resume"));
    id.map(|id| {
        let id = id.rsplit(['/', '\\']).next().unwrap_or(&id);
        vec![id.strip_suffix(".jsonl").unwrap_or(id).to_string()]
    })
    .unwrap_or_default()
}

/// The full process snapshot: EVERY process by pid / name / parent, with the
/// creation time and command line fetched for the detail set
/// ([`is_detail`]: agents, terminal hosts, the agent-switch launchers).
///
/// [`snapshot`] and [`snapshot_all`] are the same scan now — the ancestry
/// walk needs the complete pid map, and the ownership consumers
/// (`claimed_sessions`, the registry scan, the pool stop step) already
/// filter by name themselves.
pub(crate) fn snapshot() -> Snapshot {
    all_processes()
}

pub(crate) fn snapshot_all() -> Snapshot {
    all_processes()
}

#[cfg(windows)]
fn all_processes() -> Snapshot {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryInformationProcess(
            handle: *mut c_void,
            class: u32,
            buffer: *mut c_void,
            length: u32,
            returned: *mut u32,
        ) -> i32;
    }
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum: u16,
        buffer: *const u16,
    }
    let mut result = Snapshot {
        processes: Vec::new(),
        complete: true,
    };
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            result.complete = false;
            return result;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut entry);
        if ok == 0 {
            result.complete = false;
        }
        while ok != 0 {
            let end = entry
                .szExeFile
                .iter()
                .position(|ch| *ch == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
            // The parent pid comes free from ToolHelp — no extra handle.
            let parent = (entry.th32ParentProcessID != 0).then(|| entry.th32ParentProcessID);
            let mut process = Process {
                pid: entry.th32ProcessID,
                name,
                parent,
                start: None,
                command: None,
            };
            // Agents + terminal hosts get the start time and command line;
            // the agent-switch launchers only their start time (the
            // pid-recycling guard in orphan_chain).
            let detail = is_detail(&process.name);
            if detail || is_launcher(&process.name) {
                let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process.pid);
                if !handle.is_null() {
                    let mut creation: FILETIME = std::mem::zeroed();
                    let mut exit: FILETIME = std::mem::zeroed();
                    let mut kernel: FILETIME = std::mem::zeroed();
                    let mut user: FILETIME = std::mem::zeroed();
                    if GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user)
                        != 0
                    {
                        process.start = Some(
                            (((creation.dwHighDateTime as u64) << 32)
                                | creation.dwLowDateTime as u64)
                                .to_string(),
                        );
                    }
                    if detail {
                        // ProcessCommandLineInformation returns a local UNICODE_STRING.
                        // This avoids undocumented PEB offsets and preserves Chinese paths.
                        let mut length = 0;
                        NtQueryInformationProcess(handle, 60, std::ptr::null_mut(), 0, &mut length);
                        if length > 0 && length <= 131072 {
                            let mut buffer = vec![
                                0usize;
                                (length as usize)
                                    .div_ceil(std::mem::size_of::<usize>())
                            ];
                            if NtQueryInformationProcess(
                                handle,
                                60,
                                buffer.as_mut_ptr().cast(),
                                length,
                                &mut length,
                            ) == 0
                            {
                                let text = &*buffer.as_ptr().cast::<UnicodeString>();
                                let begin = buffer.as_ptr() as usize;
                                let end = begin + buffer.len() * std::mem::size_of::<usize>();
                                let address = text.buffer as usize;
                                if text.length % 2 == 0
                                    && address >= begin
                                    && address.saturating_add(text.length as usize) <= end
                                {
                                    process.command =
                                        Some(String::from_utf16_lossy(std::slice::from_raw_parts(
                                            text.buffer,
                                            text.length as usize / 2,
                                        )));
                                }
                            }
                        }
                    }
                    CloseHandle(handle);
                }
                // Only dedicated agent executables (claude/codex) or readable
                // handles that unexpectedly failed to yield a command line flip
                // `complete` to false. An unrelated elevated `node.exe`
                // (OpenProcess -> ERROR_ACCESS_DENIED) must NOT lock out every
                // closed session on the machine as `Unknown`.
                if process.command.is_none() && is_exact_agent_bin(&process.name) {
                    result.complete = false;
                }
            }
            result.processes.push(process);
            ok = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
    }
    result
}

#[cfg(not(windows))]
fn all_processes() -> Snapshot {
    // macOS comm may contain a full executable path with spaces. ucomm is
    // the basename, keeping the leading columns unambiguous.
    #[cfg(target_os = "macos")]
    let columns = "pid=,ppid=,ucomm=,args=";
    #[cfg(not(target_os = "macos"))]
    let columns = "pid=,ppid=,comm=,args=";
    let output = std::process::Command::new("ps")
        .args(["-eo", columns])
        .output();
    let Ok(output) = output else {
        return Snapshot {
            processes: Vec::new(),
            complete: false,
        };
    };
    if !output.status.success() {
        return Snapshot {
            processes: Vec::new(),
            complete: false,
        };
    }
    let processes = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let parent = fields
                .next()
                .and_then(|p| p.parse::<u32>().ok())
                .filter(|p| *p != 0);
            let name = fields.next()?.to_string();
            let detail = is_detail(&name);
            #[cfg(target_os = "linux")]
            let start = if detail || is_launcher(&name) {
                std::fs::read_to_string(format!("/proc/{pid}/stat"))
                    .ok()
                    .and_then(|s| {
                        s.rsplit_once(')')
                            .and_then(|(_, rest)| rest.split_whitespace().nth(19))
                            .map(str::to_string)
                    })
            } else {
                None
            };
            #[cfg(not(target_os = "linux"))]
            let start = None;
            Some(Process {
                pid,
                name,
                parent,
                start,
                command: detail.then(|| fields.collect::<Vec<_>>().join(" ")),
            })
        })
        .collect();
    Snapshot {
        processes,
        complete: true,
    }
}

/// Whether a pid still names a live process (the open lock's launcher check).
pub(crate) fn is_alive(pid: u32) -> bool {
    !is_gone(pid)
}

fn start_value(start: &str) -> u128 {
    start.trim().parse().unwrap_or(0)
}

/// Every process in the subtree rooted at `root` (root first, then its
/// descendants). An agent CLI is a process TREE — the npm shim, the native
/// binary it spawns, the app-server daemon, tool children — and a takeover
/// must stop the whole tree, not just the claimed process: killing the
/// shim alone would leave the real worker writing the transcript.
pub(crate) fn descendant_tree(snapshot: &Snapshot, root: u32) -> Vec<u32> {
    let mut children: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for p in &snapshot.processes {
        if let Some(pp) = p.parent {
            children.entry(pp).or_default().push(p.pid);
        }
    }
    let mut out = vec![root];
    let mut stack = vec![root];
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    seen.insert(root);
    while let Some(cur) = stack.pop() {
        if let Some(kids) = children.get(&cur) {
            for kid in kids {
                if seen.insert(*kid) {
                    out.push(*kid);
                    stack.push(*kid);
                }
            }
        }
    }
    out
}

/// Walk a process's ancestor chain and decide whether it still has a live
/// terminal hosting it. Returns `(orphaned, launchers)`:
///
/// - **hosted** — a live terminal emulator (the window) is an ancestor.
/// - **orphaned** — the chain hits a dead pid (its window/pty died — the
///   "VS Code closed unexpectedly" case) or a recycled pid before any
///   emulator.
///
/// `launchers` are the live agent-switch/ags ancestors found on the way —
/// returned for BOTH verdicts: they belong to the session's own process
/// tree, so a takeover stops them alongside the owner (a hosted stop still
/// collects them). The verdict itself only feeds the caller's bookkeeping;
/// the resume path stops every recorded owner either way.
///
/// A chain that stays alive to the top of the tree without an emulator
/// (VS Code's pty host, a daemon parent, a persistent server pty) counts as
/// hosted — the walk cannot name that window. A pid recycled by the OS is
/// caught by comparing creation times: a "parent" that started AFTER the
/// session cannot be its real parent.
pub(crate) fn orphan_chain(processes: &[Process], pid: u32) -> (bool, Vec<u32>) {
    let by_pid: std::collections::HashMap<u32, &Process> =
        processes.iter().map(|p| (p.pid, p)).collect();
    let Some(root) = by_pid.get(&pid) else {
        return (true, Vec::new());
    };
    let root_start = root.start.as_deref();
    let mut cur = pid;
    let mut launchers: Vec<u32> = Vec::new();
    for _ in 0..32 {
        let Some(p) = by_pid.get(&cur) else {
            return (true, launchers); // dead or unknown ancestor → orphaned
        };
        if is_emulator(&p.name) {
            // A live window hosts it — but the launchers collected on the
            // way belong to this session's tree and come back with it.
            return (false, launchers);
        }
        if let (Some(child), Some(parent)) = (root_start, p.start.as_deref()) {
            if start_value(parent) > start_value(child) {
                return (true, launchers); // recycled pid → the real parent died
            }
        }
        if is_launcher(&p.name) {
            launchers.push(cur);
        }
        match p.parent {
            Some(pp) if pp != 0 && pp != cur => cur = pp,
            // Top of the tree, all alive → hosted (an unnameable terminal,
            // e.g. VS Code's pty host, or a daemon parent).
            _ => return (false, launchers),
        }
    }
    (false, launchers) // walked out of depth without a verdict → hosted
}

/// Send a best-effort termination signal without waiting (used by both
/// `kill_process` and `kill_processes_batch`). Returns `Ok(true)` if the
/// process was already gone, `Ok(false)` if a signal was delivered and the
/// caller should wait, or `Err(())` if termination was refused (e.g.
/// access denied / invalid pid).
fn signal_terminate(pid: u32) -> Result<bool, ()> {
    if pid <= 1 || pid > i32::MAX as u32 {
        return Err(());
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, TerminateProcess, PROCESS_TERMINATE,
        };
        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if handle.is_null() {
                // ERROR_ACCESS_DENIED (5) means the process is STILL ALIVE
                // (e.g. elevated); only report "already gone" when is_gone confirms it.
                return if is_gone(pid) { Ok(true) } else { Err(()) };
            }
            let killed = TerminateProcess(handle, 1) != 0;
            CloseHandle(handle);
            if !killed {
                return if is_gone(pid) { Ok(true) } else { Err(()) };
            }
            Ok(false)
        }
    }
    #[cfg(not(windows))]
    {
        // libc::kill — NOT the external `kill` binary.
        let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
        if rc != 0 && is_gone(pid) {
            return Ok(true);
        }
        Ok(false)
    }
}

/// Best-effort terminate (the pool migration stop step). Returns true when
/// the process is gone afterwards; a process that survived is reported so
/// the caller can retry — never an error.
pub(crate) fn kill_process(pid: u32) -> bool {
    match signal_terminate(pid) {
        Ok(true) => true,
        Ok(false) => {
            std::thread::sleep(std::time::Duration::from_millis(400));
            is_gone(pid)
        }
        Err(()) => false,
    }
}

/// Best-effort batch terminate: delivers signals to every pid first, then
/// waits ONCE (up to 400 ms, polling every 50 ms) instead of sleeping 400 ms
/// per process sequentially. Returns the subset of pids confirmed gone.
pub(crate) fn kill_processes_batch(pids: &[u32]) -> Vec<u32> {
    let mut gone = Vec::new();
    let mut waiting = Vec::new();
    for &pid in pids {
        match signal_terminate(pid) {
            Ok(true) => gone.push(pid),
            Ok(false) => waiting.push(pid),
            Err(()) => {}
        }
    }
    if !waiting.is_empty() {
        for _ in 0..8 {
            waiting.retain(|&pid| {
                if is_gone(pid) {
                    gone.push(pid);
                    false
                } else {
                    true
                }
            });
            if waiting.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        for pid in waiting {
            if is_gone(pid) {
                gone.push(pid);
            }
        }
    }
    gone
}

#[cfg(target_os = "linux")]
fn is_gone(pid: u32) -> bool {
    // /proc membership — a zombie keeps its entry until reaped, exactly
    // like `kill -0` succeeding for one; no external command involved.
    !std::path::Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(all(unix, not(target_os = "linux")))]
fn is_gone(pid: u32) -> bool {
    if pid <= 1 || pid > i32::MAX as u32 {
        return true;
    }
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return false;
    }
    // EPERM means the process exists (owned by another user); ESRCH means gone.
    std::io::Error::last_os_error().raw_os_error() != Some(libc::EPERM)
}

#[cfg(windows)]
fn is_gone(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    if pid == 0 {
        return true;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // ERROR_ACCESS_DENIED means the process IS alive (just elevated).
            return std::io::Error::last_os_error().raw_os_error()
                != Some(ERROR_ACCESS_DENIED as i32);
        }
        CloseHandle(handle);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn claims(name: &str, command: &str) -> Vec<String> {
        claimed_sessions(&Process {
            pid: 1,
            name: name.into(),
            parent: None,
            start: None,
            command: Some(command.into()),
        })
    }
    fn proc(pid: u32, name: &str, parent: Option<u32>, start: Option<&str>) -> Process {
        Process {
            pid,
            name: name.into(),
            parent,
            start: start.map(str::to_string),
            command: None,
        }
    }
    #[test]
    fn hosts_prompts_and_fork_sources_never_own_a_session() {
        for name in ["WindowsTerminal.exe", "powershell.exe", "cmd.exe"] {
            assert!(claims(name, "host --resume original").is_empty());
        }
        assert!(claims("claude.exe", "claude --fork-session --resume original").is_empty());
        assert_eq!(
            claims(
                "claude.exe",
                "claude --session-id new --fork-session --resume original"
            ),
            ["new"]
        );
        assert!(claims("claude.exe", "claude 'please explain original'").is_empty());
        assert!(claims("node.exe", "node unrelated.js --resume original").is_empty());
    }
    #[test]
    fn session_arguments_support_quoted_unicode_paths_and_equal_flags() {
        assert_eq!(
            claims(
                "claude.exe",
                r#""C:\中文 路径\claude.exe" --resume "D:\会话 记录\original.jsonl""#
            ),
            ["original"]
        );
        assert_eq!(claims("claude", "claude --resume=original"), ["original"]);
        assert_eq!(claims("codex.exe", "codex resume original"), ["original"]);
        assert_eq!(
            claims(
                "node.exe",
                "node /npm/@anthropic-ai/claude-code/cli.js --resume original"
            ),
            ["original"]
        );
        assert!(claims("claude.exe", "claude attach original").is_empty());
    }

    /// A live terminal emulator anywhere in the ancestry → hosted. The
    /// agent-switch launcher in the way is still reported (a takeover stops
    /// it alongside the owner, hosted or not).
    #[test]
    fn orphan_chain_stops_at_a_live_terminal_emulator() {
        let processes = vec![
            proc(10, "claude.exe", Some(9), None),
            proc(9, "agent-switch.exe", Some(8), None),
            proc(8, "powershell.exe", Some(7), None),
            proc(7, "WindowsTerminal.exe", Some(1), None),
        ];
        assert_eq!(orphan_chain(&processes, 10), (false, vec![9]));
    }

    /// The window's shell died (VS Code closed unexpectedly): the chain hits
    /// a dead pid before any emulator → orphaned, and the live launcher in
    /// the way is reported so it is stopped together with the session.
    #[test]
    fn orphan_chain_detects_a_dead_shell_and_collects_live_launchers() {
        let processes = vec![
            proc(10, "claude.exe", Some(9), None),
            proc(9, "agent-switch.exe", Some(8), None),
            // powershell.exe (pid 8) died with the window and is NOT in the list.
        ];
        assert_eq!(orphan_chain(&processes, 10), (true, vec![9]));
    }

    /// A chain that stays alive to the top of the tree without a nameable
    /// terminal (VS Code's pty host, a daemon parent) is hosted, not stale.
    #[test]
    fn orphan_chain_treats_an_alive_unnameable_chain_as_hosted() {
        let processes = vec![
            proc(10, "claude.exe", Some(9), None),
            proc(9, "win-pty-agent.exe", Some(8), None),
            proc(8, "Code.exe", Some(7), None),
            proc(7, "explorer.exe", None, None),
        ];
        assert_eq!(orphan_chain(&processes, 10), (false, vec![]));
    }

    /// A recycled pid: a "parent" that started AFTER the session cannot be
    /// its real parent — the real one died.
    #[test]
    fn orphan_chain_catches_a_recycled_parent_pid() {
        let processes = vec![
            proc(10, "claude.exe", Some(8), Some("500")),
            // pid 8 was reused by a process started after claude.
            proc(8, "cmd.exe", Some(1), Some("900")),
        ];
        assert_eq!(orphan_chain(&processes, 10), (true, vec![]));
    }

    /// A missing root pid is orphaned (nothing in the snapshot owns it).
    #[test]
    fn orphan_chain_of_an_unknown_pid_is_orphaned() {
        let processes = vec![proc(1, "explorer.exe", None, None)];
        assert_eq!(orphan_chain(&processes, 4242), (true, vec![]));
    }
}
