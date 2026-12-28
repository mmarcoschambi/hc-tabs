//! Capturing a resume command while the agent is still running.
//!
//! A terminal started as a shell and then used to launch an agent reports its
//! original `argv` as that shell. Once it finishes, the core reports no
//! foreground process either, so the agent's command is only recoverable if it
//! was stored while the agent was alive.

use std::collections::HashSet;

use hc_tabs::protocol::types::{Status, Terminal};
use hc_tabs::restore::{
    capture_line, label_update, on_status, plan, sessions_claimed_by_others, RestorePlan,
    AGENT_LABEL, CWD_LABEL, LAUNCHER_LABEL, RESTORE_LABEL, SESSION_LABEL,
};

fn term(json: &str) -> Terminal {
    serde_json::from_str(json).expect("valid terminal json")
}

/// A capture for a terminal whose siblings claim nothing.
fn capture(term: &Terminal) -> Option<(String, std::collections::HashMap<String, String>)> {
    label_update(term, &HashSet::new())
}

fn status_capture(
    term: &mut Terminal,
    status: Status,
) -> Option<(String, std::collections::HashMap<String, String>)> {
    on_status(term, status, &HashSet::new())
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
    let (address, labels) = capture(&term).expect("first capture");
    assert_eq!(address, "t70");
    let line = labels[RESTORE_LABEL].clone();

    term.labels.insert(RESTORE_LABEL.to_string(), line);
    let cwd = labels[CWD_LABEL].clone();
    term.labels.insert(CWD_LABEL.to_string(), cwd);
    assert_eq!(capture(&term), None, "an unchanged command must not be rewritten");
}
#[test]
fn a_conventional_agent_is_persisted_in_labels() {
    let (address, labels) = capture(&term(LIVE_PI_WITHOUT_AGENT_LABEL)).expect("first capture");
    assert_eq!(address, "t34");
    assert_eq!(labels.get(AGENT_LABEL).map(String::as_str), Some("pi"));
    assert!(!labels.contains_key(RESTORE_LABEL), "pi resumes by convention, nothing to capture");
}

#[test]
fn an_agent_seen_only_as_the_foreground_program_is_persisted() {
    let (address, labels) = capture(&term(LIVE_OPENCODE_WITHOUT_LABELS)).expect("first capture");
    assert_eq!(address, "t36");
    assert_eq!(labels.get(AGENT_LABEL).map(String::as_str), Some("opencode"));
}

#[test]
fn a_persisted_agent_label_is_not_rewritten() {
    let mut term = term(LIVE_PI_WITHOUT_AGENT_LABEL);
    term.labels.insert(AGENT_LABEL.to_string(), "pi".to_string());
    term.labels.insert(CWD_LABEL.to_string(), r"C:\dev\hc-tabs".to_string());
    assert_eq!(capture(&term), None, "the label is already right");
}

/// A command captured for a previous agent would win over the convention of the
/// agent that runs now, so it has to be removed.
#[test]
fn a_stale_captured_command_is_cleared_when_a_conventional_agent_runs() {
    let mut term = term(LIVE_PI);
    term.labels
        .insert(RESTORE_LABEL.to_string(), "agy --conversation a0d66fd1".to_string());

    let (_, labels) = capture(&term).expect("the stale command must go");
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
    let (_, labels) = capture(&term).expect("captured while alive");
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
    let (address, labels) = capture(&term(LIVE_PI)).expect("first capture");
    assert_eq!(address, "t2v");
    assert_eq!(labels.get(LAUNCHER_LABEL).map(String::as_str), Some("gentle-shell"));

    let mut term = term(LIVE_PI);
    term.labels.insert(LAUNCHER_LABEL.to_string(), "gentle-shell".to_string());
    term.labels.insert(CWD_LABEL.to_string(), r"C:\dev".to_string());
    assert_eq!(capture(&term), None, "the launcher label is already right");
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
    let (_, labels) = capture(&bare_pi).expect("first capture");
    assert_eq!(labels.get(LAUNCHER_LABEL).map(String::as_str), Some("pi"));

    // `node.exe` on its own says nothing about how Pi was started.
    let (_, labels) = capture(&term(LIVE_PI_WITHOUT_AGENT_LABEL)).expect("first capture");
    assert!(
        !labels.contains_key(LAUNCHER_LABEL),
        "an unrecognized node process keeps the default launcher"
    );
}

