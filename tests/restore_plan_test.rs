//! The restore planner is pure: core JSON in, plan out. These fixtures mirror
//! what `terminal.list` / `events.subscribe` actually return for this machine.

use hc_tabs::protocol::types::Terminal;
use hc_tabs::restore::{dedupe_resumes, plan, RestorePlan};

fn term(json: &str) -> Terminal {
    serde_json::from_str(json).expect("valid terminal json")
}

/// A Pi pane that was killed when the core stopped: the command is gone, but the
/// labels still say which agent lived there.
const FINISHED_PI: &str = r#"{
  "address": "t32", "name": null, "title": "pi - dev", "state": "finished",
  "cwd": "C:\\dev\\work-260", "exit_code": 1, "reason": "killed", "turn": 25,
  "keep": false, "argv": ["C:\\Program Files\\PowerShell\\7\\pwsh.exe", "-NoExit"],
  "labels": {"herdr.agent": "pi", "herdr.space": "work", "herdr.tab": "issue-phys229"}
}"#;

/// An OpenCode pane pinned to one session.
const FINISHED_OPENCODE: &str = r#"{
  "address": "t30", "title": "OpenCode", "state": "finished",
  "cwd": "C:\\dev", "turn": 3, "argv": ["opencode.exe"],
  "labels": {"herdr.agent": "opencode", "herdr.session": "ses_abc123", "herdr.space": "work"}
}"#;

/// A pane whose restore command was captured earlier and stored as a label.
const FINISHED_WITH_CAPTURED_COMMAND: &str = r#"{
  "address": "t2r", "title": "agy", "state": "finished",
  "cwd": "C:\\work", "turn": 4, "argv": ["C:\\WINDOWS\\system32\\cmd.exe"],
  "labels": {
    "herdr.agent": "agy",
    "herdr.restore_cmd": "agy --conversation a0d66fd1",
    "herdr.space": "work"
  }
}"#;

/// A pane the user ended: the program exited by itself with code 0, which is
/// not a core stop and must not be resurrected on the next start.
const FINISHED_CLEAN_EXIT: &str = r#"{
  "address": "t33", "title": "pi", "state": "finished",
  "cwd": "C:\\dev\\hc-tabs", "reason": "exited", "exit_code": 0, "turn": 7,
  "argv": ["C:\\Program Files\\PowerShell\\7\\pwsh.exe"],
  "labels": {"herdr.agent": "pi", "herdr.space": "work"}
}"#;

/// A plain shell that finished: no agent, nothing to guess.
const FINISHED_SHELL: &str = r#"{
  "address": "t31", "title": "pwsh", "state": "finished",
  "cwd": "%USERPROFILE%", "turn": 0,
  "argv": ["C:\\Program Files\\PowerShell\\7\\pwsh.exe"],
  "labels": {"herdr.space": "work"}
}"#;

/// The program itself is the command, so it can be re-created verbatim.
const FINISHED_PROGRAM: &str = r#"{
  "address": "t40", "title": "agy", "state": "finished",
  "cwd": "C:\\work", "turn": 1,
  "argv": ["C:\\tools\\agy.exe", "--conversation", "abc"],
  "labels": {"herdr.space": "work"}
}"#;

/// A kept terminal the core parked as a shell after restarting.
const PARKED_SHELL: &str = r#"{
  "address": "t2q", "title": "pwsh", "state": "live", "keep": true, "turn": 0,
  "cwd": "C:\\work", "argv": ["C:\\Program Files\\PowerShell\\7\\pwsh.exe"],
  "foreground": {"pid": 1, "name": "pwsh.exe", "argv": ["pwsh.exe"], "cwd": "C:\\work"},
  "labels": {"herdr.agent": "pi", "herdr.tab": "LPOO2", "herdr.space": "work"}
}"#;

/// The core parks a kept terminal as a shell but keeps the historical turn
/// counter on disk (31, 19, 13 in the real reports), so `turn` says nothing
/// about whether anything happened in this shell yet.
const PARKED_SHELL_AFTER_REBOOT: &str = r#"{
  "address": "t2v", "title": "issue-phys229-terra", "state": "live", "keep": true, "turn": 19,
  "cwd": "C:\\dev", "argv": ["C:\\Program Files\\PowerShell\\7\\pwsh.exe"],
  "foreground": {"pid": 9, "name": "pwsh.exe", "argv": ["pwsh.exe"], "cwd": "C:\\dev"},
  "labels": {"herdr.agent": "pi", "herdr.space": "work"}
}"#;

