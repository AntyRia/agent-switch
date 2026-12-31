//! Cross-platform terminal detection and the "open this start script in a
//! terminal" logic used by the GUI (and available to any caller).
//!
//! Default behaviour is auto-detect: the first terminal from the per-OS
//! preference list that is on PATH. The user can pin a specific terminal
//! in the settings (an absolute path); it is matched against the known
//! recipes by file name, and a path with no known recipe falls back to
//! the auto-detect list (the caller surfaces that fallback as a warning).
//!
//! Secret env pairs (the per-launch API key) never touch the start script
//! on disk (spec §9): on Windows they are set on the terminal process
//! environment; on macOS a private, one-shot Unix socket passes them to
//! the shell without putting secrets in AppleScript or terminal history.
//! Linux terminal recipes currently use inline environment assignments.

use std::path::Path;

use crate::error::{Error, Result};
use crate::launcher::sanitized_child_env;

/// One terminal known to the launcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalInfo {
    /// Display name (GUI dropdown).
    pub label: String,
    /// Binary name as looked up on PATH.
    pub bin: String,
    /// Resolved absolute path (the user's custom path when pinned).
    pub path: String,
}

/// Outcome of a successful terminal open.
pub struct TerminalOutcome {
    /// Label of the terminal that was actually used.
    pub label: String,
    /// True when the user's configured terminal was not usable and the
    /// launcher fell back to an auto-detected one.
    pub used_fallback: bool,
}

/// The per-OS preference list (auto-detect order).
fn candidates() -> Vec<(&'static str, &'static str)> {
    if cfg!(windows) {
        vec![
            ("wt", "Windows Terminal"),
            ("powershell", "Windows PowerShell"),
            ("cmd", "Command Prompt"),
            ("alacritty", "Alacritty"),
            ("kitty", "Kitty"),
            ("wezterm", "WezTerm"),
            ("conemu", "ConEmu"),
        ]
    } else if cfg!(target_os = "macos") {
        vec![
            ("terminal", "Terminal"),
            ("iterm2", "iTerm2"),
            ("alacritty", "Alacritty"),
            ("kitty", "Kitty"),
            ("wezterm", "WezTerm"),
        ]
    } else {
        vec![
            ("x-terminal-emulator", "Default (x-terminal-emulator)"),
            ("gnome-terminal", "GNOME Terminal"),
            ("konsole", "Konsole"),
            ("xfce4-terminal", "xfce4-terminal"),
            ("alacritty", "Alacritty"),
            ("kitty", "Kitty"),
            ("wezterm", "WezTerm"),
            ("xterm", "XTERM"),
        ]
    }
}

/// macOS terminal apps are not normally exposed as binaries on PATH. Keep
/// the recipe names stable while probing their standard application bundles.
fn macos_app_path(bin: &str) -> Option<&'static str> {
    match bin {
        "terminal" => [
            "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal",
            "/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal",
        ]
        .into_iter()
        .find(|p| Path::new(p).exists()),
        "iterm2" => [
            "/Applications/iTerm.app/Contents/MacOS/iTerm2",
            "/System/Applications/iTerm.app/Contents/MacOS/iTerm2",
        ]
        .into_iter()
        .find(|p| Path::new(p).exists()),
        _ => None,
    }
}

/// All known terminals found on this machine, in preference order.
pub fn detect_terminals() -> Vec<TerminalInfo> {
    let mut out = Vec::new();
    for (bin, label) in candidates() {
        let path = if cfg!(target_os = "macos") {
            macos_app_path(bin).map(Path::new).map(Path::to_path_buf)
        } else {
            None
        }
        .or_else(|| which::which(bin).ok());
        if let Some(path) = path {
            out.push(TerminalInfo {
                label: label.to_string(),
                bin: bin.to_string(),
                path: path.to_string_lossy().into_owned(),
            });
        }
    }
    out
}

/// Strip surrounding whitespace and quotes (e.g. Windows "Copy as path").
fn clean_terminal_path(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s[1..s.len() - 1].trim().to_string()
    } else {
        s.to_string()
    }
}

