//! Bringing a session back after the core restarted or a terminal finished.
//!
//! The engine here is deliberately pure: it turns a [`Terminal`] as reported by
//! the core into a [`RestorePlan`], with no RPC and no UI. That keeps the
//! decision reviewable and testable, and lets the caller decide when to act
//! (on startup, from a flag, or from a prompt).
//!
//! Two situations have to be told apart:
//!
//! - The program is gone (`state == "finished"`): the plan re-creates it with
//!   the same labels, working directory and command.
//! - A kept terminal was parked as a plain shell when the core restarted
//!   (`keep: true`, no status, foreground is a shell): the plan types the
//!   resume command into that shell instead of replacing the terminal.

use std::collections::{HashMap, HashSet};

use crate::protocol::types::Terminal;

/// Programs the core (or the user) leaves parked when the agent is gone.
const SHELLS: &[&str] = &[
    "pwsh.exe",
    "powershell.exe",
    "cmd.exe",
    "bash.exe",
    "sh.exe",
    "zsh.exe",
    "nu.exe",
    "wsl.exe",
];

/// The program that has to be started again for an agent.
///
/// Pi is normally started through `gentle-shell`, which provisions the harness
/// (memory, extensions, resume handoff) before running Pi. Resuming a tab that
/// ran `gentle-shell` with a bare `pi` brings the agent back without it, so the
/// launcher is part of the resume command, not an implementation detail.
fn resume_program(agent: &str, launcher: Option<&str>) -> Option<&'static str> {
    match agent {
        "pi" => Some(match launcher {
            Some("gentle-shell") => "gentle-shell",
            _ => "pi",
        }),
        "opencode" => Some("opencode"),
        // AGY resumes the most recent conversation of the working directory, or
        // one it is given by id. Its own flags, so a `herdr.restore_cmd` captured
        // as a bare `agy.exe` (which is all the core reports when it was started
        // from a shell) is not needed any more.
        "agy" => Some("agy"),
        _ => None,
    }
}

/// Resume commands per agent, used when the terminal does not carry an explicit
/// `herdr.restore_cmd` label.
///
/// `session` is the id `herdr.session` carries: with it the resume is pinned to
/// one session, without it the agent continues the most recent one for the
/// working directory (`-c`).
fn default_resume_line(
    agent: &str,
    session: Option<&str>,
    launcher: Option<&str>,
) -> Option<String> {
    let program = resume_program(agent, launcher)?;
    Some(match agent {
        // Pi resumes the last session of the working directory, or one by id.
        "pi" => match session {
            Some(id) => format!("{program} --session {id}"),
            None => format!("{program} -c"),
        },
        // OpenCode resumes its last session, or a named one.
        "opencode" => match session {
            Some(id) => format!("{program} -s {id}"),
            None => format!("{program} -c"),
        },
        // AGY takes the conversation id with its own long flag.
        _ => match session {
            Some(id) => format!("{program} --conversation {id}"),
            None => format!("{program} -c"),
        },
    })
}

fn is_shell(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let base = lower.rsplit(['\\', '/']).next().unwrap_or(&lower);
    SHELLS.contains(&base)
}

/// Agent names, as the labels spell them. A running program is found by
/// matching its process name against these.
const KNOWN_AGENTS: &[&str] = &["pi", "opencode", "agy", "claude", "codex", "gemini"];

/// Maps the app id a program announces to the name the labels use.
fn normalize_agent(app: &str) -> String {
    match app.trim().to_ascii_lowercase().as_str() {
        // AGY still announces its old product name.
        "antigravity" => "agy".to_string(),
        other => other.to_string(),
    }
}

fn program_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    lower.rsplit(['\\', '/']).next().unwrap_or(&lower).to_string()
}

