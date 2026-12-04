//! Capturing a resume command while the agent is still running.
//!
//! A terminal started as a shell and then used to launch an agent reports its
//! original `argv` as that shell. Once it finishes, the core reports no
//! foreground process either, so the agent's command is only recoverable if it
//! was stored while the agent was alive.

use hc_tabs::protocol::types::Terminal;
use hc_tabs::restore::{
    capture_line, label_update, plan, RestorePlan, AGENT_LABEL, CWD_LABEL, LAUNCHER_LABEL,
    RESTORE_LABEL,
};

fn term(json: &str) -> Terminal {
    serde_json::from_str(json).expect("valid terminal json")
}

/// A live AGY pane: shell argv, agent as the foreground process.
const LIVE_AGY: &str = r#"{
  "address": "t21", "title": "agy", "state": "live", "keep": true, "turn": 12,
  "cwd": "C:\\work", "argv": ["C:\\WINDOWS\\system32\\cmd.exe"],
  "foreground": {"pid": 7848, "name": "agy.EXE",
                 "argv": ["%USERPROFILE%\\agy\\bin\\agy.EXE", "--conversation", "a0d66fd1"],
                 "cwd": "C:\\work"},
  "status": {"app": "antigravity", "state": "idle"},
  "labels": {"herdr.agent": "agy", "herdr.space": "WORK-CLUSTER"}
}"#;

/// A live agent with no resume convention of its own: its command line is the
/// only way back, so it has to be captured while it runs.
const LIVE_CODEX: &str = r#"{
  "address": "t70", "title": "codex", "state": "live", "keep": true, "turn": 3,
  "cwd": "C:/dev/hc-tabs", "argv": ["pwsh.exe"],
  "foreground": {"pid": 9, "name": "codex.exe",
                 "argv": ["C:/tools/codex.exe", "--profile", "work"],
                 "cwd": "C:/dev/hc-tabs"},
  "status": {"app": "codex", "state": "working"},
  "labels": {"herdr.agent": "codex", "herdr.space": "work"}
}"#;

/// A live Pi pane: node runs gentle-pi, but Pi resumes itself with `pi -c`.
const LIVE_PI: &str = r#"{
  "address": "t2v", "title": "pi", "state": "live", "turn": 19,
  "cwd": "C:\\dev", "argv": ["pwsh.exe"],
  "foreground": {"pid": 2, "name": "node.exe", "argv": ["node.exe", "gentle-shell.mjs"], "cwd": "C:\\dev"},
  "status": {"app": "pi", "state": "working"},
  "labels": {"herdr.agent": "pi", "herdr.space": "work"}
}"#;

/// A tab hc-tabs created itself (`t33`/`t34` on this machine): the core never
/// got a `herdr.agent` label, so the agent only announces itself through its
/// status, which the core clears when it parks the terminal on restart.
const LIVE_PI_WITHOUT_AGENT_LABEL: &str = r#"{
  "address": "t34", "title": "t34", "state": "live", "keep": true, "turn": 9,
  "cwd": "C:\\dev\\hc-tabs", "argv": ["C:\\Program Files\\PowerShell\\7\\pwsh.exe"],
  "foreground": {"pid": 5, "name": "node.exe", "argv": ["node.exe"], "cwd": "C:\\dev\\hc-tabs"},
  "status": {"app": "pi", "state": "working"},
  "labels": {"herdr.space": "work", "herdr.seen": "9", "where": "hc-tabs / 2"}
}"#;

/// The same situation for OpenCode, which only shows up as the foreground
/// program (no status announcement and no labels).
const LIVE_OPENCODE_WITHOUT_LABELS: &str = r#"{
  "address": "t36", "title": "t36", "state": "live", "keep": true, "turn": 2,
  "cwd": "C:\\dev", "argv": ["pwsh.exe"],
  "foreground": {"pid": 6, "name": "opencode.exe", "argv": ["opencode.exe"], "cwd": "C:\\dev"},
  "labels": {"herdr.space": "work"}
}"#;

/// A kept terminal the core parked as a shell.
const PARKED_SHELL: &str = r#"{
  "address": "t2q", "title": "pwsh", "state": "live", "keep": true, "turn": 0,
  "cwd": "C:\\work", "argv": ["pwsh.exe"],
  "foreground": {"pid": 1, "name": "pwsh.exe", "argv": ["pwsh.exe"], "cwd": "C:\\work"},
  "labels": {"herdr.agent": "pi", "herdr.space": "work"}
}"#;