/// The core parks a kept terminal in the directory it was *created* in, so where
/// the agent worked has to be captured while it runs.
#[test]
fn the_directory_the_agent_works_in_is_stored_in_labels() {
    let (address, labels) = capture(&term(LIVE_PI)).expect("first capture");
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
    let (_, labels) = capture(&moved).expect("the new directory is captured");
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
        capture(&parked),
        None,
        "a parked shell must preserve the saved project directory for restore"
    );
}

/// Pi / `gentle-shell` runs under `node.exe`, so matching the foreground
/// process name against the agent names finds nothing: without a status
/// announcement and without labels, the agent is only visible in the argv.
#[test]
fn pi_under_node_without_status_is_detected_through_its_argv() {
    // gentle-shell launcher.
    let mut via_harness = term(LIVE_PI_WITHOUT_AGENT_LABEL);
    via_harness.status = None;
    if let Some(fg) = via_harness.foreground.as_mut() {
        fg.argv = vec![
            "node.exe".to_string(),
            "C:/tools/gentle-shell/gentle-shell.mjs".to_string(),
        ];
    }
    let (_, labels) = capture(&via_harness).expect("pi under node is captured");
    assert_eq!(labels.get(AGENT_LABEL).map(String::as_str), Some("pi"));
    assert_eq!(
        labels.get(LAUNCHER_LABEL).map(String::as_str),
        Some("gentle-shell")
    );

    // Bare pi-coding-agent launcher.
    let mut bare = term(LIVE_PI_WITHOUT_AGENT_LABEL);
    bare.status = None;
    if let Some(fg) = bare.foreground.as_mut() {
        fg.argv = vec![
            "node.exe".to_string(),
            "C:/nvm/node_modules/@earendil-works/pi-coding-agent/dist/cli.js".to_string(),
        ];
    }
    let (_, labels) = capture(&bare).expect("pi under node is captured");
    assert_eq!(labels.get(AGENT_LABEL).map(String::as_str), Some("pi"));
    assert_eq!(labels.get(LAUNCHER_LABEL).map(String::as_str), Some("pi"));
}

/// Invariant: a stale Pi title on a parked shell must never make
/// `running_agent` report Pi, or `label_update` would overwrite the saved
/// agent directory with the parked shell's creation directory.
#[test]
fn a_pi_title_on_a_parked_shell_does_not_overwrite_the_saved_directory() {
    let mut parked = term(PARKED_SHELL);
    parked.title = "π - work".to_string();
    parked
        .labels
        .insert(CWD_LABEL.to_string(), "C:/dev/project".to_string());
    if let Some(fg) = parked.foreground.as_mut() {
        fg.cwd = Some("C:/creation-dir".to_string());
    }

    assert_eq!(
        capture(&parked),
        None,
        "the title alone must not turn a parked shell into a running agent"
    );
    assert_eq!(
        parked.labels.get(CWD_LABEL).map(String::as_str),
        Some("C:/dev/project")
    );
}

/// A `status` event is what announces an agent started in a tab that was
/// never switched away from and back to: capturing on that event stores the
/// labels before a reboot, and applying them locally keeps the capture
/// idempotent instead of spamming `terminal.label` on every event.
#[test]
fn a_status_event_captures_labels_once_and_applies_them_locally() {
    let mut live = term(LIVE_PI_WITHOUT_AGENT_LABEL);
    live.status = None;
    if let Some(fg) = live.foreground.as_mut() {
        fg.argv = vec![
            "node.exe".to_string(),
            "C:/tools/gentle-shell/gentle-shell.mjs".to_string(),
        ];
    }
    let status: Status =
        serde_json::from_value(serde_json::json!({ "app": "pi", "state": "working" }))
            .expect("valid status");

    let (address, labels) = status_capture(&mut live, status.clone()).expect("first status captures");
    assert_eq!(address, "t34");
    assert_eq!(labels.get(AGENT_LABEL).map(String::as_str), Some("pi"));
    assert_eq!(
        labels.get(LAUNCHER_LABEL).map(String::as_str),
        Some("gentle-shell")
    );
    assert!(live.status.is_some(), "the reported status is stored");
    assert_eq!(
        live.labels.get(AGENT_LABEL).map(String::as_str),
        Some("pi"),
        "the capture is applied locally so the labels echo does not retrigger it"
    );

    assert_eq!(
        status_capture(&mut live, status),
        None,
        "a repeated status event must not rewrite the same labels"
    );
}

