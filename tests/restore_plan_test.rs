//! The restore planner is pure: core JSON in, plan out. These fixtures mirror
//! what `terminal.list` / `events.subscribe` actually return for this machine.

use hc_tabs::protocol::types::Terminal;
use hc_tabs::restore::{dedupe_resumes, plan, plan_with, ResumeDefaults, RestorePlan};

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

/// A kept terminal the core parked as a shell, but right after the restart it
/// still reports no foreground at all: the shell has not been detected yet.
/// Seen on a cold boot: `hc-tabs` subscribed before the core reported `pwsh.exe`
/// and the `foreground` event arrived just after the one-shot restore.
const PARKED_WITH_NO_FOREGROUND_YET: &str = r#"{
  "address": "t128", "title": "Administrador: C:\\WINDOWS\\system32\\cmd.exe", "state": "live",
  "keep": true, "turn": 15, "cwd": "C:\\dev\\demo-260-integration-20261104",
  "argv": ["C:\\Program Files\\PowerShell\\7\\pwsh.exe"],
  "labels": {
    "herdr.agent": "agy",
    "herdr.cwd": "C:\\dev\\demo-260-integration-20261104",
    "herdr.session": "b9e5bf92-9a00-4289-89e3-61ac65d185ae",
    "herdr.space": "demo"
  }
}"#;

/// A live shell with no agent ever attached, also before its foreground is
/// reported: there is no label to tell which agent lived there, so nothing is
/// typed into it.
const LIVE_UNKNOWN_PROGRAM: &str = r#"{
  "address": "t1w", "title": "pwsh", "state": "live", "keep": true, "turn": 0,
  "cwd": "C:\\work", "argv": ["pwsh.exe"],
  "labels": {"herdr.space": "WORK-CLUSTER"}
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
fn a_parked_shell_whose_foreground_is_not_reported_yet_is_still_resumed() {
    assert_eq!(
        plan(&term(PARKED_WITH_NO_FOREGROUND_YET)),
        Some(RestorePlan::SendLine {
            terminal: "t128".to_string(),
            line: "agy --conversation b9e5bf92-9a00-4289-89e3-61ac65d185ae".to_string(),
            cwd: Some(r"C:\dev\demo-260-integration-20261104".to_string()),
        }),
        "a kept terminal with no foreground and no status yet is a parked shell, not an empty agent"
    );
}

#[test]
fn a_live_terminal_with_no_foreground_and_no_agent_label_is_not_touched() {
    assert_eq!(
        plan(&term(LIVE_UNKNOWN_PROGRAM)),
        None,
        "without a foreground or an agent label there is nothing to resume"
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

/// The real case behind "agy opens empty": `proj-main` carried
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
  "cwd": "C:/dev/demo", "argv": ["pwsh.exe"],
  "foreground": {"pid": 6, "name": "pwsh.exe", "argv": ["pwsh.exe"], "cwd": "C:/dev/demo"},
  "labels": {
    "herdr.agent": "pi",
    "herdr.launcher": "gentle-shell",
    "herdr.session": "01a1a55e-ba30-71db-88c9-3f288239486d",
    "herdr.cwd": "C:/dev/demo",
    "herdr.space": "work"
  }
}"#;

/// Two `agy` tabs that resume "the most recent conversation" in different projects.
const AGY_IN_DEMO: &str = r#"{
  "address": "t70", "title": "agy", "state": "finished", "reason": "killed",
  "cwd": "C:/dev/demo", "argv": ["cmd.exe"],
  "labels": {"herdr.agent": "agy", "herdr.restore_cmd": "agy -c", "herdr.space": "work"}
}"#;

const AGY_IN_HC_TABS: &str = r#"{
  "address": "t71", "title": "agy", "state": "finished", "reason": "killed",
  "cwd": "C:/dev/hc-tabs", "argv": ["cmd.exe"],
  "labels": {"herdr.agent": "agy", "herdr.restore_cmd": "agy -c", "herdr.space": "work"}
}"#;

