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
use std::path::{Path, PathBuf};

use crate::newterm;
use crate::program;
use crate::protocol::types::{Status, Terminal};
use crate::tabstrip;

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
        "junie" => Some("junie"),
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
        // Junie resumes its last session, or the session it is given by id.
        "junie" => match session {
            Some(id) => format!("{program} --resume --session-id {id}"),
            None => format!("{program} --resume"),
        },
        // AGY takes the conversation id with its own long flag.
        _ => match session {
            Some(id) => format!("{program} --conversation {id}"),
            None => format!("{program} -c"),
        },
    })
}

fn is_shell(name: &str) -> bool {
    SHELLS.contains(&program::file_name(name).as_str())
}

/// Agent names, as the labels spell them. A running program is found by
/// matching its process name against these.
const KNOWN_AGENTS: &[&str] = &["pi", "opencode", "agy", "junie", "claude", "codex", "gemini"];

/// Maps the app id a program announces to the name the labels use.
fn normalize_agent(app: &str) -> String {
    match app.trim().to_ascii_lowercase().as_str() {
        // AGY still announces its old product name.
        "antigravity" => "agy".to_string(),
        // Pi is started through `gentle-shell`, which announces itself by its own
        // name: the agent is Pi, the launcher is the harness.
        "gentle-shell" => "pi".to_string(),
        other => other.to_string(),
    }
}

/// Program that launched the agent, read from what runs in the terminal right
/// now.
///
/// The core clears `foreground` when a program ends, so this only answers while
/// the agent is alive; `label_update` stores the answer in [`LAUNCHER_LABEL`] for
/// the moment the tab has to be re-created.
fn launcher_of(term: &Terminal) -> Option<String> {
    let foreground = term.foreground.as_ref()?;

    match program::key(&foreground.name).as_str() {
        "pi" | "pi.cmd" => return Some("pi".to_string()),
        "opencode" | "opencode.cmd" => return Some("opencode".to_string()),
        // Node runs whichever launcher the tab started.
        "node" | "nodejs" => {}
        _ => return None,
    }

    if foreground
        .argv
        .iter()
        .any(|arg| program::file_name(arg) == "gentle-shell.mjs")
    {
        return Some("gentle-shell".to_string());
    }
    if foreground
        .argv
        .iter()
        .any(|arg| program::file_name(arg) == "cli.js" && arg.contains("pi-coding-agent"))
    {
        return Some("pi".to_string());
    }
    None
}

/// The launcher a terminal announces in its own status, when the announcement is
/// the only thing that can name it.
///
/// A restored tab is attached while the core still reports the parked shell as
/// its foreground, and this client does not follow `foreground` events, so
/// `launcher_of` never sees the agent that starts afterwards. The status the
/// agent reports names the same program — `gentle-shell` for Pi started through
/// the harness — and that is what the next restore has to resume with.
///
/// Only the harness is read this way: a bare `pi` or an `opencode` name the same
/// launcher the built-in default already picks, and writing them would rewrite
/// labels on every tab for nothing. That is why the announced `pi` stays silent
/// while a configured `gentle-shell` default is free to fill the gap.
fn launcher_from_status(term: &Terminal) -> Option<String> {
    let app = term
        .status
        .as_ref()?
        .app
        .as_deref()?
        .trim()
        .to_ascii_lowercase();
    match app.as_str() {
        "gentle-shell" => Some("gentle-shell".to_string()),
        _ => None,
    }
}

/// The launcher, from the running argv when that still exists and from the
/// announced status otherwise.
fn launcher_now(term: &Terminal) -> Option<String> {
    launcher_of(term).or_else(|| launcher_from_status(term))
}

/// The agent running in the terminal right now, ignoring the labels: the labels
/// describe what lived there before, and this module is what writes them.
///
/// The launcher is consulted before the process name: Pi and `gentle-shell`
/// run under `node.exe`, so a name match finds nothing where `launcher_of`
/// already read `gentle-shell.mjs` / `pi-coding-agent` `cli.js` out of the
/// argv. A parked shell names no launcher, so this stays `None` there — the
/// title is deliberately never consulted here, because `label_update` relies
/// on `running_agent(term).is_some()` to decide whether overwriting
/// `herdr.cwd` is safe (see the finished-only title fallback in `plan`).
fn running_agent(term: &Terminal) -> Option<String> {
    if let Some(app) = term.status.as_ref().and_then(|status| status.app.as_deref()) {
        let app = normalize_agent(app);
        if !app.is_empty() {
            return Some(app);
        }
    }
    if let Some(launcher) = launcher_of(term) {
        return Some(match launcher.as_str() {
            "gentle-shell" | "pi" => "pi".to_string(),
            other => other.to_string(),
        });
    }
    let program = program::file_name(term.foreground.as_ref().map(|fg| fg.name.as_str()).unwrap_or_default());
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
    match program::key(program).as_str() {
        "agy" => Some("agy"),
        "pi" => Some("pi"),
        "opencode" => Some("opencode"),
        _ => None,
    }
}