/// Program that launched the agent, read from what runs in the terminal right
/// now.
///
/// The core clears `foreground` when a program ends, so this only answers while
/// the agent is alive; `label_update` stores the answer in [`LAUNCHER_LABEL`] for
/// the moment the tab has to be re-created.
fn launcher_of(term: &Terminal) -> Option<String> {
    let foreground = term.foreground.as_ref()?;
    let file_name = |arg: &str| {
        arg.rsplit(['\\', '/'])
            .next()
            .unwrap_or(arg)
            .to_ascii_lowercase()
    };

    match program_name(&foreground.name).as_str() {
        "pi.exe" | "pi" | "pi.cmd" => return Some("pi".to_string()),
        "opencode.exe" | "opencode" | "opencode.cmd" => return Some("opencode".to_string()),
        // Node runs whichever launcher the tab started.
        "node.exe" | "node" | "nodejs.exe" => {}
        _ => return None,
    }

    if foreground
        .argv
        .iter()
        .any(|arg| file_name(arg) == "gentle-shell.mjs")
    {
        return Some("gentle-shell".to_string());
    }
    if foreground
        .argv
        .iter()
        .any(|arg| file_name(arg) == "cli.js" && arg.contains("pi-coding-agent"))
    {
        return Some("pi".to_string());
    }
    None
}

/// The agent running in the terminal right now, ignoring the labels: the labels
/// describe what lived there before, and this module is what writes them.
fn running_agent(term: &Terminal) -> Option<String> {
    if let Some(app) = term.status.as_ref().and_then(|status| status.app.as_deref()) {
        let app = normalize_agent(app);
        if !app.is_empty() {
            return Some(app);
        }
    }
    let program = program_name(term.foreground.as_ref().map(|fg| fg.name.as_str()).unwrap_or_default());
    KNOWN_AGENTS
        .iter()
        .find(|agent| program.contains(*agent))
        .map(|agent| agent.to_string())
}

fn agent_of(term: &Terminal) -> Option<String> {
    if let Some(agent) = term.labels.get(AGENT_LABEL) {
        if !agent.is_empty() {
            return Some(agent.clone());
        }
    }
    running_agent(term)
}

/// What to do to bring one terminal back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestorePlan {
    /// The program is gone: start it again as a new terminal, keeping the tab
    /// identity (labels and name) so the space looks the same.
    Recreate {
        /// Program and arguments, when the original command is known and usable.
        argv: Option<Vec<String>>,
        /// Shell line to run instead, for agents started by typing in a shell.
        line: Option<String>,
        cwd: Option<String>,
        labels: HashMap<String, String>,
        name: Option<String>,
    },
    /// The terminal is alive with a parked shell in it: type the resume command.
    SendLine {
        terminal: String,
        /// The command as it is typed, directory change included.
        line: String,
        /// Where the agent worked; `-c` only collides inside one directory.
        cwd: Option<String>,
    },
}

impl RestorePlan {
    /// Short human description, used by the UI and by the tab banner.
    pub fn describe(&self) -> String {
        match self {
            RestorePlan::Recreate { argv, line, .. } => match (line, argv) {
                (Some(line), _) => line.clone(),
                (None, Some(argv)) if !argv.is_empty() => argv.join(" "),
                _ => "unknown command".to_string(),
            },
            RestorePlan::SendLine { line, .. } => line.clone(),
        }
    }
}

/// Decides how to restore one terminal, or `None` when there is nothing to do.
///
/// A terminal that finished is re-created only when the command that started it
/// is known: guessing would launch something the user never ran. A parked shell
/// is resumed only when the terminal is known to belong to an agent.
/// A program that ended by itself, successfully: the user closed it, this is not
/// a core stop. `reason == "killed"` is deliberately not treated the same way —
/// the core marks kept terminals `killed` when it stops, and those must come
/// back.
/// The agent a captured command names, when it carries **no arguments**.
///
/// A command captured as a bare path (`C:\...gy.exe`) cannot resume anything:
/// the session lives in the arguments, and the core reports none for a program
/// started from a shell. Obeying it opened an empty AGY, so it is read as "this
/// tab ran AGY" and AGY's own convention is used instead.
fn agent_from_bare_program(command: &str) -> Option<&'static str> {
    let mut parts = command.split_whitespace();
    let program = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let base = program.rsplit(['\\', '/']).next().unwrap_or(program);
    let base = base.trim_end_matches(".exe").to_ascii_lowercase();
    match base.as_str() {
        "agy" => Some("agy"),
        "pi" => Some("pi"),
        "opencode" => Some("opencode"),
        _ => None,
    }
}