/// The same folder as `AGY_IN_DEMO`, written the way Windows compares it.
const AGY_IN_DEMO_UPPER: &str = r#"{
  "address": "t72", "title": "agy", "state": "finished", "reason": "killed",
  "cwd": "C:/DEV/DEMO/", "argv": ["cmd.exe"],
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
        ("t70".to_string(), plan(&term(AGY_IN_DEMO)).unwrap()),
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
        ("t70".to_string(), plan(&term(AGY_IN_DEMO)).unwrap()),
        ("t72".to_string(), plan(&term(AGY_IN_DEMO_UPPER)).unwrap()),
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

/// A Pi tab the core finished on a restart (`keep: false` tabs die this way)
/// comes back once its labels were captured while it ran.
#[test]
fn a_finished_pi_tab_stopped_by_restart_is_recreated_from_its_labels() {
    let mut stopped = term(FINISHED_PI_VIA_GENTLE_SHELL);
    stopped.reason = Some("stopped_by_restart".to_string());
    stopped.keep = false;

    match plan(&stopped).expect("a stopped_by_restart Pi tab is restorable") {
        RestorePlan::Recreate { line, .. } => {
            assert_eq!(line.as_deref(), Some("gentle-shell -c"));
        }
        other => panic!("expected Recreate, got {other:?}"),
    }
}

/// Already-broken tabs never got `herdr.agent` saved. Their Pi title is the
/// only trace left, and it may only be read on a tab the core finished on a
/// restart: on a live parked shell the same title must not resurrect Pi.
#[test]
fn a_finished_pi_title_recovers_a_stopped_by_restart_tab_without_labels() {
    let mut stopped = term(FINISHED_SHELL);
    stopped.title = "π - work".to_string();
    stopped.reason = Some("stopped_by_restart".to_string());
    stopped.keep = false;

    match plan(&stopped).expect("the Pi title names the agent that lived there") {
        RestorePlan::Recreate { line, .. } => {
            assert_eq!(line.as_deref(), Some("pi -c"));
        }
        other => panic!("expected Recreate, got {other:?}"),
    }

    // The same title on a live parked shell is not a running agent: with no
    // agent label there is nothing to type into that shell.
    let mut parked = term(PARKED_SHELL);
    parked.title = "π - work".to_string();
    parked.labels.remove("herdr.agent");
    assert_eq!(
        plan(&parked),
        None,
        "a title alone never acts on a live shell (see label_update cwd invariant)"
    );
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

/// A Junie pane pinned by the session id captured from its process registry.
const FINISHED_JUNIE_WITH_ID: &str = r#"{
  "address": "t72", "title": "junie", "state": "finished",
  "cwd": "C:\\work", "turn": 4, "argv": ["junie.exe"],
  "labels": {"herdr.agent": "junie", "herdr.session": "session-261207-211942-1wff", "herdr.space": "work"}
}"#;

/// The same Junie pane without a captured id: `--resume` continues the most
/// recent session of the directory, like `-c` does for the other agents.
const FINISHED_JUNIE_WITHOUT_ID: &str = r#"{
  "address": "t73", "title": "junie", "state": "finished",
  "cwd": "C:\\work", "turn": 4, "argv": ["junie.exe"],
  "labels": {"herdr.agent": "junie", "herdr.space": "work"}
}"#;

#[test]
fn a_finished_junie_tab_resumes_its_pinned_session() {
    match plan(&term(FINISHED_JUNIE_WITH_ID)).expect("junie knows how to continue") {
        RestorePlan::Recreate { line, .. } => {
            assert_eq!(
                line.as_deref(),
                Some("junie --resume --session-id session-261207-211942-1wff")
            );
        }
        other => panic!("expected Recreate, got {other:?}"),
    }
}

#[test]
fn a_finished_junie_tab_without_an_id_resumes_the_latest_session() {
    match plan(&term(FINISHED_JUNIE_WITHOUT_ID)).expect("junie knows how to continue") {
        RestorePlan::Recreate { line, .. } => {
            assert_eq!(line.as_deref(), Some("junie --resume"));
        }
        other => panic!("expected Recreate, got {other:?}"),
    }
}