/// Resolve a macOS `.app` bundle directory to its executable inside
/// `Contents/MacOS/` when the user picked the `.app` from the file dialog.
#[cfg(target_os = "macos")]
fn resolve_macos_bundle_binary(path: &Path, recipe: &str) -> String {
    if !path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("app"))
    {
        return path.to_string_lossy().into_owned();
    }
    let macos_dir = path.join("Contents/MacOS");
    let candidates_in_bundle: &[&str] = match recipe {
        "terminal" => &["Terminal"],
        "iterm2" => &["iTerm2", "iTerm"],
        "alacritty" => &["alacritty", "Alacritty"],
        "kitty" => &["kitty", "Kitty"],
        "wezterm" => &["wezterm", "wezterm-gui", "WezTerm"],
        "ghostty" => &["ghostty", "Ghostty"],
        _ => &[],
    };
    for name in candidates_in_bundle {
        let bin = macos_dir.join(name);
        if bin.is_file() {
            return bin.to_string_lossy().into_owned();
        }
    }
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
        let bin = macos_dir.join(stem);
        if bin.is_file() {
            return bin.to_string_lossy().into_owned();
        }
    }
    path.to_string_lossy().into_owned()
}

/// Match a user-configured terminal path against the known recipes by
/// file name (extension- and, on Windows/macOS, case-insensitive).
/// Handles common real-world executable names (`pwsh.exe`,
/// `WindowsTerminal.exe`, `wezterm-gui.exe`, `ConEmu64.exe`, `git-bash.exe`,
/// `mintty.exe`, `Ghostty.app`, etc.) and macOS `.app` bundles.
pub fn resolve_custom(path: &str) -> Option<TerminalInfo> {
    let cleaned = clean_terminal_path(path);
    if cleaned.is_empty() {
        return None;
    }
    let p = Path::new(&cleaned);
    let file_name = p.file_name()?.to_str()?.to_string();
    let lower = if cfg!(windows) || cfg!(target_os = "macos") {
        file_name.to_ascii_lowercase()
    } else {
        file_name.clone()
    };
    let stem = match p.extension().and_then(|e| e.to_str()) {
        Some(ext) if lower.ends_with(&format!(".{}", ext.to_ascii_lowercase())) => {
            lower[..lower.len() - ext.len() - 1].to_string()
        }
        _ => lower,
    };

    let matched: Option<(&str, &str)> = match stem.as_str() {
        "wt" | "windowsterminal" if cfg!(windows) => Some(("wt", "Windows Terminal")),
        "pwsh" if cfg!(windows) => Some(("pwsh", "PowerShell 7")),
        "powershell" if cfg!(windows) => Some(("powershell", "Windows PowerShell")),
        "cmd" if cfg!(windows) => Some(("cmd", "Command Prompt")),
        "wezterm" | "wezterm-gui" => Some(("wezterm", "WezTerm")),
        "alacritty" => Some(("alacritty", "Alacritty")),
        "kitty" => Some(("kitty", "Kitty")),
        "ghostty" => Some(("ghostty", "Ghostty")),
        "conemu" | "conemu64" | "conemuc" | "conemuc64" if cfg!(windows) => {
            Some(("conemu", "ConEmu"))
        }
        "git-bash" if cfg!(windows) => Some(("git-bash", "Git Bash")),
        "mintty" if cfg!(windows) => Some(("mintty", "Mintty")),
        "tabby" if cfg!(windows) => Some(("tabby", "Tabby")),
        "terminal" if cfg!(target_os = "macos") => Some(("terminal", "Terminal")),
        "iterm" | "iterm2" if cfg!(target_os = "macos") => Some(("iterm2", "iTerm2")),
        _ => candidates().into_iter().find(|(b, _)| {
            *b == stem || (cfg!(target_os = "macos") && b.eq_ignore_ascii_case(&stem))
        }),
    };

    let (bin, label) = matched?;
    #[cfg(target_os = "macos")]
    let resolved_path = resolve_macos_bundle_binary(p, bin);
    #[cfg(not(target_os = "macos"))]
    let resolved_path = cleaned;

    Some(TerminalInfo {
        label: label.to_string(),
        bin: bin.to_string(),
        path: resolved_path,
    })
}