fn ended_cleanly(term: &Terminal) -> bool {
    term.state == "finished" && term.reason.as_deref() == Some("exited") && term.exit_code == Some(0)
}

/// Directory to put the agent back in before it resumes.
fn restore_cwd(term: &Terminal) -> Option<String> {
    term.labels
        .get(CWD_LABEL)
        .map(String::as_str)
        .filter(|cwd| !cwd.trim().is_empty())
        .or_else(|| term.current_working_dir())
        .map(str::to_string)
}

/// Paths compare the way Windows compares them: case-insensitively, with either
/// separator, ignoring a trailing one.
fn normalize_dir(path: &str) -> String {
    let mut normalized = path
        .trim()
        .replace('/', std::path::MAIN_SEPARATOR_STR)
        .to_lowercase();
    while normalized.len() > 3 && normalized.ends_with(std::path::MAIN_SEPARATOR) {
        normalized.pop();
    }
    normalized
}

fn same_dir(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => normalize_dir(a) == normalize_dir(b),
        _ => false,
    }
}

/// A single-quoted PowerShell literal: an inner quote becomes two.
fn pwsh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// A single-quoted POSIX literal: an inner quote becomes quote, backslash, quote, quote.
fn posix_quote(value: &str) -> String {
    let quote = '\'';
    let backslash = char::from(92u8);
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push(quote);
    for c in value.chars() {
        if c == quote {
            quoted.push(quote);
            quoted.push(backslash);
            quoted.push(quote);
            quoted.push(quote);
        } else {
            quoted.push(c);
        }
    }
    quoted.push(quote);
    quoted
}

/// Change directory first when the parked shell is not where the agent worked.
fn with_cwd_prefix(term: &Terminal, line: &str) -> String {
    let Some(target) = term
        .labels
        .get(CWD_LABEL)
        .map(String::as_str)
        .filter(|cwd| !cwd.trim().is_empty())
    else {
        return line.to_string();
    };
    if same_dir(Some(target), term.current_working_dir()) {
        return line.to_string();
    }

    let shell = term
        .foreground
        .as_ref()
        .map(|fg| program_name(&fg.name))
        .unwrap_or_default();
    match shell.as_str() {
        "pwsh.exe" | "powershell.exe" => {
            format!("Set-Location -LiteralPath {}; {line}", pwsh_quote(target))
        }
        // cmd.exe quotes a path with double quotes and needs `/d` for a drive change.
        "cmd.exe" => {
            let quote = char::from(34u8);
            format!("cd /d {quote}{target}{quote} && {line}")
        }
        _ => format!("cd {} && {line}", posix_quote(target)),
    }
}

/// Separate the directory change this module prepends from the resume command.
fn split_resume(line: &str) -> (&str, &str) {
    // Use the separator's own length: `" && "` is four bytes, not five, and cutting
    // one byte past it either swallowed the first character of the command (so the
    // dedupe key saw `gy -c` instead of `agy -c`) or panicked, by index or by char
    // boundary, on a line that ended right there. The process is built with
    // `panic = "abort"`, so a panic here takes the client down.
    let separator = if line.starts_with("Set-Location ") {
        "; "
    } else if line.starts_with("cd ") {
        " && "
    } else {
        return ("", line);
    };

    match line.find(separator) {
        Some(at) => {
            let end = at + separator.len();
            (&line[..end], &line[end..])
        }
        None => ("", line),
    }
}

/// A resume pinned to one session id cannot happen twice, from any directory.
fn is_pinned_session(line: &str) -> bool {
    ["--session ", "-s ", "--conversation "]
        .iter()
        .any(|flag| line.contains(flag))
}