/// Two OpenCode tabs in one folder: one pinned to its conversation, one that
/// would resume "the most recent session here". That `-c` is the pinned tab's
/// session by construction, so it is the one that gives way.
const FINISHED_OPENCODE_CONTINUE: &str = r#"{
  "address": "t9s", "title": "OC | Google TV", "state": "finished",
  "cwd": "C:\\dev", "turn": 2, "argv": ["opencode.exe"],
  "labels": {"herdr.agent": "opencode", "herdr.launcher": "opencode", "herdr.space": "work"}
}"#;

fn opencode_pair(reversed: bool) -> Vec<(String, RestorePlan)> {
    let pinned = ("t9j".to_string(), plan(&term(FINISHED_OPENCODE)).expect("pinned"));
    let unpinned = (
        "t9s".to_string(),
        plan(&term(FINISHED_OPENCODE_CONTINUE)).expect("continue"),
    );
    if reversed {
        vec![unpinned, pinned]
    } else {
        vec![pinned, unpinned]
    }
}

#[test]
fn a_continue_tab_gives_way_to_the_pinned_tab_of_its_folder() {
    let deduped = dedupe_resumes(opencode_pair(false));
    assert_eq!(
        line_of(&deduped[0].1).as_deref(),
        Some("opencode -s ses_abc123"),
        "the tab that names its session is the one that resumes"
    );
    assert_eq!(
        line_of(&deduped[1].1).as_deref(),
        Some("opencode"),
        "the `-c` sibling would land on that same session, so it opens fresh"
    );
}

#[test]
fn the_tab_order_does_not_decide_which_resume_survives() {
    let deduped = dedupe_resumes(opencode_pair(true));
    assert_eq!(
        line_of(&deduped[1].1).as_deref(),
        Some("opencode -s ses_abc123"),
        "a pinned plan always survives, whatever position the tab has"
    );
    assert_eq!(line_of(&deduped[0].1).as_deref(), Some("opencode"));
}

/// Two pinned tabs of the same folder are two conversations, and the directory
/// they share must not cost either one its resume.
#[test]
fn two_pinned_tabs_of_one_folder_keep_their_own_sessions() {
    let second = FINISHED_OPENCODE.replace("ses_abc123", "ses_def456");
    let plans = vec![
        ("t9j".to_string(), plan(&term(FINISHED_OPENCODE)).expect("pinned")),
        ("t9k".to_string(), plan(&term(&second)).expect("pinned")),
    ];

    let deduped = dedupe_resumes(plans);
    assert_eq!(line_of(&deduped[0].1).as_deref(), Some("opencode -s ses_abc123"));
    assert_eq!(line_of(&deduped[1].1).as_deref(), Some("opencode -s ses_def456"));
}

/// A `-c` tab in a folder no pinned tab owns keeps resuming as before: the fix
/// narrows the collision, it does not remove the fallback.
#[test]
fn a_continue_tab_in_an_unclaimed_folder_still_continues() {
    let plans = vec![(
        "t9s".to_string(),
        plan(&term(FINISHED_OPENCODE_CONTINUE)).expect("continue"),
    )];

    let deduped = dedupe_resumes(plans);
    assert_eq!(line_of(&deduped[0].1).as_deref(), Some("opencode -c"));
}

/// Each agent keeps its own session store, so a pinned `pi` session of a folder
/// says nothing about an `opencode -c` there: both must be restored.
#[test]
fn a_continue_tab_of_another_agent_keeps_its_own_session() {
    let plans = vec![
        ("t52".to_string(), plan(&term(FINISHED_PI_WITH_ID)).expect("pinned")),
        (
            "t9s".to_string(),
            plan(&term(FINISHED_OPENCODE_CONTINUE)).expect("continue"),
        ),
    ];

    let deduped = dedupe_resumes(plans);
    assert_eq!(
        line_of(&deduped[0].1).as_deref(),
        Some("pi --session 01a1a820-87a3-728d-82bf-55126ec8b3b3")
    );
    assert_eq!(
        line_of(&deduped[1].1).as_deref(),
        Some("opencode -c"),
        "another agent's pinned conversation is not reachable from this one"
    );
}