/// An OpenCode pane: the herdr integration reports the root `ses_*` id to the
/// core, which exposes it as a `records` entry keyed by that id.
const LIVE_OPENCODE_WITH_RECORDS: &str = r#"{
  "address": "t9k", "title": "OC | Sesiones cruzadas", "state": "live", "keep": true, "turn": 5,
  "cwd": "C:\\work", "argv": ["pwsh.exe"],
  "foreground": {"pid": 9984, "name": "opencode.exe",
                 "argv": ["opencode.exe", "-c"], "cwd": "C:\\work"},
  "status": {"app": "opencode", "state": "idle", "title": "Sesiones cruzadas"},
  "records": {"ses_da005912cffeD3oMH1pdYdleOw": {"app": "opencode", "state": "working", "title": "Sesiones cruzadas"}},
  "labels": {"herdr.agent": "opencode", "herdr.space": "demo"}
}"#;

#[test]
fn opencode_session_reported_in_records_is_pinned() {
    let (_, labels) = capture(&term(LIVE_OPENCODE_WITH_RECORDS))
        .expect("the core-reported session id is a capture");
    assert_eq!(
        labels.get("herdr.session").map(String::as_str),
        Some("ses_da005912cffeD3oMH1pdYdleOw")
    );
}

/// A record left by another agent in the same tab must never be pinned onto
/// the agent running now: its id means nothing to that agent's resume flags.
#[test]
fn a_record_reported_by_another_agent_is_not_pinned() {
    let foreign = LIVE_OPENCODE_WITH_RECORDS.replace(
        "\"app\": \"opencode\", \"state\": \"working\"",
        "\"app\": \"antigravity\", \"state\": \"working\"",
    );
    let pinned = capture(&term(&foreign))
        .and_then(|(_, labels)| labels.get("herdr.session").cloned());
    assert_eq!(pinned, None);
}

/// An agent launched already pinned (`agy --conversation <id>`) reports the
/// id in its own argv, which is enough to pin it without any hook.
#[test]
fn a_conversation_id_in_the_running_argv_is_pinned() {
    let (_, labels) =
        capture(&term(LIVE_AGY)).expect("the argv conversation id is a capture");
    assert_eq!(
        labels.get("herdr.session").map(String::as_str),
        Some("a0d66fd1")
    );
}

/// A live Junie pane. Junie keeps one registry file per process in
/// `~/.junie/processes/`, named `<pid>-<sessionId>-<hash>.json`.
const LIVE_JUNIE: &str = r#"{
  "address": "t71", "title": "junie", "state": "live", "keep": true, "turn": 4,
  "cwd": "C:\\work", "argv": ["pwsh.exe"],
  "foreground": {"pid": 4242, "name": "junie.exe",
                 "argv": ["junie.exe"], "cwd": "C:\\work"},
  "status": {"app": "junie", "state": "idle"},
  "labels": {"herdr.space": "work"}
}"#;