/// The same parked shell, but the agent has no resume convention and its
/// command was never captured: there is nothing to type.
const PARKED_AGY_WITHOUT_COMMAND: &str = r#"{
  "address": "t2r", "title": "LPOO2-PRESENTACION", "state": "live", "keep": true, "turn": 31,
  "cwd": "C:\\work", "argv": ["C:\\Program Files\\PowerShell\\7\\pwsh.exe"],
  "foreground": {"pid": 8, "name": "pwsh.exe", "argv": ["pwsh.exe"], "cwd": "C:\\work"},
  "labels": {"herdr.agent": "agy", "herdr.space": "work"}
}"#;

/// A shell as the foreground process, but the agent still reports its own state:
/// the agent is alive behind a wrapper and must not be typed into.
const LIVE_AGENT_BEHIND_A_SHELL: &str = r#"{
  "address": "t35", "title": "agy", "state": "live", "keep": true, "turn": 44,
  "cwd": "C:\\work", "argv": ["pwsh.exe"],
  "foreground": {"pid": 7, "name": "pwsh.exe", "argv": ["pwsh.exe"], "cwd": "C:\\work"},
  "status": {"app": "antigravity", "state": "working"},
  "labels": {"herdr.agent": "agy", "herdr.space": "work"}
}"#;

/// A live agent that is actually running: restoration must not touch it.
const LIVE_AGENT: &str = r#"{
  "address": "t2v", "title": "pi", "state": "live", "keep": true, "turn": 19,
  "cwd": "C:\\dev", "argv": ["C:\\Program Files\\PowerShell\\7\\pwsh.exe"],
  "foreground": {"pid": 2, "name": "node.exe", "argv": ["node.exe", "gentle-shell.mjs"], "cwd": "C:\\dev"},
  "status": {"app": "pi", "state": "working"},
  "labels": {"herdr.agent": "pi", "herdr.space": "work"}
}"#;

/// A live shell with no agent ever attached.
const LIVE_PLAIN_SHELL: &str = r#"{
  "address": "t1w", "title": "pwsh", "state": "live", "turn": 0,
  "cwd": "C:\\work", "argv": ["pwsh.exe"],
  "foreground": {"pid": 3, "name": "pwsh.exe", "argv": ["pwsh.exe"], "cwd": "C:\\work"},
  "labels": {"herdr.space": "WORK-CLUSTER"}
}"#;

#[test]
fn finished_agent_is_recreated_with_the_resume_command() {
    let term = term(FINISHED_PI);
    match plan(&term).expect("a finished Pi pane can be restored") {
        RestorePlan::Recreate { line, cwd, labels, name, argv } => {
            assert_eq!(line.as_deref(), Some("pi -c"));
            assert_eq!(argv, None);
            assert_eq!(cwd.as_deref(), Some("C:\\dev\\work-260"));
            assert_eq!(name, None);
            // The tab identity has to survive the recreation.
            assert_eq!(labels.get("herdr.tab").map(String::as_str), Some("issue-phys229"));
            assert_eq!(labels.get("herdr.agent").map(String::as_str), Some("pi"));
        }
        other => panic!("expected Recreate, got {other:?}"),
    }
}

#[test]
fn opencode_restores_its_named_session() {
    let term = term(FINISHED_OPENCODE);
    match plan(&term).expect("session label makes it restorable") {
        RestorePlan::Recreate { line, .. } => {
            assert_eq!(line.as_deref(), Some("opencode -s ses_abc123"));
        }
        other => panic!("expected Recreate, got {other:?}"),
    }
}

#[test]
fn a_captured_restore_command_wins_over_conventions() {
    let term = term(FINISHED_WITH_CAPTURED_COMMAND);
    match plan(&term).expect("captured command") {
        RestorePlan::Recreate { line, .. } => {
            assert_eq!(line.as_deref(), Some("agy --conversation a0d66fd1"));
        }
        other => panic!("expected Recreate, got {other:?}"),
    }
}

#[test]
fn a_tab_the_user_ended_cleanly_is_not_restored() {
    assert_eq!(
        plan(&term(FINISHED_CLEAN_EXIT)),
        None,
        "exiting with code 0 is the user's decision, unlike the `killed` a core stop leaves"
    );
}

#[test]
fn a_finished_plain_shell_is_left_alone() {
    assert_eq!(plan(&term(FINISHED_SHELL)), None, "nothing to guess for a bare shell");
}