/// Two resumes collide when they name the same session, or the same relative one
/// in the same directory: `-c` means "the most recent session *here*".
fn dedupe_key(resume: &str, cwd: Option<&str>) -> String {
    if is_pinned_session(resume) {
        format!("session:{resume}")
    } else {
        format!("dir:{}|{resume}", cwd.map(normalize_dir).unwrap_or_default())
    }
}

pub fn plan(term: &Terminal) -> Option<RestorePlan> {
    let session = term.labels.get("herdr.session").map(|s| s.as_str());
    // The label survives the program; the foreground only exists while it runs.
    let detected_launcher = launcher_of(term);
    let launcher = term
        .labels
        .get(LAUNCHER_LABEL)
        .map(String::as_str)
        .or(detected_launcher.as_deref());
    let captured = term
        .labels
        .get("herdr.restore_cmd")
        .filter(|cmd| !cmd.trim().is_empty())
        .cloned();
    // Only a command with arguments can resume; a bare program names the agent.
    let bare_agent = captured.as_deref().and_then(agent_from_bare_program);
    let explicit = captured.filter(|cmd| agent_from_bare_program(cmd).is_none());

    match term.state.as_str() {
        "finished" => {
            if ended_cleanly(term) {
                return None;
            }
            let agent = agent_of(term).or_else(|| bare_agent.map(str::to_string));
            let resume = explicit.or_else(|| {
                agent
                    .as_deref()
                    .and_then(|agent| default_resume_line(agent, session, launcher))
            });

            // A first-class command (not a shell) can be re-created verbatim.
            let argv_is_command = term
                .argv
                .first()
                .map(|program| !is_shell(program))
                .unwrap_or(false);

            if let Some(line) = resume {
                return Some(RestorePlan::Recreate {
                    argv: None,
                    line: Some(line),
                    cwd: restore_cwd(term),
                    labels: term.labels.clone(),
                    name: term.name.clone(),
                });
            }
            if argv_is_command {
                return Some(RestorePlan::Recreate {
                    argv: Some(term.argv.clone()),
                    line: None,
                    cwd: restore_cwd(term),
                    labels: term.labels.clone(),
                    name: term.name.clone(),
                });
            }
            None
        }
        "live" => {
            let foreground_is_shell = term
                .foreground
                .as_ref()
                .map(|fg| fg.name.is_empty() || is_shell(&fg.name))
                .unwrap_or(false);
            // The core parks a kept terminal as a plain shell on restart. `turn`
            // is not a signal here: the counter is persisted with the terminal
            // and comes back as 31, 19 or 13. What the core does clear is the
            // agent's own status, so a shell with no status is a parked shell,
            // and a shell that still reports a status has a live agent behind
            // it.
            let parked = foreground_is_shell && term.status.is_none();
            if !parked {
                return None;
            }
            let line = explicit.or_else(|| {
                agent_of(term)
                    .or_else(|| bare_agent.map(str::to_string))
                    .as_deref()
                    .and_then(|agent| default_resume_line(agent, session, launcher))
            })?;
            Some(RestorePlan::SendLine {
                terminal: term.address.clone(),
                line: with_cwd_prefix(term, &line),
                cwd: restore_cwd(term),
            })
        }
        _ => None,
    }
}

/// Strip the resume flags from a resume line: what is left starts a fresh agent.
fn without_resume_flags(line: &str) -> String {
    line.split_whitespace().next().unwrap_or(line).to_string()
}