/// One conversation is one conversation, whichever launcher reaches it.
#[test]
fn the_same_session_under_another_launcher_is_resumed_once() {
    let via_harness = FINISHED_PI_WITH_ID.replace(
        "\"herdr.session\": \"01a1a820-87a3-728d-82bf-55126ec8b3b3\"",
        "\"herdr.session\": \"01a1a820-87a3-728d-82bf-55126ec8b3b3\",\n    \"herdr.launcher\": \"gentle-shell\"",
    );
    let plans = vec![
        ("t52".to_string(), plan(&term(FINISHED_PI_WITH_ID)).expect("bare pi")),
        ("t58".to_string(), plan(&term(&via_harness)).expect("harness")),
    ];

    let deduped = dedupe_resumes(plans);
    assert_eq!(
        line_of(&deduped[0].1).as_deref(),
        Some("pi --session 01a1a820-87a3-728d-82bf-55126ec8b3b3")
    );
    assert_eq!(
        line_of(&deduped[1].1).as_deref(),
        Some("gentle-shell"),
        "the same id under another launcher is still the same conversation"
    );
}

/// Same agent, same folder: an `opencode` command captured with its own arguments
/// is still not the directory guess, so a pinned `opencode` sibling must leave it
/// alone. Dropping it here would strip `--model sonnet` off the command.
const FINISHED_CAPTURED_OPENCODE: &str = r#"{
  "address": "t9q", "title": "opencode", "state": "finished", "reason": "killed",
  "cwd": "C:\\dev", "turn": 1, "argv": ["pwsh.exe"],
  "labels": {
    "herdr.agent": "opencode",
    "herdr.restore_cmd": "opencode --model sonnet",
    "herdr.space": "work"
  }
}"#;

#[test]
fn a_captured_command_of_the_same_agent_keeps_its_arguments() {
    let plans = vec![
        ("t9j".to_string(), plan(&term(FINISHED_OPENCODE)).expect("pinned")),
        (
            "t9q".to_string(),
            plan(&term(FINISHED_CAPTURED_OPENCODE)).expect("captured"),
        ),
    ];

    let deduped = dedupe_resumes(plans);
    assert_eq!(line_of(&deduped[0].1).as_deref(), Some("opencode -s ses_abc123"));
    assert_eq!(
        line_of(&deduped[1].1).as_deref(),
        Some("opencode --model sonnet"),
        "a command that names its own flags is not the folder's most recent session"
    );
}

/// `-s`, `-c` and `-r` are not session flags everywhere: `codex -s
/// workspace-write` is a sandbox mode and `codex -c model=o3` a config override.
/// A program hc-tabs does not resume by convention is restored verbatim from its
/// captured command, in any folder, however many siblings pin theirs.
const FINISHED_CAPTURED_CODEX: &str = r#"{
  "address": "t70", "title": "codex", "state": "finished", "reason": "killed",
  "cwd": "C:/dev", "turn": 1, "argv": ["pwsh.exe"],
  "labels": {
    "herdr.agent": "codex",
    "herdr.restore_cmd": "codex -s workspace-write",
    "herdr.space": "work"
  }
}"#;

const FINISHED_CAPTURED_CODEX_ELSEWHERE: &str = r#"{
  "address": "t71", "title": "codex", "state": "finished", "reason": "killed",
  "cwd": "C:/dev/hc-tabs", "turn": 1, "argv": ["pwsh.exe"],
  "labels": {
    "herdr.agent": "codex",
    "herdr.restore_cmd": "codex -m gpt-5 -s workspace-write",
    "herdr.space": "work"
  }
}"#;