#[test]
fn a_program_without_a_convention_is_captured_for_later_restoration() {
    assert_eq!(
        capture_line(&term(LIVE_CODEX)).as_deref(),
        Some("C:/tools/codex.exe --profile work")
    );
}

/// AGY gained a convention, so it is no longer captured: its bare `agy.exe` argv
/// (all the core reports for a program started from a shell) told us nothing.
#[test]
fn agy_is_resumed_by_its_own_flags_instead_of_a_captured_command() {
    assert_eq!(capture_line(&term(LIVE_AGY)), None);

    let mut finished = term(LIVE_AGY);
    finished.state = "finished".to_string();
    finished.foreground = None;
    match plan(&finished).expect("agy knows how to continue") {
        RestorePlan::Recreate { line, .. } => assert_eq!(line.as_deref(), Some("agy -c")),
        other => panic!("expected Recreate, got {other:?}"),
    }
}
#[test]
fn conventional_agents_are_not_captured() {
    assert_eq!(capture_line(&term(LIVE_PI)), None, "pi resumes with pi -c");
    assert_eq!(capture_line(&term(PARKED_SHELL)), None, "a parked shell runs nothing");
}

#[test]
fn capture_is_written_to_labels_once() {
    let mut term = term(LIVE_CODEX);
    let (address, labels) = label_update(&term).expect("first capture");
    assert_eq!(address, "t70");
    let line = labels[RESTORE_LABEL].clone();

    term.labels.insert(RESTORE_LABEL.to_string(), line);
    let cwd = labels[CWD_LABEL].clone();
    term.labels.insert(CWD_LABEL.to_string(), cwd);
    assert_eq!(label_update(&term), None, "an unchanged command must not be rewritten");
}
#[test]
fn a_conventional_agent_is_persisted_in_labels() {
    let (address, labels) = label_update(&term(LIVE_PI_WITHOUT_AGENT_LABEL)).expect("first capture");
    assert_eq!(address, "t34");
    assert_eq!(labels.get(AGENT_LABEL).map(String::as_str), Some("pi"));
    assert!(!labels.contains_key(RESTORE_LABEL), "pi resumes by convention, nothing to capture");
}

#[test]
fn an_agent_seen_only_as_the_foreground_program_is_persisted() {
    let (address, labels) = label_update(&term(LIVE_OPENCODE_WITHOUT_LABELS)).expect("first capture");
    assert_eq!(address, "t36");
    assert_eq!(labels.get(AGENT_LABEL).map(String::as_str), Some("opencode"));
}

#[test]
fn a_persisted_agent_label_is_not_rewritten() {
    let mut term = term(LIVE_PI_WITHOUT_AGENT_LABEL);
    term.labels.insert(AGENT_LABEL.to_string(), "pi".to_string());
    term.labels.insert(CWD_LABEL.to_string(), r"C:\dev\hc-tabs".to_string());
    assert_eq!(label_update(&term), None, "the label is already right");
}

/// A command captured for a previous agent would win over the convention of the
/// agent that runs now, so it has to be removed.
#[test]
fn a_stale_captured_command_is_cleared_when_a_conventional_agent_runs() {
    let mut term = term(LIVE_PI);
    term.labels
        .insert(RESTORE_LABEL.to_string(), "agy --conversation a0d66fd1".to_string());

    let (_, labels) = label_update(&term).expect("the stale command must go");
    assert_eq!(
        labels.get(RESTORE_LABEL).map(String::as_str),
        Some(""),
        "an empty value removes the label in the core"
    );
    assert!(!labels.contains_key(AGENT_LABEL), "pi is already labelled");
}

#[test]
fn a_finished_terminal_is_not_captured() {
    let mut term = term(LIVE_AGY);
    term.state = "finished".to_string();
    assert_eq!(capture_line(&term), None);
}