#[test]
fn a_finished_program_is_recreated_verbatim() {
    let term = term(FINISHED_PROGRAM);
    match plan(&term).expect("the original command is known") {
        RestorePlan::Recreate { argv, line, .. } => {
            assert_eq!(line, None);
            assert_eq!(
                argv.as_deref(),
                Some(["C:\\tools\\agy.exe", "--conversation", "abc"].map(String::from).as_slice())
            );
        }
        other => panic!("expected Recreate, got {other:?}"),
    }
}

#[test]
fn a_parked_shell_gets_the_resume_command_typed_in() {
    let term = term(PARKED_SHELL);
    assert_eq!(
        plan(&term),
        Some(RestorePlan::SendLine {
            terminal: "t2q".to_string(),
            line: "pi -c".to_string(),
            cwd: Some(r"C:\work".to_string()),
        })
    );
}

#[test]
fn a_parked_shell_with_a_preserved_turn_counter_is_still_restored() {
    let term = term(PARKED_SHELL_AFTER_REBOOT);
    assert_eq!(
        plan(&term),
        Some(RestorePlan::SendLine {
            terminal: "t2v".to_string(),
            line: "pi -c".to_string(),
            cwd: Some(r"C:\dev".to_string()),
        }),
        "the core keeps the historical turn counter when it parks a terminal"
    );
}

#[test]
fn a_parked_agy_shell_is_resumed_by_its_convention() {
    assert_eq!(
        plan(&term(PARKED_AGY_WITHOUT_COMMAND)),
        Some(RestorePlan::SendLine {
            terminal: "t2r".to_string(),
            line: "agy -c".to_string(),
            cwd: Some(r"C:\work".to_string()),
        }),
        "agy continues its most recent conversation, so nothing has to be captured"
    );
}

#[test]
fn an_agent_behind_a_shell_foreground_is_never_touched() {
    assert_eq!(
        plan(&term(LIVE_AGENT_BEHIND_A_SHELL)),
        None,
        "a reported status means the agent is alive, whatever the foreground says"
    );
}

#[test]
fn a_running_agent_is_never_touched() {
    assert_eq!(plan(&term(LIVE_AGENT)), None);
}

#[test]
fn a_live_plain_shell_is_not_a_candidate() {
    assert_eq!(plan(&term(LIVE_PLAIN_SHELL)), None);
}

#[test]
fn describe_shows_what_would_run() {
    let term = term(FINISHED_PI);
    let plan = plan(&term).unwrap();
    assert_eq!(plan.describe(), "pi -c");
}

/// A Pi tab that was opened through `gentle-shell` and carries the session the
/// agent wrote into the `herdr.session` label.
const FINISHED_PI_VIA_GENTLE_SHELL_WITH_ID: &str = r#"{
  "address": "t50", "title": "pi", "state": "finished", "reason": "killed",
  "cwd": "C:/dev/hc-tabs", "turn": 8, "keep": true,
  "argv": ["C:/Program Files/PowerShell/7/pwsh.exe"],
  "labels": {
    "herdr.agent": "pi",
    "herdr.launcher": "gentle-shell",
    "herdr.session": "01a1a55e-ba30-71db-88c9-3f288239486d",
    "herdr.space": "work"
  }
}"#;

/// The same tab before any session hook ran: the id is missing.
const FINISHED_PI_VIA_GENTLE_SHELL: &str = r#"{
  "address": "t51", "title": "pi", "state": "finished", "reason": "killed",
  "cwd": "C:/dev/hc-tabs", "turn": 2, "keep": true,
  "argv": ["C:/Program Files/PowerShell/7/pwsh.exe"],
  "labels": {
    "herdr.agent": "pi",
    "herdr.launcher": "gentle-shell",
    "herdr.space": "work"
  }
}"#;

/// A bare Pi tab whose session id was written by the hook.
const FINISHED_PI_WITH_ID: &str = r#"{
  "address": "t52", "title": "pi", "state": "finished", "reason": "killed",
  "cwd": "C:/dev", "turn": 3,
  "argv": ["C:/Program Files/PowerShell/7/pwsh.exe"],
  "labels": {
    "herdr.agent": "pi",
    "herdr.session": "01a1a820-87a3-728d-82bf-55126ec8b3b3",
    "herdr.space": "work"
  }
}"#;

