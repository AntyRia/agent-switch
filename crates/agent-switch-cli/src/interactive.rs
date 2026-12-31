//! The interactive entry: `ags` with no subcommand in a terminal opens a
//! numbered picker instead of the guide — the auto-generated UUID ids never
//! have to be typed, the session pool is one choice away, and a session
//! whose window died is taken over on resume (see
//! `sessions::resume_arguments`). Pipes, scripts and the first run keep the
//! quick-start guide; every subcommand stays available unchanged.
//!
//! Labels are bilingual through [`lang::t`]: the menu speaks the machine's
//! language (Chinese on a zh locale), and `AGENT_SWITCH_LANG` overrides.
//! Every screen but the top one carries an explicit back option (0 / b).

use std::io::{self, Write};
use std::path::Path;

use anyhow::{Context, Result};

use agent_switch_core::{lang, profile::Profile, profile_store::ProfileStore, sessions};

use crate::{
    cmd_add, cmd_list, cmd_remove, cmd_sessions, cmd_show, cmd_update, edit_profile,
    invoked_name, print_guide, profile_label, relative_age, run_login, run_session, style,
    test_profile,
};

/// How many sessions the resume picker lists (most recent first).
const SESSIONS_SHOWN: usize = 20;

/// The interactive launcher: profile menu → action menu → (TUI / session
/// picker / test / edit / show / remove / login) → back. Every screen reads
/// one line of stdin; EOF quits rather than spinning.
pub fn run(store: &ProfileStore) -> Result<()> {
    loop {
        let profiles = store.list()?;
        if profiles.is_empty() {
            // Nothing to pick from yet: the guide + the add hint.
            print_guide();
            println!();
            println!(
                "{}",
                style::yellow(lang::t(
                    &format!(
                        "第一步：{} add   （创建你的第一个 profile）",
                        invoked_name()
                    ),
                    &format!(
                        "First step: {} add   (create your first profile)",
                        invoked_name()
                    ),
                ))
            );
            return Ok(());
        }
        match profile_menu(&profiles)? {
            MenuInput::Quit => return Ok(()),
            MenuInput::Add => {
                cmd_add(store)?;
            }
            MenuInput::Command(MenuCommand::List) => cmd_list(store)?,
            MenuInput::Command(MenuCommand::Sessions) => cmd_sessions(store)?,
            MenuInput::Command(MenuCommand::Update) => cmd_update(false)?,
            MenuInput::Command(MenuCommand::Help) => print_help(),
            MenuInput::Pick(index) => action_menu(store, &profiles[index])?,
            MenuInput::Invalid => unreachable!("profile_menu re-prompts on Invalid"),
        }
    }
}

// ---------------------------------------------------------------------------
// The profile menu
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
enum MenuInput {
    Quit,
    Add,
    Command(MenuCommand),
    Pick(usize),
    Invalid,
}

#[derive(Debug, PartialEq)]
enum MenuCommand {
    List,
    Sessions,
    Update,
    Help,
}

/// One screen of the profile menu: the numbered list, then one line of
/// stdin parsed by [`parse_menu_input`]. Invalid input re-prompts; EOF
/// quits.
fn profile_menu(profiles: &[Profile]) -> Result<MenuInput> {
    let name = invoked_name();
    println!();
    println!(
        "  {}",
        style::bold(lang::t(
            &format!("{name} — 选择 profile"),
            &format!("{name} — profiles")
        ))
    );
    println!();
    for (i, p) in profiles.iter().enumerate() {
        let pname = if p.name.trim().is_empty() {
            p.id.as_str()
        } else {
            p.name.as_str()
        };
        // The name is the target — plain; the numbers and the metadata
        // around it recede (dim). Columns pad on DISPLAY width.
        println!(
            "  {}  {}  {}  {}  {}",
            style::dim(&format!("{:>2}", i + 1)),
            style::pad(&style::truncate(pname, 24), 24),
            style::dim(&style::pad(p.engine().value(), 6)),
            style::dim(&style::pad(
                &style::truncate(&p.provider.provider_type, 17),
                17
            )),
            style::dim(&style::truncate(&p.model.default, 28)),
        );
    }
    println!(
        "  {}",
        style::dim(&format!(
            "{:>2}  {}   ({} add)",
            "n",
            lang::t("新建 profile", "New profile"),
            name
        ))
    );
    println!();
    println!(
        "  {}",
        style::dim(lang::t(
            "序号 / 名字 / n / q —— 也可输入：list · sessions · update · help",
            "number / name / n / q — also: list · sessions · update · help",
        ))
    );
    loop {
        print!("\n  {} ", lang::t("选择:", "select:"));
        io::stdout().flush().context("failed to write to stdout")?;
        let Some(line) = read_line()? else {
            return Ok(MenuInput::Quit); // EOF (a closed pipe) ends the menu.
        };
        match parse_menu_input(&line, profiles) {
            MenuInput::Invalid => println!(
                "  {}",
                style::yellow(lang::t(
                    "请输入序号、profile 名字、n 或 q",
                    "enter a number, a profile name, n, or q"
                ))
            ),
            input => return Ok(input),
        }
    }
}