/// The whole point: what was captured while alive is what restores it later.
#[test]
fn a_captured_command_makes_a_conventionless_agent_restorable() {
    let mut term = term(LIVE_CODEX);
    let (_, labels) = label_update(&term).expect("captured while alive");
    let line = labels[RESTORE_LABEL].clone();

    term.state = "finished".to_string();
    term.foreground = None;
    term.argv = vec!["cmd.exe".to_string()];
    term.labels.insert(RESTORE_LABEL.to_string(), line);

    match plan(&term).expect("the captured command is the answer") {
        RestorePlan::Recreate { line, .. } => {
            assert_eq!(line.as_deref(), Some("C:/tools/codex.exe --profile work"));
        }
        other => panic!("expected Recreate, got {other:?}"),
    }
}
#[test]
fn the_launcher_that_started_the_agent_is_stored_in_labels() {
    let (address, labels) = label_update(&term(LIVE_PI)).expect("first capture");
    assert_eq!(address, "t2v");
    assert_eq!(labels.get(LAUNCHER_LABEL).map(String::as_str), Some("gentle-shell"));

    let mut term = term(LIVE_PI);
    term.labels.insert(LAUNCHER_LABEL.to_string(), "gentle-shell".to_string());
    term.labels.insert(CWD_LABEL.to_string(), r"C:\dev".to_string());
    assert_eq!(label_update(&term), None, "the launcher label is already right");
}

/// A Pi started straight from its own bundle is a bare `pi`; a node process that
/// names neither launcher gets no label invented for it.
#[test]
fn a_bare_pi_launcher_is_named_and_an_unknown_node_is_not() {
    let mut bare_pi = term(LIVE_PI);
    let mut foreground = bare_pi.foreground.clone().expect("foreground");
    foreground.argv = vec![
        "node.exe".to_string(),
        "C:/nvm4w/nodejs/node_modules/gentle-pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js".to_string(),
    ];
    bare_pi.foreground = Some(foreground);
    let (_, labels) = label_update(&bare_pi).expect("first capture");
    assert_eq!(labels.get(LAUNCHER_LABEL).map(String::as_str), Some("pi"));

    // `node.exe` on its own says nothing about how Pi was started.
    let (_, labels) = label_update(&term(LIVE_PI_WITHOUT_AGENT_LABEL)).expect("first capture");
    assert!(
        !labels.contains_key(LAUNCHER_LABEL),
        "an unrecognized node process keeps the default launcher"
    );
}

/// The core parks a kept terminal in the directory it was *created* in, so where
/// the agent worked has to be captured while it runs.
#[test]
fn the_directory_the_agent_works_in_is_stored_in_labels() {
    let (address, labels) = label_update(&term(LIVE_PI)).expect("first capture");
    assert_eq!(address, "t2v");
    assert_eq!(
        labels.get(CWD_LABEL).map(String::as_str),
        Some(r"C:\dev"),
        "the foreground process directory, not the terminal's original one"
    );

    // A `cd` in the pane shows up in `foreground.cwd`, so the label follows it.
    let mut moved = term(LIVE_PI);
    moved.labels.insert(CWD_LABEL.to_string(), r"C:\dev".to_string());
    let mut foreground = moved.foreground.clone().expect("foreground");
    foreground.cwd = Some(r"C:\dev\hc-tabs".to_string());
    moved.foreground = Some(foreground);
    let (_, labels) = label_update(&moved).expect("the new directory is captured");
    assert_eq!(labels.get(CWD_LABEL).map(String::as_str), Some(r"C:\dev\hc-tabs"));
}

/// After a core restart, a kept terminal comes back as a parked shell in its
/// original creation directory while still carrying `herdr.agent` and `herdr.cwd`.
/// `label_update` runs before restore and must not overwrite `herdr.cwd` with the
/// parked shell's directory.
#[test]
fn a_parked_shell_does_not_overwrite_the_saved_agent_directory() {
    let mut parked = term(LIVE_PI);
    parked.status = None;
    parked.cwd = Some(r"%USERPROFILE%\.herdr\bin".to_string());
    if let Some(fg) = parked.foreground.as_mut() {
        fg.name = "pwsh.exe".to_string();
        fg.argv = vec!["pwsh.exe".to_string()];
        fg.cwd = Some(r"%USERPROFILE%\.herdr\bin".to_string());
    }
    parked
        .labels
        .insert(CWD_LABEL.to_string(), r"C:\dev\hc-tabs".to_string());
    parked
        .labels
        .insert(LAUNCHER_LABEL.to_string(), "gentle-shell".to_string());

    assert_eq!(
        label_update(&parked),
        None,
        "a parked shell must preserve the saved project directory for restore"
    );
}