/// A Pi title left on a tab the core finished because it stopped
/// (`stopped_by_restart`): the only trace of the agent for tabs that never
/// got `herdr.agent` captured while they ran.
///
/// Scoped strictly to that finished state. A live terminal — above all a
/// parked shell still carrying a stale Pi title — must never be read this
/// way: `label_update` decides from `running_agent` whether overwriting
/// `herdr.cwd` is safe, and a title there would clobber the saved agent
/// directory with the shell's creation directory.
fn agent_from_finished_title(term: &Terminal) -> Option<&'static str> {
    if term.state != "finished" || term.reason.as_deref() != Some("stopped_by_restart") {
        return None;
    }
    let title = term.title.trim();
    if title == "π" || title.starts_with("π ") || title.starts_with("π -") {
        Some("pi")
    } else {
        None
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
        .map(|fg| program::file_name(&fg.name))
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

/// The flags that name a session for one agent.
///
/// Per agent and never guessed: these are only read for an agent hc-tabs knows
/// how to resume, because the same letters mean something else elsewhere —
/// `codex -s <sandbox-mode>`, `codex -c <key=value>`, `gemini -r <index>`.
fn session_flags(agent: &str) -> &'static [&'static str] {
    match agent {
        "agy" => &["--conversation", "--resume", "-r"],
        "opencode" => &["-s", "--session"],
        "pi" => &["--session", "--session-id"],
        "junie" => &["--session-id"],
        _ => &[],
    }
}

/// The flags that resume whatever ran last in the working directory, per agent.
fn continue_flags(agent: &str) -> &'static [&'static str] {
    match agent {
        "agy" | "opencode" => &["-c", "--continue"],
        "pi" => &["-c", "--continue"],
        "junie" => &["--resume"],
        _ => &[],
    }
}

/// The agent a resume line starts, when hc-tabs knows how to resume it.
///
/// `gentle-shell` runs Pi and both read the same session store, so they are one
/// family. A program that is not in this list (`codex`, `claude`, `gemini`) is
/// resumed verbatim from its captured command; its own flags are its own business
/// and are never read as a session id.
fn resume_agent(resume: &str) -> Option<&'static str> {
    let first = resume.split_whitespace().next().unwrap_or(resume);
    match program::key(first).as_str() {
        "pi" | "gentle-shell" => Some("pi"),
        "opencode" => Some("opencode"),
        "agy" | "antigravity" => Some("agy"),
        "junie" => Some("junie"),
        _ => None,
    }
}