/// Open `script` (a start script generated in the runtime dir) in a
/// terminal window, with the secret `env` pairs injected per the platform
/// strategy described in the module docs.
///
/// `custom_terminal` is the user's pinned terminal path ("" = auto-detect).
/// Returns the label of the terminal actually used plus whether a fallback
/// happened (the GUI turns that into a warning).
pub fn open_in_terminal(
    script: &Path,
    workspace: &Path,
    env: &[(String, String)],
    custom_terminal: &str,
) -> Result<TerminalOutcome> {
    // Candidate order: the pinned terminal first (when it matches a known
    // recipe), then the auto-detect list.
    let custom = clean_terminal_path(custom_terminal);
    let pinned: Option<TerminalInfo> = if custom.is_empty() {
        None
    } else {
        resolve_custom(&custom)
    };
    let mut candidates: Vec<TerminalInfo> = Vec::new();
    if let Some(t) = &pinned {
        candidates.push(t.clone());
    }
    for t in detect_terminals() {
        if !candidates
            .iter()
            .any(|c| c.bin == t.bin && c.path.eq_ignore_ascii_case(&t.path))
        {
            candidates.push(t);
        }
    }

    for (i, info) in candidates.iter().enumerate() {
        // Any non-empty custom terminal that wasn't matched OR failed to
        // start must report `used_fallback = true` so the user is never
        // left wondering why their custom path was ignored.
        let fallback = !custom.is_empty() && (pinned.is_none() || i != 0);
        match spawn(info, script, workspace, env) {
            Ok(()) => {
                return Ok(TerminalOutcome {
                    label: info.label.clone(),
                    used_fallback: fallback,
                })
            }
            Err(e) => {
                crate::logging::warn(&format!("terminal '{}' failed to start: {e}", info.label));
            }
        }
    }
    Err(Error::Other(format!(
        "no terminal emulator available; run this script manually: {}",
        script.display()
    )))
}