#[test]
fn a_captured_command_of_a_program_without_a_resume_convention_keeps_its_flags() {
    let plans = vec![
        (
            "t70".to_string(),
            plan(&term(FINISHED_CAPTURED_CODEX)).expect("captured"),
        ),
        (
            "t71".to_string(),
            plan(&term(FINISHED_CAPTURED_CODEX_ELSEWHERE)).expect("captured"),
        ),
    ];

    let deduped = dedupe_resumes(plans);
    assert_eq!(
        line_of(&deduped[0].1).as_deref(),
        Some("codex -s workspace-write"),
        "a sandbox mode is not a session id"
    );
    assert_eq!(
        line_of(&deduped[1].1).as_deref(),
        Some("codex -m gpt-5 -s workspace-write"),
        "two checkouts with the same sandbox flag are two commands"
    );
}

/// Pi and the harness it runs read one session store, so `pi -c` and
/// `gentle-shell -c` in one folder are the same resume.
#[test]
fn the_same_agent_continuing_under_two_launchers_collapses() {
    let plans = vec![
        (
            "t51".to_string(),
            plan(&term(FINISHED_PI_VIA_GENTLE_SHELL)).expect("harness"),
        ),
        ("t52".to_string(), plan(&term(FINISHED_PI_WITHOUT_SESSION)).expect("bare")),
    ];

    let deduped = dedupe_resumes(plans);
    assert_eq!(line_of(&deduped[0].1).as_deref(), Some("gentle-shell -c"));
    assert_eq!(
        line_of(&deduped[1].1).as_deref(),
        Some("pi"),
        "the same store, the same folder, the same conversation"
    );
}

/// A bare `pi` tab in the same folder as the harness: both would continue the
/// one store.
const FINISHED_PI_WITHOUT_SESSION: &str = r#"{
  "address": "t52", "title": "pi", "state": "finished", "reason": "killed",
  "cwd": "C:/dev/hc-tabs", "turn": 2,
  "argv": ["C:/Program Files/PowerShell/7/pwsh.exe"],
  "labels": {"herdr.agent": "pi", "herdr.space": "work"}
}"#;

/// codex's `-c` is a config override, not "continue": this is the shape that
/// depends on the program gate, because `-c` *is* a continue flag for the agents
/// hc-tabs resumes by convention. Read as one, the command would be stripped to
/// a bare `codex` by the pinned Pi tab of the same folder.
const FINISHED_CAPTURED_CODEX_CONFIG: &str = r#"{
  "address": "t72", "title": "codex", "state": "finished", "reason": "killed",
  "cwd": "C:/dev", "turn": 1, "argv": ["pwsh.exe"],
  "labels": {
    "herdr.agent": "codex",
    "herdr.restore_cmd": "codex -c model=o3",
    "herdr.space": "work"
  }
}"#;

#[test]
fn another_programs_continue_flag_is_not_a_continue() {
    let plans = vec![
        (
            "t72".to_string(),
            plan(&term(FINISHED_CAPTURED_CODEX_CONFIG)).expect("captured"),
        ),
        ("t52".to_string(), plan(&term(FINISHED_PI_WITH_ID)).expect("pinned")),
    ];

    let deduped = dedupe_resumes(plans);
    assert_eq!(
        line_of(&deduped[0].1).as_deref(),
        Some("codex -c model=o3"),
        "a config override is not a directory lookup"
    );
    assert_eq!(
        line_of(&deduped[1].1).as_deref(),
        Some("pi --session 01a1a820-87a3-728d-82bf-55126ec8b3b3")
    );
}

/// A tab that ran `gentle-shell` but never recorded it: the label is missing,
/// the program that ran is gone, and only the configured default can name the
/// harness. This is `t9d` on 2026-12-11.
const FINISHED_PI_WITHOUT_LAUNCHER: &str = r#"{
  "address": "t9d", "title": "pi", "state": "finished", "reason": "killed",
  "cwd": "C:/dev/demo-260-integration-20261104", "turn": 10,
  "argv": ["C:/Program Files/PowerShell/7/pwsh.exe", "-NoExit"],
  "labels": {"herdr.agent": "pi", "herdr.space": "momentum-v3"}
}"#;