/// A kept `gentle-shell` tab the core parked as a shell.
const PARKED_GENTLE_SHELL: &str = r#"{
  "address": "t53", "title": "pwsh", "state": "live", "keep": true, "turn": 12,
  "cwd": "C:/dev/hc-tabs", "argv": ["C:/Program Files/PowerShell/7/pwsh.exe"],
  "foreground": {"pid": 4, "name": "pwsh.exe", "argv": ["pwsh.exe"], "cwd": "C:/dev/hc-tabs"},
  "labels": {
    "herdr.agent": "pi",
    "herdr.launcher": "gentle-shell",
    "herdr.space": "work"
  }
}"#;

#[test]
fn a_tab_that_ran_gentle_shell_resumes_with_gentle_shell_and_its_session() {
    let plan = plan(&term(FINISHED_PI_VIA_GENTLE_SHELL_WITH_ID)).expect("restorable");
    match plan {
        RestorePlan::Recreate { line, .. } => assert_eq!(
            line.as_deref(),
            Some("gentle-shell --session 01a1a55e-ba30-71db-88c9-3f288239486d"),
            "the harness has to come back, pinned to the session the hook recorded"
        ),
        other => panic!("expected Recreate, got {other:?}"),
    }
}

#[test]
fn a_gentle_shell_tab_without_a_session_id_falls_back_to_continue() {
    let plan = plan(&term(FINISHED_PI_VIA_GENTLE_SHELL)).expect("restorable");
    match plan {
        RestorePlan::Recreate { line, .. } => {
            assert_eq!(line.as_deref(), Some("gentle-shell -c"));
        }
        other => panic!("expected Recreate, got {other:?}"),
    }
}

#[test]
fn a_recorded_session_id_is_used_verbatim_instead_of_continue() {
    let plan = plan(&term(FINISHED_PI_WITH_ID)).expect("restorable");
    match plan {
        RestorePlan::Recreate { line, .. } => assert_eq!(
            line.as_deref(),
            Some("pi --session 01a1a820-87a3-728d-82bf-55126ec8b3b3")
        ),
        other => panic!("expected Recreate, got {other:?}"),
    }
}

#[test]
fn a_parked_gentle_shell_tab_gets_the_harness_typed_back_in() {
    assert_eq!(
        plan(&term(PARKED_GENTLE_SHELL)),
        Some(RestorePlan::SendLine {
            terminal: "t53".to_string(),
            line: "gentle-shell -c".to_string(),
            cwd: Some("C:/dev/hc-tabs".to_string()),
        })
    );
}

/// The real case behind "agy opens empty": `facu-main` carried
/// `herdr.restore_cmd` with only the executable path (the core reports no
/// arguments for a program started from a shell), and obeying it resumed nothing.
#[test]
fn a_captured_command_without_arguments_uses_the_convention() {
    let mut term = term(PARKED_AGY_WITHOUT_COMMAND);
    term.labels.insert(
        "herdr.restore_cmd".to_string(),
        "%USERPROFILE%/AppData/Local/agy/bin/agy".to_string(),
    );

    assert_eq!(
        plan(&term),
        Some(RestorePlan::SendLine {
            terminal: "t2r".to_string(),
            line: "agy -c".to_string(),
            cwd: Some(r"C:\work".to_string()),
        }),
        "a bare program names the agent, it does not resume a session"
    );
}

#[test]
fn a_finished_tab_with_a_bare_program_label_resumes_by_convention() {
    let mut term = term(FINISHED_WITH_CAPTURED_COMMAND);
    term.labels.insert("herdr.restore_cmd".to_string(), "agy.exe".to_string());

    match plan(&term).expect("restorable") {
        RestorePlan::Recreate { line, .. } => assert_eq!(line.as_deref(), Some("agy -c")),
        other => panic!("expected Recreate, got {other:?}"),
    }
}

fn line_of(plan: &RestorePlan) -> Option<String> {
    match plan {
        RestorePlan::Recreate { line, .. } => line.clone(),
        RestorePlan::SendLine { line, .. } => Some(line.clone()),
    }
}

#[test]
fn two_tabs_in_the_same_folder_do_not_open_the_same_session() {
    // Both would resume "the most recent session of this directory".
    let plans = vec![
        ("t6d".to_string(), plan(&term(FINISHED_PI_VIA_GENTLE_SHELL)).unwrap()),
        ("t6f".to_string(), plan(&term(FINISHED_PI_VIA_GENTLE_SHELL)).unwrap()),
    ];

    let deduped = dedupe_resumes(plans);
    assert_eq!(line_of(&deduped[0].1).as_deref(), Some("gentle-shell -c"));
    assert_eq!(
        line_of(&deduped[1].1).as_deref(),
        Some("gentle-shell"),
        "the second tab starts a fresh agent instead of duplicating the conversation"
    );
}