/// Parse one line of the profile menu: a 1-based number, a profile name or
/// id (case-insensitive), `q`/`n`, or an internal command.
fn parse_menu_input(line: &str, profiles: &[Profile]) -> MenuInput {
    let line = line.trim();
    if line.is_empty() {
        return MenuInput::Invalid;
    }
    match line.to_ascii_lowercase().as_str() {
        "q" | "quit" | "exit" | "退" | "退出" => return MenuInput::Quit,
        "n" | "new" | "add" | "新" | "新建" => return MenuInput::Add,
        "list" | "ls" => return MenuInput::Command(MenuCommand::List),
        "sessions" | "sess" => return MenuInput::Command(MenuCommand::Sessions),
        "update" => return MenuInput::Command(MenuCommand::Update),
        "help" | "?" => return MenuInput::Command(MenuCommand::Help),
        _ => {}
    }
    if let Ok(n) = line.parse::<usize>() {
        return if (1..=profiles.len()).contains(&n) {
            MenuInput::Pick(n - 1)
        } else {
            MenuInput::Invalid
        };
    }
    // A profile name (or id) typed directly.
    profiles
        .iter()
        .position(|p| p.name.eq_ignore_ascii_case(line) || p.id.eq_ignore_ascii_case(line))
        .map_or(MenuInput::Invalid, MenuInput::Pick)
}

// ---------------------------------------------------------------------------
// The action menu
// ---------------------------------------------------------------------------

/// One profile's action menu. Loops until the back option (0 / b / back) —
/// a finished TUI, a saved edit or a test all return HERE, never to the
/// process exit. `remove` ends it: the profile is gone, so the profile menu
/// re-lists.
fn action_menu(store: &ProfileStore, initial_profile: &Profile) -> Result<()> {
    let mut profile = initial_profile.clone();
    loop {
        // The login action only makes sense for official profiles (re-evaluated
        // after edits in case provider.type changed).
        let login = profile.is_official();
        println!();
        println!(
            "  {} — {}",
            style::bold(&profile_label(&profile)),
            style::bold(lang::t("接下来？", "what next?"))
        );
        println!("   1  {}", lang::t("开新会话", "Run a new session"));
        println!("   2  {}", lang::t("恢复历史会话…", "Resume a session…"));
        println!("   3  {}", lang::t("测试接口连通", "Test the endpoint"));
        println!("   4  {}", lang::t("编辑 profile", "Edit the profile"));
        println!("   5  {}", lang::t("查看 profile", "Show the profile"));
        println!("   6  {}", lang::t("删除 profile", "Remove the profile"));
        if login {
            println!(
                "   7  {}",
                lang::t("登录官方账号", "Log in (official account)")
            );
        }
        println!("   0  {}", style::dim(lang::t("返回上一级", "Back")));
        let Some(choice) = read_action(if login { 7 } else { 6 })? else {
            return Ok(());
        };
        match choice {
            1 => {
                let code = run_session(store, &profile.id, None, &[])?;
                report_exit(code)?;
            }
            2 => resume_sessions(store, &profile)?,
            3 => {
                if let Err(e) = test_profile(store, &profile.id) {
                    eprintln!("{} {e:#}", style::red("error:"));
                }
            }
            4 => {
                match edit_profile(store, &profile.id) {
                    Ok(true) => {
                        if let Ok(reloaded) = store.get(&profile.id) {
                            profile = reloaded;
                        }
                    }
                    Ok(false) => {}
                    Err(e) => eprintln!("{} {e:#}", style::red("error:")),
                }
            }
            5 => cmd_show(store, &profile.id)?,
            6 => {
                if cmd_remove(store, &profile.id, false)? {
                    return Ok(());
                }
            }
            _ => {
                let code = run_login(store, &profile.id, None)?;
                report_exit(code)?;
            }
        }
    }
}