#[test]
fn junie_session_is_pinned_from_its_process_registry() {
    let dir = std::env::temp_dir().join(format!("hc-junie-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp registry dir");
    std::fs::write(
        dir.join("4242-session-261207-211942-1wff-3fc3795cdd7f.json"),
        r#"{"pid":4242,"sessionId":"session-261207-211942-1wff","projectPath":"C:\\work","startedAt":1790000000000,"version":"4231.3"}"#,
    )
    .expect("registry entry");

    std::env::set_var("HC_JUNIE_PROCESSES_DIR", &dir);
    let captured = capture(&term(LIVE_JUNIE));
    std::env::remove_var("HC_JUNIE_PROCESSES_DIR");
    let _ = std::fs::remove_dir_all(&dir);

    let (_, labels) = captured.expect("the registry session id is a capture");
    assert_eq!(labels.get(AGENT_LABEL).map(String::as_str), Some("junie"));
    assert_eq!(
        labels.get("herdr.session").map(String::as_str),
        Some("session-261207-211942-1wff")
    );
}

/// A folder several tabs share: the `-c` sibling reports the session it landed
/// on, which is the one the pinned tab is running. Writing it down would turn a
/// one-boot collision into a permanent one, so the claim stays with its tab.
#[test]
fn a_session_another_tab_already_claims_is_not_pinned() {
    let claimed: HashSet<String> = ["ses_da005912cffeD3oMH1pdYdleOw".to_string()]
        .into_iter()
        .collect();
    let pinned = label_update(&term(LIVE_OPENCODE_WITH_RECORDS), &claimed)
        .and_then(|(_, labels)| labels.get(SESSION_LABEL).cloned());
    assert_eq!(pinned, None, "another tab's session is not this tab's identity");
}

/// The other side of the same rule: an id the launch itself asked for is an
/// identity, not an observation, and wins over the record the agent reports.
/// This guards the order of the two sources as much as the filter itself.
#[test]
fn a_session_in_the_running_argv_is_pinned_even_when_a_sibling_reports_it() {
    let claimed: HashSet<String> = ["a0d66fd1".to_string()].into_iter().collect();
    let (_, labels) = label_update(&term(LIVE_AGY), &claimed)
        .expect("the argv conversation id is a capture");
    assert_eq!(
        labels.get(SESSION_LABEL).map(String::as_str),
        Some("a0d66fd1")
    );
}

/// The claim set comes from the labels of the other tabs of the space: a tab's
/// own pin is never a claim against itself.
#[test]
fn the_claims_are_the_sessions_the_other_tabs_hold() {
    let mut mine = term(LIVE_OPENCODE_WITH_RECORDS);
    mine.labels
        .insert(SESSION_LABEL.to_string(), "ses_mine".to_string());
    let mut sibling: Terminal = term(LIVE_OPENCODE_WITH_RECORDS);
    sibling.address = "t9j".to_string();
    sibling
        .labels
        .insert(SESSION_LABEL.to_string(), "ses_pinned".to_string());
    let mut empty: Terminal = term(LIVE_PI);
    empty.address = "t8m".to_string();

    let claims = sessions_claimed_by_others(&[mine.clone(), sibling, empty], &mine.address);
    assert_eq!(
        claims,
        ["ses_pinned".to_string()].into_iter().collect::<HashSet<_>>(),
        "only the other tabs' sessions, and only the ones that have one"
    );
}

/// The real `t8m` on this machine: the restore re-created the tab and ran
/// `pi -c` inside it, so the parked shell is still what the core reports as the
/// foreground while `gentle-shell` runs. Nothing but the status names the
/// launcher, and without it the next restore starts a bare `pi`.
const LIVE_GENTLE_SHELL_AFTER_RESTORE: &str = r#"{
  "address": "t8m", "title": "π - demo-260", "state": "live", "keep": true, "turn": 46,
  "cwd": "C:\\dev\\demo-260-integration-20261104",
  "argv": ["C:\\Program Files\\PowerShell\\7\\pwsh.exe", "-NoExit"],
  "foreground": {"pid": 9564, "name": "pwsh.exe", "argv": ["pwsh.exe"],
                 "cwd": "C:\\dev\\demo-260-integration-20261104"},
  "status": {"app": "gentle-shell", "state": "idle"},
  "labels": {
    "herdr.cwd": "C:\\dev\\demo-260-integration-20261104",
    "herdr.space": "demo"
  }
}"#;

/// A tab restored as `gentle-shell` keeps reporting the parked shell as its
/// foreground, so the launcher can only be read from what the agent announces.
#[test]
fn the_launcher_is_recovered_from_the_status_when_the_foreground_cannot_name_it() {
    let (_, labels) = capture(&term(LIVE_GENTLE_SHELL_AFTER_RESTORE)).expect("first capture");
    assert_eq!(
        labels.get(LAUNCHER_LABEL).map(String::as_str),
        Some("gentle-shell"),
        "a bare pi is not what the harness started"
    );
    assert_eq!(
        labels.get(AGENT_LABEL).map(String::as_str),
        Some("pi"),
        "gentle-shell is how Pi is started, not another agent"
    );
}