/// One restore per conversation.
///
/// `-c` means "the most recent session for this directory", and a concrete
/// `--session <id>` names one session: several tabs in the same folder all
/// resuming that way open the same conversation, and the agent asks before
/// reusing a session another window already has. The first plan keeps its resume
/// command; the repeats start a fresh agent instead of duplicating.
pub fn dedupe_resumes(plans: Vec<(String, RestorePlan)>) -> Vec<(String, RestorePlan)> {
    let mut seen: HashSet<String> = HashSet::new();
    plans
        .into_iter()
        .map(|(address, plan)| {
            let (key, fresh) = match &plan {
                RestorePlan::Recreate {
                    line: Some(line),
                    cwd,
                    labels,
                    name,
                    ..
                } => {
                    let (prefix, resume) = split_resume(line);
                    (
                        dedupe_key(resume, cwd.as_deref()),
                        RestorePlan::Recreate {
                            line: Some(format!("{prefix}{}", without_resume_flags(resume))),
                            argv: None,
                            cwd: cwd.clone(),
                            labels: labels.clone(),
                            name: name.clone(),
                        },
                    )
                }
                RestorePlan::SendLine {
                    terminal,
                    line,
                    cwd,
                } => {
                    let (prefix, resume) = split_resume(line);
                    (
                        dedupe_key(resume, cwd.as_deref()),
                        RestorePlan::SendLine {
                            terminal: terminal.clone(),
                            line: format!("{prefix}{}", without_resume_flags(resume)),
                            cwd: cwd.clone(),
                        },
                    )
                }
                // Nothing with a resume line: nothing to deduplicate.
                _ => return (address, plan),
            };

            if seen.insert(key) {
                (address, plan)
            } else {
                (address, fresh)
            }
        })
        .collect()
}

/// All terminals of a space that can be restored, in tab order.
pub fn candidates<'a>(terms: impl IntoIterator<Item = &'a Terminal>) -> Vec<(&'a Terminal, RestorePlan)> {
    terms
        .into_iter()
        .filter(|term| term.state == "finished" || term.state == "live")
        .filter_map(|term| plan(term).map(|plan| (term, plan)))
        .collect()
}

/// The label that names the agent living in the terminal. The core clears
/// `status` when it parks a terminal, so this label is the only trace that
/// survives a restart.
pub const AGENT_LABEL: &str = "herdr.agent";

/// The label that keeps a resume command with the terminal, in the core, so it
/// survives hc-tabs restarts and is visible to other clients.
pub const RESTORE_LABEL: &str = "herdr.restore_cmd";

/// The directory the agent was working in while it ran.
///
/// The core parks a kept terminal as a shell in the directory the terminal was
/// *created* in, not where the user `cd`'d afterwards, and `gentle-shell` refuses
/// to reuse a session from another project (it offers to fork it instead).
pub const CWD_LABEL: &str = "herdr.cwd";

/// The label that remembers which program started the agent (`gentle-shell`,
/// `pi`), so a tab that ran the harness resumes with the harness.
pub const LAUNCHER_LABEL: &str = "herdr.launcher";

/// Where a shell rewrites an argument it cannot pass through untouched.
fn quote(arg: &str) -> String {
    if arg.is_empty() || arg.contains(' ') || arg.contains('\t') {
        format!("\"{arg}\"")
    } else {
        arg.to_string()
    }
}