/// The session picker: this profile's conversations (state, age, preview),
/// most recent first. Picking one resumes it through the same path the
/// `run` subcommand uses — so a session whose window died is taken over
/// instead of failing with "already open".
fn resume_sessions(store: &ProfileStore, profile: &Profile) -> Result<()> {
    let pool = sessions::list_sessions(store)?;
    let activity = sessions::session_activities(store);
    // The user-side session meta — a session's own title (named in the
    // GUI or `title`) leads its row instead of the transcript preview.
    let meta = sessions::load_meta(store);
    let mine: Vec<&sessions::Session> =
        pool.iter().filter(|s| s.profile_id == profile.id).collect();
    if mine.is_empty() {
        println!(
            "  {}",
            style::dim(lang::t(
                "该 profile 还没有会话——先开一个",
                "no sessions for this profile yet — run one first"
            ))
        );
        return Ok(());
    }
    println!();
    for (i, s) in mine.iter().take(SESSIONS_SHOWN).enumerate() {
        // The state carries the row colour (green running / dim closed /
        // yellow starting …); a session's own title leads the identity
        // cell at full strength, the preview only stands in for untitled
        // sessions; everything secondary recedes (dim).
        let identity = match meta.titles.get(&s.session_id) {
            Some(title) => style::truncate(title, 44),
            None => style::dim(&style::truncate(&s.preview, 44)),
        };
        println!(
            "  {}  {}  {}  {}  {}",
            style::dim(&format!("{:>2}", i + 1)),
            style::session_state(&activity.get(&s.session_id), 11),
            style::dim(&style::pad(&relative_age(s.modified), 11)),
            identity,
            style::dim(&format!("({:.8}…)", s.session_id)),
        );
    }
    if mine.len() > SESSIONS_SHOWN {
        println!(
            "  … {}",
            style::dim(lang::t(
                &format!("{} 个更早的会话未显示", mine.len() - SESSIONS_SHOWN),
                &format!("{} older sessions not shown", mine.len() - SESSIONS_SHOWN),
            ))
        );
    }
    println!("   0  {}", style::dim(lang::t("返回上一级", "Back")));
    let Some(n) = read_action(mine.len().min(SESSIONS_SHOWN))? else {
        return Ok(());
    };
    let session = mine[n - 1];
    // The engine's resume args + the session's own workspace (when it still
    // exists); `run_session` resolves the key, the guard and the takeover.
    let workspace = session
        .cwd
        .as_deref()
        .map(Path::new)
        .filter(|p| p.is_dir())
        .map(Path::to_path_buf);
    report_exit(run_session(
        store,
        &profile.id,
        workspace,
        &session.resume_args(),
    )?)
}