/// A tab that really ran a bare `pi`: the label says so.
const FINISHED_PI_LABELLED_AS_BARE: &str = r#"{
  "address": "t51", "title": "pi", "state": "finished", "reason": "killed",
  "cwd": "C:/dev/hc-tabs", "turn": 2,
  "argv": ["C:/Program Files/PowerShell/7/pwsh.exe", "-NoExit"],
  "labels": {"herdr.agent": "pi", "herdr.launcher": "pi", "herdr.space": "work"}
}"#;

fn harness_default() -> ResumeDefaults {
    ResumeDefaults {
        pi_launcher: Some("gentle-shell".to_string()),
    }
}

#[test]
fn the_configured_launcher_resumes_a_pi_tab_that_cannot_name_one() {
    let term = term(FINISHED_PI_WITHOUT_LAUNCHER);
    let plan = plan_with(&term, &harness_default()).expect("a finished Pi pane is restored");
    assert_eq!(plan.describe(), "gentle-shell -c");
}

#[test]
fn the_recorded_launcher_wins_over_the_configured_one() {
    let term = term(FINISHED_PI_LABELLED_AS_BARE);
    let plan = plan_with(&term, &harness_default()).expect("restorable");
    assert_eq!(
        plan.describe(),
        "pi -c",
        "what ran in the tab is not overridable by a default"
    );
}

#[test]
fn without_a_configured_launcher_a_pi_tab_still_resumes_as_pi() {
    let term = term(FINISHED_PI_WITHOUT_LAUNCHER);
    let plan = plan_with(&term, &ResumeDefaults::default()).expect("restorable");
    assert_eq!(plan.describe(), "pi -c");
}

#[test]
fn the_configured_launcher_does_not_reach_another_agent() {
    let term = term(FINISHED_OPENCODE);
    let plan = plan_with(&term, &harness_default()).expect("restorable");
    assert_eq!(plan.describe(), "opencode -s ses_abc123");
}

/// A tab that announces the harness in its status: nothing about it was
/// recorded, but what it reports is still better than any default.
const FINISHED_PI_ANNOUNCING_THE_HARNESS: &str = r#"{
  "address": "t53", "title": "pi", "state": "finished", "reason": "killed",
  "cwd": "C:/dev/demo-260-integration-20261104", "turn": 9,
  "status": {"app": "gentle-shell", "state": "idle"},
  "labels": {"herdr.agent": "pi", "herdr.space": "demo"}
}"#;

/// An empty label records nothing, so it must not swallow the default.
const FINISHED_PI_WITH_EMPTY_LAUNCHER: &str = r#"{
  "address": "t54", "title": "pi", "state": "finished", "reason": "killed",
  "cwd": "C:/dev/hc-tabs", "turn": 4,
  "argv": ["C:/Program Files/PowerShell/7/pwsh.exe", "-NoExit"],
  "labels": {"herdr.agent": "pi", "herdr.launcher": "  ", "herdr.space": "work"}
}"#;

#[test]
fn the_announced_launcher_wins_over_the_configured_default() {
    let term = term(FINISHED_PI_ANNOUNCING_THE_HARNESS);
    let configured = ResumeDefaults {
        pi_launcher: Some("pi".to_string()),
    };
    let plan = plan_with(&term, &configured).expect("restorable");
    assert_eq!(
        plan.describe(),
        "gentle-shell -c",
        "what the tab announces outranks what the user configured"
    );
}

#[test]
fn an_empty_launcher_label_does_not_hide_the_configured_default() {
    let term = term(FINISHED_PI_WITH_EMPTY_LAUNCHER);
    let plan = plan_with(&term, &harness_default()).expect("restorable");
    assert_eq!(plan.describe(), "gentle-shell -c");
}