/// Command to remember for a live terminal, when its agent has no convention of
/// its own.
///
/// Pi and OpenCode resume themselves by working directory or session id, so
/// there is nothing to capture. Programs started directly as the foreground
/// process (AGY and friends) are only recoverable if their argv is stored now:
/// once the terminal finishes, the core reports no foreground at all.
pub fn capture_line(term: &Terminal) -> Option<String> {
    if term.state != "live" {
        return None;
    }
    let fg = term.foreground.as_ref()?;
    if fg.argv.is_empty() || is_shell(&fg.name) {
        return None;
    }
    let agent = agent_of(term)?;
    // Agents with a resume convention do not need capturing.
    if default_resume_line(&agent, None, None).is_some() {
        return None;
    }
    Some(
        fg.argv
            .iter()
            .map(|arg| quote(arg))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// The label writes needed so this terminal is still recognized after the core
/// parks it, when any write is needed at all.
///
/// The core keeps the labels but clears `status` and `foreground` when it parks
/// a kept terminal on restart, so the agent has to be named in a label while it
/// still runs: a tab created from here carries no `herdr.agent` of its own, and
/// without that label the parked shell is just a shell.
pub fn label_update(term: &Terminal) -> Option<(String, HashMap<String, String>)> {
    if term.state != "live" {
        return None;
    }
    let mut wanted = HashMap::new();

    let captured = capture_line(term);
    if let Some(line) = captured.as_ref() {
        if term.labels.get(RESTORE_LABEL) != Some(line) {
            wanted.insert(RESTORE_LABEL.to_string(), line.clone());
        }
    }

    // Which launcher ran is only visible while the agent runs: remember it next
    // to the agent name, or a tab opened with gentle-shell resumes as a bare pi.
    if let Some(launcher) = launcher_of(term) {
        if term.labels.get(LAUNCHER_LABEL).map(String::as_str) != Some(launcher.as_str()) {
            wanted.insert(LAUNCHER_LABEL.to_string(), launcher);
        }
    }

    // Where the agent works right now. Only while one is actually running: a
    // parked shell still carries `herdr.agent` from before the restart, and
    // capturing its directory would overwrite the saved project path with the
    // terminal's original creation folder.
    if running_agent(term).is_some() {
        if let Some(cwd) = term.current_working_dir() {
            if term.labels.get(CWD_LABEL).map(String::as_str) != Some(cwd) {
                wanted.insert(CWD_LABEL.to_string(), cwd.to_string());
            }
        }
    }

    if let Some(agent) = running_agent(term).as_deref() {
        // Only the agents that resume themselves need naming: the others are
        // already recoverable through their captured command line.
        if default_resume_line(agent, None, None).is_some() {
            if term.labels.get(AGENT_LABEL).map(String::as_str) != Some(agent) {
                wanted.insert(AGENT_LABEL.to_string(), agent.to_string());
            }
            // A command captured for an earlier agent would win over the
            // convention of the agent that runs now, so remove it.
            if captured.is_none() && term.labels.get(RESTORE_LABEL).is_some() {
                wanted.insert(RESTORE_LABEL.to_string(), String::new());
            }
        }
    }

    if wanted.is_empty() {
        None
    } else {
        Some((term.address.clone(), wanted))
    }
}

/// One RPC step needed to carry out a plan.
///
/// Keeping the steps as data instead of sending them from the planner makes the
/// whole restore path inspectable and testable without a core.
#[derive(Debug, Clone, PartialEq)]
pub enum RestoreCall {
    /// Start the program again, keeping the tab identity.
    Run(serde_json::Value),
    /// Drop the dead terminal the new one replaces.
    Rm { terminal: String },
    /// Type the resume command into a parked shell.
    Send { terminal: String, text: String },
}

/// RPC steps for one plan, in the order they must be sent.
pub fn calls(term_address: &str, plan: &RestorePlan) -> Vec<RestoreCall> {
    match plan {
        RestorePlan::Recreate {
            argv,
            line,
            cwd,
            labels,
            name,
        } => {
            let mut params = serde_json::Map::new();
            if let Some(argv) = argv {
                params.insert("argv".to_string(), serde_json::json!(argv));
            }
            if let Some(line) = line {
                params.insert("line".to_string(), serde_json::json!(line));
            }
            if let Some(cwd) = cwd {
                params.insert("cwd".to_string(), serde_json::json!(cwd));
            }
            if let Some(name) = name {
                params.insert("name".to_string(), serde_json::json!(name));
            }
            params.insert("labels".to_string(), serde_json::json!(labels));
            // A restored agent should be parked as a shell on the next core
            // restart, which is the case the SendLine plan covers.
            params.insert("keep".to_string(), serde_json::json!(true));

            vec![
                RestoreCall::Run(serde_json::Value::Object(params)),
                RestoreCall::Rm {
                    terminal: term_address.to_string(),
                },
            ]
        }
        RestorePlan::SendLine {
            terminal, line, ..
        } => vec![RestoreCall::Send {
            terminal: terminal.clone(),
            text: line.clone(),
        }],
    }
}