/// Spawn one terminal per its recipe.
fn spawn(
    info: &TerminalInfo,
    script: &Path,
    workspace: &Path,
    env: &[(String, String)],
) -> Result<()> {
    let script = script.to_string_lossy().into_owned();
    let ws = workspace.to_string_lossy().into_owned();
    let program = if info.path.is_empty() {
        info.bin.clone()
    } else {
        info.path.clone()
    };
    let recipe = info
        .bin
        .rsplit('/')
        .next()
        .unwrap_or(&info.bin)
        .rsplit('\\')
        .next()
        .unwrap_or(&info.bin)
        .to_ascii_lowercase();

    if cfg!(windows) {
        // PowerShell start script; secrets go on the terminal process env
        // (the terminal passes its environment through to the shell).
        // The shell the terminal should run: powershell on the start
        // script (keeps the window open, bypasses execution policy).
        let ps: Vec<String> = vec![
            "powershell".into(),
            "-NoProfile".into(),
            "-NoExit".into(),
            "-ExecutionPolicy".into(),
            "Bypass".into(),
            "-File".into(),
            script.clone(),
        ];
        let args: Vec<String> = match recipe.as_str() {
            "wt" => {
                // wt: `-d` sets the dir, the rest are the shell args.
                let mut a = vec!["-d".to_string(), ws.clone()];
                a.extend(ps.iter().cloned());
                a
            }
            "alacritty" => {
                let mut a = vec![
                    "--working-directory".to_string(),
                    ws.clone(),
                    "-e".to_string(),
                ];
                a.extend(ps.iter().cloned());
                a
            }
            "kitty" => {
                let mut a = vec!["-d".to_string(), ws.clone(), "--".to_string()];
                a.extend(ps.iter().cloned());
                a
            }
            // `program` is already powershell.exe or pwsh.exe — pass only its
            // flags, not a second "powershell".
            "powershell" | "pwsh" => ps[1..].to_vec(),
            "cmd" => {
                let mut a = vec!["/C".to_string(), "start".to_string(), String::new()];
                a.extend(ps.iter().cloned());
                a
            }
            "wezterm" => {
                // `wezterm start` works both when WezTerm is closed and when
                // already running (unlike `wezterm cli start` which fails
                // without an existing mux server).
                let mut a = vec!["start".to_string(), "--cwd".into(), ws.clone()];
                a.push("--".into());
                a.extend(ps.iter().cloned());
                a
            }
            "conemu" => {
                let mut a = vec!["-ExecFromCommandLine".to_string()];
                a.extend(ps.iter().cloned());
                a
            }
            "git-bash" => {
                let mut a = vec![format!("--cd={ws}"), "-c".to_string()];
                a.push(format!(
                    "powershell.exe -NoProfile -NoExit -ExecutionPolicy Bypass -File '{}'",
                    sh_quote(&script)
                ));
                a
            }
            "mintty" => {
                let mut a = vec!["--dir".to_string(), ws.clone(), "-e".to_string()];
                a.extend(ps.iter().cloned());
                a
            }
            "tabby" => {
                let mut a = vec!["run".to_string()];
                a.extend(ps.iter().cloned());
                a
            }
            "ghostty" => {
                let mut a = vec![format!("--working-directory={ws}"), "-e".to_string()];
                a.extend(ps.iter().cloned());
                a
            }
            other => {
                return Err(Error::Other(format!(
                    "no launch recipe for terminal '{other}' on Windows"
                )))
            }
        };
        // Rebuild the environment: the sanitized parent env + the launch
        // pairs. The parent env may carry Claude Code nested-session
        // markers (GUI started from inside a Claude Code session), which
        // the launched CLI must not see.
        let mut pairs = sanitized_child_env();
        pairs.extend(env.iter().cloned());
        let mut cmd = std::process::Command::new(&program);
        for a in &args {
            cmd.arg(a);
        }
        if matches!(recipe.as_str(), "powershell" | "pwsh" | "conemu" | "tabby") {
            cmd.current_dir(&ws);
        }
        #[cfg(windows)]
        if matches!(recipe.as_str(), "powershell" | "pwsh" | "cmd") {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
            cmd.creation_flags(CREATE_NEW_CONSOLE);
        }
        cmd.env_clear();
        cmd.envs(pairs);
        cmd.spawn()
            .map_err(|e| Error::Other(format!("failed to open terminal '{}': {e}", info.label)))?;
        crate::logging::info(&format!("opened terminal: {} ({})", info.label, program));
        Ok(())
    } else if cfg!(target_os = "macos") && matches!(recipe.as_str(), "terminal" | "iterm2") {
        #[cfg(unix)]
        {
            let socket = start_env_bridge(env)?;
            // Terminal history and AppleScript contain only the socket/script
            // paths. The key crosses the socket once and stays in the child.
            let command = format!(
                "set +x; unset AGENT_SWITCH_ENV_READY; eval \"$(/usr/bin/nc -U '{}')\"; [ \"$AGENT_SWITCH_ENV_READY\" = 1 ] || exit 1; exec /bin/sh '{}'",
                sh_quote(&socket.to_string_lossy()), sh_quote(&script)
            );
            let payload = format!("/bin/sh -c '{}'", sh_quote(&command));
            let apple = if recipe == "terminal" {
                format!(
                    "tell application \"Terminal\" to do script \"{}\"",
                    applescript_quote(&payload)
                )
            } else {
                format!("tell application \"iTerm\"\nactivate\nset newWindow to (create window with default profile)\ntell current session of newWindow to write text \"{}\"\nend tell", applescript_quote(&payload))
            };
            let output = std::process::Command::new("/usr/bin/osascript")
                .arg("-e")
                .arg(apple)
                .output()?;
            if !output.status.success() {
                let _ = std::fs::remove_file(&socket);
                return Err(Error::Other(format!(
                    "macOS could not open {}: {}",
                    info.label,
                    String::from_utf8_lossy(&output.stderr).trim()
                )));
            }
            Ok(())
        }
        #[cfg(not(unix))]
        unreachable!()
    } else {
        // Unix/macOS non-AppleScript terminals: prefer the one-shot Unix
        // socket bridge when `nc` is available so API keys never appear in
        // `/proc/<pid>/cmdline` or `ps aux`. Fall back to inline exports only
        // when no `nc` binary is present.
        #[cfg(unix)]
        let bridged_cmd: Option<String> = if !env.is_empty() {
            which::which("nc").ok().and_then(|nc| {
                start_env_bridge(env).ok().map(|socket| {
                    format!(
                        "set +x; unset AGENT_SWITCH_ENV_READY; eval \"$(\'{}\' -U \'{}\')\"; [ \"$AGENT_SWITCH_ENV_READY\" = 1 ] || exit 1; exec /bin/sh \'{}\'",
                        sh_quote(&nc.to_string_lossy()),
                        sh_quote(&socket.to_string_lossy()),
                        sh_quote(&script)
                    )
                })
            })
        } else {
            None
        };
        #[cfg(not(unix))]
        let bridged_cmd: Option<String> = None;

        let exports = env
            .iter()
            .map(|(k, v)| format!("export {k}='{}'", sh_quote(v)))
            .collect::<Vec<_>>()
            .join("; ");
        let shell_cmd = bridged_cmd.unwrap_or_else(|| {
            if exports.is_empty() {
                format!("exec '{}'", sh_quote(&script))
            } else {
                format!("{exports}; exec '{}'", sh_quote(&script))
            }
        });
        let payload = if exports.is_empty() {
            format!("source '{}'", sh_quote(&script))
        } else {
            format!("{exports}; source '{}'", sh_quote(&script))
        };
        let mut cmd = match recipe.as_str() {
            "terminal" => {
                let mut c = std::process::Command::new("osascript");
                c.arg("-e").arg(format!(
                    "tell application \"Terminal\" to do script \"{}\"",
                    applescript_quote(&payload)
                ));
                c
            }
            "iterm2" => {
                let mut c = std::process::Command::new("osascript");
                c.arg("-e").arg(format!(
                    "tell application \"iTerm\"\nactivate\nset newWindow to (create window with default profile)\ntell current session of newWindow to write text \"{}\"\nend tell",
                    applescript_quote(&payload)
                ));
                c
            }
            "gnome-terminal" => {
                let mut c = std::process::Command::new(&program);
                c.arg("--").arg("sh").arg("-c").arg(&shell_cmd);
                c
            }
            "konsole" | "xterm" => {
                let mut c = std::process::Command::new(&program);
                c.arg("-e").arg("sh").arg("-c").arg(&shell_cmd);
                c
            }
            "xfce4-terminal" => {
                let mut c = std::process::Command::new(&program);
                c.arg("-x").arg("sh").arg("-c").arg(&shell_cmd);
                c
            }
            "alacritty" => {
                let mut c = std::process::Command::new(&program);
                c.arg("--working-directory")
                    .arg(&ws)
                    .arg("-e")
                    .arg("sh")
                    .arg("-c")
                    .arg(&shell_cmd);
                c
            }
            "kitty" => {
                let mut c = std::process::Command::new(&program);
                c.arg("-d")
                    .arg(&ws)
                    .arg("--")
                    .arg("sh")
                    .arg("-c")
                    .arg(&shell_cmd);
                c
            }
            "wezterm" => {
                let mut c = std::process::Command::new(&program);
                c.arg("start")
                    .arg("--cwd")
                    .arg(&ws)
                    .arg("--")
                    .arg("sh")
                    .arg("-c")
                    .arg(&shell_cmd);
                c
            }
            "ghostty" => {
                let mut c = std::process::Command::new(&program);
                c.arg(format!("--working-directory={ws}"))
                    .arg("-e")
                    .arg("sh")
                    .arg("-c")
                    .arg(&shell_cmd);
                c
            }
            // x-terminal-emulator and anything else: bare wrapper.
            _ => {
                let mut c = std::process::Command::new(&program);
                c.arg("sh").arg("-c").arg(&shell_cmd);
                c
            }
        };
        cmd.spawn()
            .map_err(|e| Error::Other(format!("failed to open terminal '{}': {e}", info.label)))?;
        crate::logging::info(&format!("opened terminal: {}", info.label));
        Ok(())
    }
}