/// The id a pinned resume of this agent names, in either `--flag value` or
/// `--flag=value` form.
///
/// A value that starts with `-` belongs to the next flag (`junie --resume
/// --session-id <id>`), so it is skipped rather than taken as an id.
fn pinned_id(resume: &str, agent: &str) -> Option<String> {
    let tokens: Vec<&str> = resume.split_whitespace().collect();
    for (index, token) in tokens.iter().enumerate() {
        for flag in session_flags(agent) {
            if token == flag {
                if let Some(value) = tokens.get(index + 1) {
                    if !value.is_empty() && !value.starts_with('-') {
                        return Some((*value).to_string());
                    }
                }
            } else if let Some(value) = token
                .strip_prefix(flag)
                .and_then(|rest| rest.strip_prefix('='))
            {
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

/// A resume that resolves through the directory lookup: "the most recent session
/// *here*". Only these collide with a sibling's pinned session.
fn continues_here(resume: &str, agent: &str) -> bool {
    resume
        .split_whitespace()
        .any(|token| continue_flags(agent).contains(&token))
}

/// What a resume collides on: the session it names, the directory whose most
/// recent session it would continue, or its own command line.
fn resume_claim(resume: &str, cwd: Option<&str>) -> ResumeClaim {
    let dir = cwd.map(normalize_dir).filter(|dir| !dir.is_empty());
    let command_key = || format!("dir:{}|{resume}", dir.clone().unwrap_or_default());
    let Some(agent) = resume_agent(resume) else {
        // Not an agent hc-tabs resumes by convention: the line is a captured
        // command, so it only collides with the identical command in the same
        // directory, exactly as before.
        return ResumeClaim::Command {
            key: command_key(),
        };
    };
    if let Some(id) = pinned_id(resume, agent) {
        return ResumeClaim::Session {
            // By family and id, not by line: `gentle-shell --session X` and
            // `pi --session X` are one conversation, and resuming it twice is
            // the whole bug.
            key: format!("session:{agent}|{id}"),
            dir,
            family: agent.to_string(),
        };
    }
    if continues_here(resume, agent) {
        // By family and directory: `pi -c` and `gentle-shell -c` continue the
        // same store in the same folder, so they are one resume.
        return ResumeClaim::Directory {
            key: format!("continue:{agent}|{}", dir.clone().unwrap_or_default()),
            dir,
            family: agent.to_string(),
        };
    }
    ResumeClaim::Command {
        key: command_key(),
    }
}

pub fn plan(term: &Terminal) -> Option<RestorePlan> {
    plan_with(term, &ResumeDefaults::default())
}

/// Defaults the planner cannot read from a terminal, for the cases where no
/// label and no running program can answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResumeDefaults {
    /// The launcher a `pi` tab resumes with when nothing about it was ever
    /// recorded. `None` is the built-in answer, a bare `pi`.
    ///
    /// A tab that ran `gentle-shell` and never got the `herdr.launcher` label is
    /// otherwise stuck: it comes back as `pi`, announces `status.app = pi`, and
    /// the next restore reads that back. Only a default breaks the loop.
    pub pi_launcher: Option<String>,
}

/// The configured defaults, from the `config.toml` the keymap already reads
/// (`%APPDATA%\herdr\config.toml`).
///
/// Read when the restore plans, not once at startup: the file is small and a
/// value cached for the life of the process would be the one before the user's
/// edit.
pub fn defaults_from_config() -> ResumeDefaults {
    let Ok(appdata) = std::env::var("APPDATA") else {
        return ResumeDefaults::default();
    };
    let path = std::path::PathBuf::from(appdata)
        .join("herdr")
        .join("config.toml");
    let Ok(content) = std::fs::read_to_string(path) else {
        return ResumeDefaults::default();
    };
    ResumeDefaults {
        pi_launcher: pi_launcher_from_config(&content),
    }
}

/// `[restore] pi_launcher`, when it names a launcher this module can start.
///
/// Only that section counts, and only the two programs Pi is resumed with: an
/// unknown value is ignored instead of becoming a program that does not exist,
/// so a typo leaves the previous behaviour in place. Like TOML, the last
/// assignment of the key is the one that counts.
fn pi_launcher_from_config(text: &str) -> Option<String> {
    // A file saved by an editor that marks UTF-8 with a BOM would otherwise
    // lose its first section, and the setting with it.
    let text = text.trim_start_matches('\u{feff}');
    let mut in_restore = false;
    let mut value: Option<&str> = None;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            in_restore = name.trim() == "restore";
            continue;
        }
        if !in_restore {
            continue;
        }
        let Some((key, raw)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "pi_launcher" {
            continue;
        }
        value = Some(raw.trim().trim_matches(['"', '\'']));
    }
    match value? {
        "gentle-shell" => Some("gentle-shell".to_string()),
        "pi" => Some("pi".to_string()),
        _ => None,
    }
}

pub fn plan_with(term: &Terminal, defaults: &ResumeDefaults) -> Option<RestorePlan> {
    let session = term.labels.get(SESSION_LABEL).map(|s| s.as_str());
    // The label survives the program; the foreground only exists while it runs.
    let detected_launcher = launcher_now(term);
    let launcher = term
        .labels
        .get(LAUNCHER_LABEL)
        .map(|launcher| launcher.trim())
        // An empty label records nothing: it must not outrank what the program
        // or the default can name.
        .filter(|launcher| !launcher.is_empty())
        .or(detected_launcher.as_deref())
        // The configured default is the last resort, and it only decides the
        // program for `pi`: no other agent's resume reads a launcher.
        .or(defaults.pi_launcher.as_deref());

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
            let agent = agent_of(term)
                .or_else(|| bare_agent.map(str::to_string))
                .or_else(|| agent_from_finished_title(term).map(str::to_string));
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
            //
            // The core also clears `foreground` when it parks and reports the
            // new shell only later, through a `foreground` event that can land
            // after the one-shot startup restore (seen on a cold boot: `hc-tabs`
            // subscribed before the core named `pwsh.exe`). A live terminal with
            // no foreground and no status is therefore that same parked shell;
            // without status nothing is running to type into, and the agent
            // label is still what decides whether there is a resume to send.
            let foreground_unknown = term.foreground.is_none();
            let parked = (foreground_is_shell || foreground_unknown) && term.status.is_none();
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
///
/// A pinned plan always survives: it names its session, so it is the only one
/// that can be restored as asked, and dropping it would lose the exact
/// conversation. That also makes it the owner of its directory *for its own
/// program*: a `-c` sibling of the same agent there usually resumes the most
/// recently used session of that folder, which is the pinned one. So the pinned
/// plans claim first, whatever order the tabs arrive in, and a `-c` that finds
/// its directory taken is the one that gives way. Without this, pinning one tab
/// of a folder turned a transient collision into a permanent one: the `-c`
/// sibling adopted the pinned session and the pin wrote it back as its own.
///
/// The claim is deliberately narrow. It only reaches resumes that resolve
/// through a directory lookup (`-c`) and only within one program family: a
/// captured command such as `codex.exe --profile work` names what it runs and
/// keeps every argument, and an `opencode -c` is untouched by a pinned `pi`
/// session in the same folder, because the two never read the same store.
pub fn dedupe_resumes(plans: Vec<(String, RestorePlan)>) -> Vec<(String, RestorePlan)> {
    let claims: Vec<Option<(ResumeClaim, RestorePlan)>> =
        plans.iter().map(|(_, plan)| strip_resume(plan)).collect();

    let mut seen: HashSet<String> = HashSet::new();
    let mut keep = vec![true; plans.len()];

    for (index, claim) in claims.iter().enumerate() {
        if let Some((ResumeClaim::Session { key, dir, family }, _)) = claim {
            keep[index] = seen.insert(key.clone());
            if let Some(dir) = dir {
                seen.insert(owned_dir_key(family, dir));
            }
        }
    }
    for (index, claim) in claims.iter().enumerate() {
        match claim {
            Some((ResumeClaim::Directory { key, dir, family }, _)) => {
                let taken = dir
                    .as_deref()
                    .map(|dir| seen.contains(&owned_dir_key(family, dir)));
                keep[index] = taken != Some(true) && seen.insert(key.clone());
            }
            Some((ResumeClaim::Command { key }, _)) => {
                keep[index] = seen.insert(key.clone());
            }
            _ => {}
        }
    }

    plans
        .into_iter()
        .zip(claims)
        .enumerate()
        .map(|(index, ((address, plan), claim))| match claim {
            Some((_, fresh)) if !keep[index] => (address, fresh),
            _ => (address, plan),
        })
        .collect()
}

/// What a resume collides on.
enum ResumeClaim {
    /// The resume names its session (`--session <id>` and friends).
    Session {
        key: String,
        dir: Option<String>,
        family: String,
    },
    /// The resume continues whatever ran last in a directory (`-c`).
    Directory {
        key: String,
        dir: Option<String>,
        family: String,
    },
    /// The resume carries its own command and arguments: it only collides with
    /// the very same command in the same directory, as it always did.
    Command { key: String },
}

/// The directory a pinned plan owns, for one program family.
///
/// Keyed by family because `opencode -c` and a pinned `pi` session can share a
/// folder without being able to reach each other: each agent has its own store.
fn owned_dir_key(family: &str, dir: &str) -> String {
    format!("owned:{family}|{dir}")
}

/// The resume a plan would run, with the plan that runs none and what the resume
/// claims. `None` for a plan with no resume line: nothing to compare.
fn strip_resume(plan: &RestorePlan) -> Option<(ResumeClaim, RestorePlan)> {
    match plan {
        RestorePlan::Recreate {
            line: Some(line),
            cwd,
            labels,
            name,
            ..
        } => {
            let (prefix, resume) = split_resume(line);
            Some((
                resume_claim(resume, cwd.as_deref()),
                RestorePlan::Recreate {
                    line: Some(format!("{prefix}{}", without_resume_flags(resume))),
                    argv: None,
                    cwd: cwd.clone(),
                    labels: labels.clone(),
                    name: name.clone(),
                },
            ))
        }
        RestorePlan::SendLine {
            terminal,
            line,
            cwd,
        } => {
            let (prefix, resume) = split_resume(line);
            Some((
                resume_claim(resume, cwd.as_deref()),
                RestorePlan::SendLine {
                    terminal: terminal.clone(),
                    line: format!("{prefix}{}", without_resume_flags(resume)),
                    cwd: cwd.clone(),
                },
            ))
        }
        // Nothing with a resume line: nothing to deduplicate.
        _ => None,
    }
}

/// All terminals of a space that can be restored, in tab order.
pub fn candidates<'a>(terms: impl IntoIterator<Item = &'a Terminal>) -> Vec<(&'a Terminal, RestorePlan)> {
    candidates_with(terms, &ResumeDefaults::default())
}

/// [`candidates`], with the defaults the user configured.
pub fn candidates_with<'a>(
    terms: impl IntoIterator<Item = &'a Terminal>,
    defaults: &ResumeDefaults,
) -> Vec<(&'a Terminal, RestorePlan)> {
    terms
        .into_iter()
        .filter(|term| term.state == "finished" || term.state == "live")
        .filter_map(|term| plan_with(term, defaults).map(|plan| (term, plan)))
        .collect()
}

/// The label that names the agent living in the terminal. The core clears
/// `status` when it parks a terminal, so this label is the only trace that
/// survives a restart.
pub const AGENT_LABEL: &str = "herdr.agent";

/// The label that pins the exact session the agent is running in this
/// terminal, so a restore resumes that session instead of guessing with
/// `-c` (the most recent session of the working directory, which belongs
/// to whichever tab ran last in a shared folder). Pi's hook writes it
/// directly (`scripts/pi/hc-session-label.ts`); for the other agents
/// `label_update` discovers it while the agent runs: from the session
/// records the core tracks for the terminal, from a pinned flag in the
/// running argv, or — Junie only — from its per-process registry.
pub const SESSION_LABEL: &str = "herdr.session";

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

/// The session id the agent running in this terminal is actually on, when
/// any source states it plainly. Guessing is not offered: with no source
/// there is no pin, and the restore falls back to `-c` as before.
///
/// A named launch and Junie's registry are identities: the id was requested or
/// recorded for this process. A session record is an observation of whatever the
/// agent ended up in, which under `-c` is the most recent session of the folder
/// — so it only counts when no other tab claims it.
fn discovered_session_id(
    term: &Terminal,
    agent: &str,
    claimed_elsewhere: &HashSet<String>,
) -> Option<String> {
    argv_session_id(term, agent)
        .or_else(|| {
            if agent == "junie" {
                junie_session_id(term)
            } else {
                None
            }
        })
        .or_else(|| record_session_id(term, agent, claimed_elsewhere))
}

/// The id of a session record the core tracks for this terminal.
///
/// Only a record the running agent itself reported counts (`app` must name
/// it): a record an earlier agent left in the same tab means nothing to
/// this one's resume flags. With one such record the pin is that record;
/// with several, only a title match with the terminal's status names one.
///
/// The claimed ids are discarded *after* the record is chosen, never before:
/// filtering first would leave a lone stale record looking like the obvious
/// answer and it would be pinned in place of the session the tab is running.
fn record_session_id(
    term: &Terminal,
    agent: &str,
    claimed_elsewhere: &HashSet<String>,
) -> Option<String> {
    let mine: Vec<(&String, &Status)> = term
        .records
        .iter()
        .filter(|(_, status)| {
            status
                .app
                .as_deref()
                .map(normalize_agent)
                .as_deref()
                == Some(agent)
        })
        .collect();
    let chosen = match mine.as_slice() {
        [(id, _)] => Some((*id).clone()),
        _ => {
            let title = term.status.as_ref().and_then(|status| status.title.as_deref());
            let title = title.filter(|title| !title.is_empty())?;
            let mut titled = mine
                .iter()
                .filter(|(_, status)| status.title.as_deref() == Some(title));
            let (id, _) = titled.next()?;
            if titled.next().is_some() {
                return None;
            }
            Some((*id).clone())
        }
    }?;
    // A folder several tabs share makes `-c` land on whatever ran last, so an id
    // a sibling already holds says nothing about this tab.
    if claimed_elsewhere.contains(&chosen) {
        return None;
    }
    Some(chosen)
}

/// The session id a pinned launch already carries in the running argv
/// (`agy --conversation <id>`, `opencode -s <id>`, `pi --session <id>`,
/// `junie --session-id <id>`), in either `--flag value` or `--flag=value`
/// form. A `-c`-style launch carries no id and pins nothing.
fn argv_session_id(term: &Terminal, agent: &str) -> Option<String> {
    // The same per-agent table the dedupe reads, so a flag can never mean one
    // thing while capturing and another while planning.
    let flags = session_flags(agent);
    if flags.is_empty() {
        return None;
    }
    let argv = &term.foreground.as_ref()?.argv;
    for (index, arg) in argv.iter().enumerate() {
        for flag in flags {
            if arg == flag {
                if let Some(value) = argv.get(index + 1) {
                    if !value.is_empty() && !value.starts_with('-') {
                        return Some(value.clone());
                    }
                }
            } else if let Some(value) = arg
                .strip_prefix(flag)
                .and_then(|rest| rest.strip_prefix('='))
            {
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

/// Where Junie keeps one registry file per process it starts. The
/// `HC_JUNIE_PROCESSES_DIR` override exists for tests and relocated homes.
fn junie_processes_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("HC_JUNIE_PROCESSES_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_default();
    PathBuf::from(home).join(".junie").join("processes")
}

/// The Junie session of the foreground process, from its registry entry
/// (`<pid>-<sessionId>-<hash>.json` holding `{pid, sessionId, projectPath}`).
/// Both the pid and, when known, the project path must agree: a recycled
/// pid or a session of another checkout is not this terminal's session.
fn junie_session_id(term: &Terminal) -> Option<String> {
    let pid = term.foreground.as_ref()?.pid;
    if pid <= 0 {
        return None;
    }
    junie_session_id_in(
        &junie_processes_dir(),
        pid,
        term.current_working_dir(),
    )
}

fn junie_session_id_in(dir: &Path, pid: i32, cwd: Option<&str>) -> Option<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| {
            entry
                .ok()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
        })
        .collect();
    names.sort();
    let prefix = format!("{pid}-");
    for name in names {
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let Some(stem) = rest.strip_suffix(".json") else {
            continue;
        };
        // `<sessionId>-<hash>`: the id itself carries dashes, the hash is
        // the last segment.
        let Some((session_id, _hash)) = stem.rsplit_once('-') else {
            continue;
        };
        let Ok(content) = std::fs::read_to_string(dir.join(&name)) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&content) else {
            continue;
        };
        if value.get("pid").and_then(|v| v.as_i64()) != Some(pid as i64) {
            continue;
        }
        if value.get("sessionId").and_then(|v| v.as_str()) != Some(session_id) {
            continue;
        }
        if let (Some(project), Some(cwd)) = (
            value.get("projectPath").and_then(|v| v.as_str()),
            cwd,
        ) {
            if !same_dir(Some(project), Some(cwd)) {
                continue;
            }
        }
        return Some(session_id.to_string());
    }
    None
}

/// The sessions the other tabs of a space already claim.
///
/// A session an agent reports for itself is only this tab's when no sibling
/// claims it: in a folder several tabs share, `-c` resumes the most recent
/// session there, which is exactly the one the pinned sibling is running. Two
/// tabs in one conversation is what the pin was meant to prevent, so an id a
/// sibling already holds is never written onto this one.
pub fn sessions_claimed_by_others(terms: &[Terminal], address: &str) -> HashSet<String> {
    terms
        .iter()
        .filter(|term| term.address != address)
        .filter_map(|term| term.labels.get(SESSION_LABEL))
        .filter(|session| !session.is_empty())
        .cloned()
        .collect()
}

/// The label writes needed so this terminal is still recognized after the core
/// parks it, when any write is needed at all.
///
/// The core keeps the labels but clears `status` and `foreground` when it parks
/// a kept terminal on restart, so the agent has to be named in a label while it
/// still runs: a tab created from here carries no `herdr.agent` of its own, and
/// without that label the parked shell is just a shell.
///
/// `claimed_elsewhere` carries the sessions the other tabs of the space already
/// hold, which is what keeps a `-c` tab from adopting its pinned sibling's.
pub fn label_update(
    term: &Terminal,
    claimed_elsewhere: &HashSet<String>,
) -> Option<(String, HashMap<String, String>)> {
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
    if let Some(launcher) = launcher_now(term) {
        if term.labels.get(LAUNCHER_LABEL).map(String::as_str) != Some(launcher.as_str()) {
            wanted.insert(LAUNCHER_LABEL.to_string(), launcher);
        }
    }

    let agent_now = running_agent(term);

    // Where the agent works right now. Only while one is actually running: a
    // parked shell still carries `herdr.agent` from before the restart, and
    // capturing its directory would overwrite the saved project path with the
    // terminal's original creation folder.
    if agent_now.is_some() {
        if let Some(cwd) = term.current_working_dir() {
            if term.labels.get(CWD_LABEL).map(String::as_str) != Some(cwd) {
                wanted.insert(CWD_LABEL.to_string(), cwd.to_string());
            }
        }
    }

    if let Some(agent) = agent_now.as_deref() {
        // Pin the exact session while it is knowable. Without the pin the
        // restore guesses with `-c`, which in a folder several tabs share
        // resumes whichever session ran last — possibly another tab's.
        if let Some(session) = discovered_session_id(term, agent, claimed_elsewhere) {
            if term.labels.get(SESSION_LABEL).map(String::as_str) != Some(session.as_str()) {
                wanted.insert(SESSION_LABEL.to_string(), session);
            }
        }
        // Only the agents that resume themselves need naming: the others are
        // already recoverable through their captured command line.
        if default_resume_line(agent, None, None).is_some() {
            if term.labels.get(AGENT_LABEL).map(String::as_str) != Some(agent) {
                wanted.insert(AGENT_LABEL.to_string(), agent.to_string());
            }
            // A command captured for an earlier agent would win over the
            // convention of the agent that runs now, so remove it.
            if captured.is_none() && term.labels.contains_key(RESTORE_LABEL) {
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

/// Stores a reported `status` on the terminal and captures the restore
/// labels that status makes visible, if any.
///
/// An agent started in a tab the user never switched away from and back to
/// announces itself only here, so without this the labels are never written
/// before a core restart. The capture is applied to the terminal's own
/// labels (the way the core applies `terminal.label`) before it is returned,
/// which keeps every following status event — and the core's `labels` echo
/// of this write — from re-sending the same `terminal.label`.
pub fn on_status(
    term: &mut Terminal,
    status: Status,
    claimed_elsewhere: &HashSet<String>,
) -> Option<(String, HashMap<String, String>)> {
    term.status = Some(status);
    let update = label_update(term, claimed_elsewhere)?;
    crate::tabstrip::apply_labels(term, &update.1);
    Some(update)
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

/// Give a recreated tab the name its own label shows, when it has none yet.
///
/// The core has no `terminal.rename`: a name is set by `terminal.run` and never
/// changes. A tab that only ever got a label (the strip's rename, a hand-written
/// `hc run --label herdr.tab=`) is therefore reachable by that name nowhere, and
/// re-creating it is the last moment it can be: from then on `hc send <tab>`
/// works for it.
///
/// `taken` must be **every live name of the core**, not the names of the space
/// this plan belongs to: the core keeps names unique across all of them, and a
/// `terminal.run` refused with `name_taken` is a tab that never comes back.
///
/// Only a free name is used, and only once. Two tabs renamed alike would
/// otherwise both ask for it, and the second `terminal.run` would fail. A name a
/// plan already brings is kept and reserved before any derivation, so the name a
/// tab was born with always wins over the label a rename put on it.
pub fn assign_names(plans: &mut [(String, RestorePlan)], taken: &HashSet<String>) {
    let mut taken = taken.clone();
    for (_, plan) in plans.iter() {
        if let RestorePlan::Recreate {
            name: Some(name), ..
        } = plan
        {
            taken.insert(name.clone());
        }
    }

    for (_, plan) in plans.iter_mut() {
        let RestorePlan::Recreate { name, labels, .. } = plan else {
            continue;
        };
        if name.is_some() {
            continue;
        }
        let title = labels
            .get(tabstrip::NAME_LABEL)
            .map(String::as_str)
            .unwrap_or_default();
        if let Some(derived) = newterm::name_for(title, &taken) {
            taken.insert(derived.clone());
            *name = Some(derived);
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn registry_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hc-junie-unit-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("registry dir");
        dir
    }

    fn registry_entry(dir: &Path, pid: i32, session: &str, project: &str) {
        let name = format!("{pid}-{session}-3fc3795cdd7f.json");
        let project = project.replace('\\', "\\\\");
        let body = format!(
            r#"{{"pid":{pid},"sessionId":"{session}","projectPath":"{project}","startedAt":1790000000000,"version":"4231.3"}}"#
        );
        std::fs::write(dir.join(name), body).expect("registry entry");
    }

    #[test]
    fn junie_registry_matches_only_the_pid_and_project_it_belongs_to() {
        let dir = registry_dir("match");
        registry_entry(&dir, 4242, "session-261207-211942-1wff", r"C:\work");

        assert_eq!(
            junie_session_id_in(&dir, 4242, Some("C:\\work")).as_deref(),
            Some("session-261207-211942-1wff")
        );
        assert_eq!(
            junie_session_id_in(&dir, 4242, Some("C:\\elsewhere")),
            None,
            "a session of another checkout is not this terminal's"
        );
        assert_eq!(
            junie_session_id_in(&dir, 9999, Some("C:\\work")),
            None,
            "another process's registry entry names another session"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_title_match_names_one_record_among_several() {
        let term: Terminal = serde_json::from_str(
            r#"{
              "address": "t1", "title": "OC | Alpha", "state": "live",
              "status": {"app": "opencode", "state": "idle", "title": "Alpha"},
              "records": {
                "ses_alpha": {"app": "opencode", "state": "idle", "title": "Alpha"},
                "ses_beta": {"app": "opencode", "state": "idle", "title": "Beta"}
              }
            }"#,
        )
        .expect("terminal json");
        assert_eq!(
            record_session_id(&term, "opencode", &HashSet::new()).as_deref(),
            Some("ses_alpha")
        );

        let mut untitled = term.clone();
        untitled.status = None;
        assert_eq!(
            record_session_id(&untitled, "opencode", &HashSet::new()),
            None,
            "with no title to arbitrate, no record is guessed"
        );
    }

    #[test]
    fn a_claimed_record_is_not_replaced_by_another_one() {
        let term: Terminal = serde_json::from_str(
            r#"{
              "address": "t2", "title": "OC | Alpha", "state": "live",
              "status": {"app": "opencode", "state": "idle", "title": "Alpha"},
              "records": {
                "ses_alpha": {"app": "opencode", "state": "working", "title": "Alpha"},
                "ses_beta": {"app": "opencode", "state": "idle", "title": "Beta"}
              }
            }"#,
        )
        .expect("terminal json");

        let claimed: HashSet<String> = ["ses_alpha".to_string()].into_iter().collect();
        assert_eq!(
            record_session_id(&term, "opencode", &claimed),
            None,
            "the session this tab runs belongs to a sibling; the other record is a stranger"
        );
        assert_eq!(
            record_session_id(&term, "opencode", &HashSet::new()).as_deref(),
            Some("ses_alpha"),
            "without the claim, the title still names the session this tab is on"
        );
    }

    #[test]
    fn the_configured_launcher_is_read_from_the_restore_section() {
        let text = "[terminal]
default_shell = \"pwsh.exe\"

[restore]
pi_launcher = \"gentle-shell\"
";
        assert_eq!(pi_launcher_from_config(text).as_deref(), Some("gentle-shell"));
    }

    #[test]
    fn the_configured_launcher_outside_the_restore_section_is_ignored() {
        let text = "[terminal]
pi_launcher = \"gentle-shell\"
";
        assert_eq!(
            pi_launcher_from_config(text),
            None,
            "a key of another section is not this setting"
        );
    }

    #[test]
    fn an_unknown_launcher_value_is_ignored() {
        let text = "[restore]
pi_launcher = \"cmd\"
";
        assert_eq!(
            pi_launcher_from_config(text),
            None,
            "a value that names no launcher must not become one"
        );
    }

    #[test]
    fn a_comment_after_the_value_is_not_part_of_it() {
        let text = "[restore]
pi_launcher = \"gentle-shell\"  # the harness
";
        assert_eq!(pi_launcher_from_config(text).as_deref(), Some("gentle-shell"));
    }

    #[test]
    fn a_bare_pi_is_a_setting_the_user_can_state() {
        let text = "[restore]
pi_launcher = 'pi'
";
        assert_eq!(pi_launcher_from_config(text).as_deref(), Some("pi"));
    }

    #[test]
    fn a_file_saved_with_a_bom_still_states_the_launcher() {
        let text = "\u{feff}[restore]\npi_launcher = \"gentle-shell\"\n";
        assert_eq!(pi_launcher_from_config(text).as_deref(), Some("gentle-shell"));
    }

    #[test]
    fn the_last_assignment_of_the_key_wins_like_toml() {
        let text = "[restore]\npi_launcher = \"gentle-shell\"\npi_launcher = \"pi\"\n";
        assert_eq!(pi_launcher_from_config(text).as_deref(), Some("pi"));
    }

    /// The case that commit `2b986b5` left open: the suffix came off before the
    /// lowercasing, so `agy.EXE` was not an agent while `agy.exe` was. Every
    /// spelling is one key now, and this is the test that says so.
    #[test]
    fn a_program_written_in_any_case_names_the_same_agent() {
        for program in [
            "agy",
            "agy.exe",
            "AGY.EXE",
            r"C:\tools\AgY.Exe",
            "C:/tools/agy.EXE",
        ] {
            assert_eq!(
                agent_from_bare_program(program),
                Some("agy"),
                "{program} names AGY"
            );
            assert_eq!(
                resume_agent(program),
                Some("agy"),
                "{program} resumes as AGY"
            );
        }

        for shell in [
            "pwsh.exe",
            "PWSH.EXE",
            r"C:\Program Files\PowerShell\7\PowerShell.EXE",
        ] {
            assert!(
                is_shell(shell),
                "{shell} is a shell, whatever its case"
            );
        }
    }
}
