//! Where a new tab starts and what `terminal.run` is told about it.
//!
//! Reported defect: every new tab opened in the core's own working directory
//! (`%USERPROFILE%\.herdr\bin`) instead of the CWD of the active tab, because
//! `terminal.run` was sent without `cwd` and the cached `Terminal` never hears
//! about a `cd` typed in the pane.

use std::path::Path;

use hc_tabs::newterm::{preferred_cwd, run_params};
use hc_tabs::protocol::types::Terminal;

fn term(json: &str) -> Terminal {
    serde_json::from_str(json).expect("valid terminal json")
}

/// The live answer from `terminal.get`: the shell moved to `C:\dev\hc-tabs`.
const FRESH_IN_PROJECT: &str = r#"{
  "address": "t7", "title": "pwsh", "state": "live", "labels": {},
  "cwd": "%USERPROFILE%\\.herdr\\bin",
  "foreground": {"pid": 4, "name": "pwsh.exe", "argv": ["pwsh.exe"], "cwd": "C:\\dev\\hc-tabs"}
}"#;

/// The copy the tab strip cached at attach time: still the startup directory.
const CACHED_AT_STARTUP: &str = r#"{
  "address": "t7", "title": "pwsh", "state": "live", "labels": {},
  "cwd": "%USERPROFILE%\\.herdr\\bin",
  "foreground": {"pid": 4, "name": "pwsh.exe", "argv": ["pwsh.exe"], "cwd": "%USERPROFILE%\\.herdr\\bin"}
}"#;

/// A terminal whose program already ended: the core reports neither a
/// foreground process nor a working directory.
const FRESH_WITHOUT_DIRECTORY: &str = r#"{
  "address": "t8", "title": "pwsh", "state": "finished", "reason": "exited",
  "labels": {}
}"#;

#[test]
fn the_live_foreground_directory_wins_over_every_cached_copy() {
    let fresh = term(FRESH_IN_PROJECT);
    let cached = term(CACHED_AT_STARTUP);

    assert_eq!(
        preferred_cwd(Some(&fresh), Some(&cached), Some(Path::new("D:\\sidebar"))),
        Some("C:\\dev\\hc-tabs".to_string()),
        "the pane's foreground process, not terminal.cwd, is where the user is"
    );
}

#[test]
fn the_cached_terminal_answers_when_the_live_one_has_no_directory() {
    let fresh = term(FRESH_WITHOUT_DIRECTORY);
    let cached = term(CACHED_AT_STARTUP);

    assert_eq!(
        preferred_cwd(Some(&fresh), Some(&cached), Some(Path::new("D:\\sidebar"))),
        Some("%USERPROFILE%\\.herdr\\bin".to_string())
    );
}

#[test]
fn the_sidebar_root_is_the_next_fallback() {
    assert_eq!(
        preferred_cwd(None, None, Some(Path::new("C:\\dev\\hc-tabs"))),
        Some("C:\\dev\\hc-tabs".to_string())
    );
}

#[test]
fn nothing_usable_stays_none_instead_of_inventing_a_directory() {
    assert_eq!(preferred_cwd(None, None, None), None);
    assert_eq!(preferred_cwd(None, None, Some(Path::new("   "))), None);
}

#[test]
fn run_params_carry_the_space_and_the_directory() {
    let params = run_params(Some("work"), Some("C:\\dev\\hc-tabs"));

    assert_eq!(
        params,
        serde_json::json!({
            "labels": { "herdr.space": "work" },
            "cwd": "C:\\dev\\hc-tabs"
        })
    );
}

#[test]
fn run_params_drop_a_blank_directory_and_keep_the_space() {
    assert_eq!(
        run_params(Some("work"), Some("   ")),
        serde_json::json!({ "labels": { "herdr.space": "work" } })
    );
    assert_eq!(
        run_params(Some("work"), None),
        serde_json::json!({ "labels": { "herdr.space": "work" } })
    );
}

#[test]
fn run_params_without_a_space_only_carry_the_directory() {
    assert_eq!(
        run_params(None, Some("C:\\dev")),
        serde_json::json!({ "cwd": "C:\\dev" })
    );
    assert_eq!(run_params(None, None), serde_json::json!({}));
}