/// One-shot secret handoff. The containing runtime is private and the socket
/// itself is mode 0600. A failed launch expires without creating a key file.
#[cfg(unix)]
fn start_env_bridge(env: &[(String, String)]) -> Result<std::path::PathBuf> {
    use std::io::Write;
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};
    // macOS limits Unix socket paths to 104 bytes; use a private short directory.
    let dir = std::env::temp_dir().join(format!(
        "as-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    ));
    std::fs::create_dir(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let socket = dir.join("env.sock");
    let listener = UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    let mut payload = String::new();
    // Drop ambient provider/session values inherited from the user's terminal.
    for (key, _) in std::env::vars().filter(|(k, _)| crate::launcher::is_ambient_env_var(k)) {
        payload.push_str(&format!("unset {key}\n"));
    }
    for (key, value) in env {
        payload.push_str(&format!("export {key}='{}'\n", sh_quote(value)));
    }
    // A failed/missing bridge must fail closed rather than use terminal credentials.
    payload.push_str("AGENT_SWITCH_ENV_READY=1\n");
    let cleanup = socket.clone();
    std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
                    let _ = stream.write_all(payload.as_bytes());
                    break;
                }
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(50))
                }
                Err(_) => break,
            }
        }
        let _ = std::fs::remove_file(cleanup);
        let _ = std::fs::remove_dir(dir);
    });
    Ok(socket)
}