#[test]
fn two_tabs_pinned_to_the_same_session_only_resume_it_once() {
    let plans = vec![
        ("t50".to_string(), plan(&term(FINISHED_PI_VIA_GENTLE_SHELL_WITH_ID)).unwrap()),
        ("t51".to_string(), plan(&term(FINISHED_PI_VIA_GENTLE_SHELL_WITH_ID)).unwrap()),
    ];

    let deduped = dedupe_resumes(plans);
    assert!(line_of(&deduped[0].1).unwrap().contains("--session 01a1a55e"));
    assert_eq!(line_of(&deduped[1].1).as_deref(), Some("gentle-shell"));
}

#[test]
fn different_sessions_are_all_restored() {
    let plans = vec![
        ("t50".to_string(), plan(&term(FINISHED_PI_VIA_GENTLE_SHELL_WITH_ID)).unwrap()),
        ("t52".to_string(), plan(&term(FINISHED_PI_WITH_ID)).unwrap()),
    ];

    let deduped = dedupe_resumes(plans);
    assert_eq!(
        line_of(&deduped[0].1).as_deref(),
        Some("gentle-shell --session 01a1a55e-ba30-71db-88c9-3f288239486d")
    );
    assert_eq!(
        line_of(&deduped[1].1).as_deref(),
        Some("pi --session 01a1a820-87a3-728d-82bf-55126ec8b3b3")
    );
}

#[test]
fn a_parked_shell_is_resumed_once_too() {
    let plans = vec![
        ("t53".to_string(), plan(&term(PARKED_GENTLE_SHELL)).unwrap()),
        ("t54".to_string(), plan(&term(PARKED_GENTLE_SHELL)).unwrap()),
    ];

    let deduped = dedupe_resumes(plans);
    assert_eq!(line_of(&deduped[0].1).as_deref(), Some("gentle-shell -c"));
    assert_eq!(line_of(&deduped[1].1).as_deref(), Some("gentle-shell"));
}

/// A kept `gentle-shell` tab the core parked in the directory the terminal was
/// created in, with the label saying where the agent actually worked.
const PARKED_IN_OTHER_DIR: &str = r#"{
  "address": "t54", "title": "pwsh", "state": "live", "keep": true, "turn": 4,
  "cwd": "%USERPROFILE%/.herdr/bin", "argv": ["C:/Program Files/PowerShell/7/pwsh.exe"],
  "foreground": {"pid": 5, "name": "pwsh.exe", "argv": ["pwsh.exe"], "cwd": "%USERPROFILE%/.herdr/bin"},
  "labels": {
    "herdr.agent": "pi",
    "herdr.launcher": "gentle-shell",
    "herdr.session": "01a1a55e-ba30-71db-88c9-3f288239486d",
    "herdr.cwd": "C:/dev/hc-tabs",
    "herdr.space": "work"
  }
}"#;

/// The same tab parked where the agent worked.
const PARKED_ALREADY_IN_TARGET: &str = r#"{
  "address": "t55", "title": "pwsh", "state": "live", "keep": true, "turn": 4,
  "cwd": "C:/dev/loom", "argv": ["pwsh.exe"],
  "foreground": {"pid": 6, "name": "pwsh.exe", "argv": ["pwsh.exe"], "cwd": "C:/dev/loom"},
  "labels": {
    "herdr.agent": "pi",
    "herdr.launcher": "gentle-shell",
    "herdr.session": "01a1a55e-ba30-71db-88c9-3f288239486d",
    "herdr.cwd": "C:/dev/loom",
    "herdr.space": "work"
  }
}"#;

/// Two `agy` tabs that resume "the most recent conversation" in different projects.
const AGY_IN_LOOM: &str = r#"{
  "address": "t70", "title": "agy", "state": "finished", "reason": "killed",
  "cwd": "C:/dev/loom", "argv": ["cmd.exe"],
  "labels": {"herdr.agent": "agy", "herdr.restore_cmd": "agy -c", "herdr.space": "work"}
}"#;

const AGY_IN_HC_TABS: &str = r#"{
  "address": "t71", "title": "agy", "state": "finished", "reason": "killed",
  "cwd": "C:/dev/hc-tabs", "argv": ["cmd.exe"],
  "labels": {"herdr.agent": "agy", "herdr.restore_cmd": "agy -c", "herdr.space": "work"}
}"#;

