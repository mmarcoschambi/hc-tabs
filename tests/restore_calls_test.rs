//! The RPC steps a restore plan turns into.

use hc_tabs::protocol::types::Terminal;
use hc_tabs::restore::{calls, plan, RestoreCall};

fn term(json: &str) -> Terminal {
    serde_json::from_str(json).expect("valid terminal json")
}

const FINISHED_PI: &str = r#"{
  "address": "t32", "title": "pi", "state": "finished", "cwd": "C:\\dev\\work-260",
  "exit_code": 1, "reason": "killed", "turn": 25,
  "argv": ["pwsh.exe"],
  "labels": {"herdr.agent": "pi", "herdr.space": "work", "herdr.tab": "issue-phys229"}
}"#;

const PARKED_SHELL: &str = r#"{
  "address": "t2q", "title": "pwsh", "state": "live", "keep": true, "turn": 0,
  "cwd": "C:\\work", "argv": ["pwsh.exe"],
  "foreground": {"pid": 1, "name": "pwsh.exe", "argv": ["pwsh.exe"], "cwd": "C:\\work"},
  "labels": {"herdr.agent": "pi", "herdr.space": "work"}
}"#;

#[test]
fn a_finished_terminal_is_replaced_and_its_labels_survive() {
    let term = term(FINISHED_PI);
    let plan = plan(&term).expect("restorable");
    let steps = calls(&term.address, &plan);

    assert_eq!(steps.len(), 2, "run first, then drop the dead terminal");
    match &steps[0] {
        RestoreCall::Run(params) => {
            assert_eq!(params["line"], "pi -c");
            assert_eq!(params["cwd"], "C:\\dev\\work-260");
            assert_eq!(params["keep"], true);
            assert_eq!(params["labels"]["herdr.tab"], "issue-phys229");
            assert_eq!(params["labels"]["herdr.agent"], "pi");
            assert!(params.get("argv").is_none(), "a resume line replaces the old argv");
        }
        other => panic!("expected Run first, got {other:?}"),
    }
    assert_eq!(
        steps[1],
        RestoreCall::Rm {
            terminal: "t32".to_string()
        }
    );
}

#[test]
fn a_parked_shell_gets_a_send_call() {
    let term = term(PARKED_SHELL);
    let plan = plan(&term).expect("restorable");
    assert_eq!(
        calls(&term.address, &plan),
        vec![RestoreCall::Send {
            terminal: "t2q".to_string(),
            text: "pi -c".to_string(),
        }]
    );
}