fn report_exit(code: i32) -> Result<()> {
    if code != 0 {
        println!(
            "  {}",
            style::yellow(lang::t(
                &format!("CLI 以退出码 {code} 结束"),
                &format!("the CLI exited with {code}"),
            ))
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// stdin parsing (pure — unit-tested)
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
enum ActionChoice {
    Back,
    Pick(usize),
    Invalid,
}

/// Parse one line of an action-style menu: 1-based numbers up to `max`
/// (Pick carries the number the user typed), 0 / empty / `b` / `back` /
/// `退` = Back, anything else Invalid (re-prompt).
fn parse_action(line: &str, max: usize) -> ActionChoice {
    let line = line.trim();
    if line.is_empty()
        || line == "0"
        || line.eq_ignore_ascii_case("b")
        || line.eq_ignore_ascii_case("back")
        || line == "退"
        || line == "返回"
    {
        return ActionChoice::Back;
    }
    match line.parse::<usize>() {
        Ok(n) if (1..=max).contains(&n) => ActionChoice::Pick(n),
        _ => ActionChoice::Invalid,
    }
}

/// Read a menu choice: prints the prompt, re-prompts on Invalid, returns
/// the 1-based number the user typed, or None for Back. EOF is Back (the
/// caller's loop ends or re-prompts).
fn read_action(max: usize) -> Result<Option<usize>> {
    loop {
        print!("  {} ", lang::t("选择:", "choice:"));
        io::stdout().flush().context("failed to write to stdout")?;
        let Some(line) = read_line()? else {
            return Ok(None);
        };
        match parse_action(&line, max) {
            ActionChoice::Back => return Ok(None),
            ActionChoice::Pick(i) => return Ok(Some(i)),
            ActionChoice::Invalid => println!(
                "  {}",
                style::yellow(lang::t(
                    &format!("请输入 1–{max} 的数字（0 = 返回）"),
                    &format!("enter a number between 1 and {max} (0 = back)"),
                ))
            ),
        }
    }
}

/// One line of stdin; None at EOF (a closed pipe ends the menu instead of
/// spinning on empty answers).
fn read_line() -> Result<Option<String>> {
    let mut line = String::new();
    let read = io::stdin()
        .read_line(&mut line)
        .context("failed to read from stdin")?;
    Ok((read != 0).then_some(line))
}

fn print_help() {
    let name = invoked_name();
    println!();
    println!(
        "  {}",
        lang::t(
            "输入序号选择 profile，或直接输入 profile 名字；",
            "type a number to pick a profile, a profile NAME to open it directly,",
        )
    );
    println!(
        "  {}",
        lang::t("n 新建 profile，q 退出。", "n to add a profile, q to quit.")
    );
    println!(
        "  {}",
        lang::t(
            "profile 内：1 开新会话 · 2 恢复会话 · 3 测试 · 4 编辑 · 5 查看 · 6 删除 · 7 登录（official）· 0 返回上一级",
            "inside a profile: 1 run · 2 resume · 3 test · 4 edit · 5 show · 6 remove · \
             7 login (official) · 0 back.",
        )
    );
    println!(
        "  {}",
        lang::t(
            "也可输入：list · sessions · update。",
            "also: list · sessions · update."
        )
    );
    println!(
        "  {}",
        style::dim(lang::t(
            &format!("每个命令也可单独运行：{name} <command> --help"),
            &format!("every command also works standalone: {name} <command> --help"),
        ))
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(id: &str, name: &str) -> Profile {
        Profile {
            id: id.into(),
            name: name.into(),
            description: String::new(),
            provider: agent_switch_core::profile::ProviderConfig {
                provider_type: "relay".into(),
                base_url: "https://relay.example.com/v1".into(),
                api_key: Some("sk-x".into()),
                api_key_env: None,
                ca_cert: None,
                auth_mode: None,
                use_proxy: false,
            },
            model: agent_switch_core::profile::ModelConfig {
                default: "gpt-test".into(),
                effort: None,
                context_window: None,
                max_output_tokens: None,
                auto_compact_window: None,
                models: Vec::new(),
            },
            codex: agent_switch_core::profile::CodexConfig {
                provider_name: id.into(),
            },
            cli: "codex".into(),
        }
    }

    #[test]
    fn menu_input_parses_numbers_names_and_commands() {
        let profiles = vec![profile("p1", "Demo Relay"), profile("p2", "Local vLLM")];
        assert_eq!(parse_menu_input("1", &profiles), MenuInput::Pick(0));
        assert_eq!(parse_menu_input("2", &profiles), MenuInput::Pick(1));
        // Names are case-insensitive; ids work too.
        assert_eq!(
            parse_menu_input("demo relay", &profiles),
            MenuInput::Pick(0)
        );
        assert_eq!(parse_menu_input("P2", &profiles), MenuInput::Pick(1));
        assert_eq!(parse_menu_input("q", &profiles), MenuInput::Quit);
        assert_eq!(parse_menu_input("QUIT", &profiles), MenuInput::Quit);
        assert_eq!(parse_menu_input("n", &profiles), MenuInput::Add);
        assert_eq!(
            parse_menu_input("list", &profiles),
            MenuInput::Command(MenuCommand::List)
        );
        assert_eq!(
            parse_menu_input("sessions", &profiles),
            MenuInput::Command(MenuCommand::Sessions)
        );
        assert_eq!(
            parse_menu_input("?", &profiles),
            MenuInput::Command(MenuCommand::Help)
        );
        // Out of range / empty / unknown → Invalid (the menu re-prompts).
        assert_eq!(parse_menu_input("3", &profiles), MenuInput::Invalid);
        assert_eq!(parse_menu_input("", &profiles), MenuInput::Invalid);
        assert_eq!(parse_menu_input("nope", &profiles), MenuInput::Invalid);
    }

    #[test]
    fn action_choice_parses_bounds_and_back() {
        assert_eq!(parse_action("", 6), ActionChoice::Back);
        assert_eq!(parse_action("0", 6), ActionChoice::Back);
        assert_eq!(parse_action(" b ", 6), ActionChoice::Back);
        assert_eq!(parse_action("BACK", 6), ActionChoice::Back);
        // The back words are bilingual.
        assert_eq!(parse_action("退", 6), ActionChoice::Back);
        assert_eq!(parse_action("返回", 6), ActionChoice::Back);
        // Pick carries the 1-based number the user typed.
        assert_eq!(parse_action("2", 6), ActionChoice::Pick(2));
        assert_eq!(parse_action("7", 6), ActionChoice::Invalid);
        assert_eq!(parse_action("x", 6), ActionChoice::Invalid);
        // max = 1 (a single-entry menu): "1" picks it, "0" backs out.
        assert_eq!(parse_action("1", 1), ActionChoice::Pick(1));
        assert_eq!(parse_action("2", 1), ActionChoice::Invalid);
    }
}