/// The same folder as `AGY_IN_LOOM`, written the way Windows compares it.
const AGY_IN_LOOM_UPPER: &str = r#"{
  "address": "t72", "title": "agy", "state": "finished", "reason": "killed",
  "cwd": "C:/DEV/LOOM/", "argv": ["cmd.exe"],
  "labels": {"herdr.agent": "agy", "herdr.restore_cmd": "agy -c", "herdr.space": "work"}
}"#;

/// The session of `FINISHED_PI_VIA_GENTLE_SHELL_WITH_ID`, seen from another folder.
const FINISHED_PI_SAME_SESSION_OTHER_DIR: &str = r#"{
  "address": "t73", "title": "pi", "state": "finished", "reason": "killed",
  "cwd": "C:/dev/otro", "argv": ["pwsh.exe"],
  "labels": {
    "herdr.agent": "pi",
    "herdr.launcher": "gentle-shell",
    "herdr.session": "01a1a55e-ba30-71db-88c9-3f288239486d",
    "herdr.space": "work"
  }
}"#;

#[test]
fn a_parked_shell_changes_directory_before_resuming() {
    match plan(&term(PARKED_IN_OTHER_DIR)).expect("restorable") {
        RestorePlan::SendLine { line, .. } => assert_eq!(
            line,
            "Set-Location -LiteralPath 'C:/dev/hc-tabs'; gentle-shell --session 01a1a55e-ba30-71db-88c9-3f288239486d",
            "gentle-shell refuses a session from another project unless the shell moves first"
        ),
        other => panic!("expected SendLine, got {other:?}"),
    }
}

#[test]
fn a_parked_shell_already_in_the_right_directory_is_not_moved() {
    match plan(&term(PARKED_ALREADY_IN_TARGET)).expect("restorable") {
        RestorePlan::SendLine { line, .. } => assert_eq!(
            line, "gentle-shell --session 01a1a55e-ba30-71db-88c9-3f288239486d",
            "a shell already where the agent worked gets no redundant directory change"
        ),
        other => panic!("expected SendLine, got {other:?}"),
    }
}

#[test]
fn two_relative_resumes_in_different_projects_both_continue() {
    let plans = vec![
        ("t70".to_string(), plan(&term(AGY_IN_LOOM)).unwrap()),
        ("t71".to_string(), plan(&term(AGY_IN_HC_TABS)).unwrap()),
    ];

    let deduped = dedupe_resumes(plans);
    assert_eq!(line_of(&deduped[0].1).as_deref(), Some("agy -c"));
    assert_eq!(
        line_of(&deduped[1].1).as_deref(),
        Some("agy -c"),
        "another project resumes its own most recent conversation"
    );
}

#[test]
fn the_same_resume_in_the_same_folder_still_deduplicates() {
    let plans = vec![
        ("t70".to_string(), plan(&term(AGY_IN_LOOM)).unwrap()),
        ("t72".to_string(), plan(&term(AGY_IN_LOOM_UPPER)).unwrap()),
    ];

    let deduped = dedupe_resumes(plans);
    assert_eq!(line_of(&deduped[0].1).as_deref(), Some("agy -c"));
    assert_eq!(
        line_of(&deduped[1].1).as_deref(),
        Some("agy"),
        "case and a trailing slash do not make it another project"
    );
}

#[test]
fn a_deduplicated_shell_keeps_its_directory_change() {
    let plans = vec![
        ("t54".to_string(), plan(&term(PARKED_IN_OTHER_DIR)).unwrap()),
        ("t56".to_string(), plan(&term(PARKED_IN_OTHER_DIR)).unwrap()),
    ];

    let deduped = dedupe_resumes(plans);
    match &deduped[1].1 {
        RestorePlan::SendLine { line, .. } => assert_eq!(
            line, "Set-Location -LiteralPath 'C:/dev/hc-tabs'; gentle-shell",
            "the fresh agent still starts where the first one worked"
        ),
        other => panic!("expected SendLine, got {other:?}"),
    }
}

#[test]
fn the_same_session_id_is_dropped_even_from_another_folder() {
    let plans = vec![
        ("t50".to_string(), plan(&term(FINISHED_PI_VIA_GENTLE_SHELL_WITH_ID)).unwrap()),
        ("t73".to_string(), plan(&term(FINISHED_PI_SAME_SESSION_OTHER_DIR)).unwrap()),
    ];

    let deduped = dedupe_resumes(plans);
    assert!(line_of(&deduped[0].1).unwrap().contains("--session 01a1a55e"));
    assert_eq!(line_of(&deduped[1].1).as_deref(), Some("gentle-shell"));
}