/// Shell single-quote escaping: `'` -> `'\''`.
fn sh_quote(s: &str) -> String {
    s.replace('\'', "'\\''")
}

/// Escape a string for inclusion in an AppleScript string literal.
fn applescript_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_returns_known_terminals_in_order() {
        let found = detect_terminals();
        // A headless CI runner (e.g. the Linux build) may have no GUI terminal
        // installed, so the list can legitimately be empty. Assert the invariants
        // that hold either way: whatever is detected keeps the detection-priority
        // order, and the labels are unique.
        let order: Vec<&str> = candidates().iter().map(|(bin, _)| *bin).collect();
        let mut last = 0;
        for t in &found {
            let pos = order
                .iter()
                .position(|bin| *bin == t.bin)
                .expect("detected terminal must be a known candidate");
            assert!(
                pos >= last,
                "terminals must be returned in detection order: {found:?}"
            );
            last = pos + 1;
        }
        let labels: std::collections::HashSet<_> = found.iter().map(|t| t.label.clone()).collect();
        assert_eq!(labels.len(), found.len());
    }

    #[test]
    fn resolve_custom_matches_by_file_name() {
        let stem = if cfg!(windows) {
            r"C:\Program Files\WindowsApps\wt.exe"
        } else if cfg!(target_os = "macos") {
            "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal"
        } else {
            "/usr/bin/gnome-terminal"
        };
        let info = resolve_custom(stem);
        assert!(info.is_some());
        assert_eq!(
            info.map(|i| i.bin),
            if cfg!(windows) {
                Some("wt".to_string())
            } else if cfg!(target_os = "macos") {
                Some("terminal".to_string())
            } else {
                Some("gnome-terminal".to_string())
            }
        );
        assert!(resolve_custom("/no/such/thing-xyz").is_none());
        // Pasted quotes from Windows "Copy as path" are stripped cleanly.
        assert_eq!(
            resolve_custom(&format!("\"{stem}\"")).map(|i| i.bin),
            resolve_custom(stem).map(|i| i.bin)
        );
        // Common real-world executable names that previously fell back silently.
        if cfg!(windows) {
            assert_eq!(
                resolve_custom(r"C:\Program Files\PowerShell\7\pwsh.exe").map(|i| i.bin),
                Some("pwsh".to_string())
            );
            assert_eq!(
                resolve_custom(
                    r"C:\Users\u\AppData\Local\Microsoft\WindowsApps\WindowsTerminal.exe"
                )
                .map(|i| i.bin),
                Some("wt".to_string())
            );
            assert_eq!(
                resolve_custom(r"C:\Program Files\WezTerm\wezterm-gui.exe").map(|i| i.bin),
                Some("wezterm".to_string())
            );
            assert_eq!(
                resolve_custom(r"C:\Program Files\Git\git-bash.exe").map(|i| i.bin),
                Some("git-bash".to_string())
            );
        }
    }

    #[test]
    fn sh_quote_escapes_single_quotes() {
        assert_eq!(sh_quote("a'b"), "a'\\''b");
        assert_eq!(sh_quote("plain"), "plain");
    }

    #[test]
    fn applescript_quote_doubles_backslash_and_quote() {
        // a \ " b → a \\ \" b (3 backslashes + quote in the result).
        assert_eq!(applescript_quote(r#"a\"b"#), "a\\\\\\\"b");
        assert_eq!(applescript_quote("ok"), "ok");
    }
}
