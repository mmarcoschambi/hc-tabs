//! Where a new tab starts and what `terminal.run` is told about it.
//!
//! Reported defect: every new tab opened in the core's own working directory
//! (`%USERPROFILE%\.herdr\bin`) instead of the CWD of the active tab, because
//! `terminal.run` was sent without `cwd` and the cached `Terminal` never hears
//! about a `cd` typed in the pane.

use std::collections::HashSet;
use std::path::Path;

use hc_tabs::newterm::{name_for, preferred_cwd, run_params, taken_names, usable_name};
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
    let params = run_params(Some("work"), Some("C:\\dev\\hc-tabs"), None);

    assert_eq!(
        params,
        serde_json::json!({
            "labels": { "herdr.space": "work" },
            "cwd": "C:\\dev\\hc-tabs",
            "keep": true
        })
    );
}

#[test]
fn run_params_drop_a_blank_directory_and_keep_the_space() {
    assert_eq!(
        run_params(Some("work"), Some("   "), None),
        serde_json::json!({ "labels": { "herdr.space": "work" }, "keep": true })
    );
    assert_eq!(
        run_params(Some("work"), None, None),
        serde_json::json!({ "labels": { "herdr.space": "work" }, "keep": true })
    );
}

#[test]
fn run_params_without_a_space_only_carry_the_directory() {
    assert_eq!(
        run_params(None, Some("C:\\dev"), None),
        serde_json::json!({ "cwd": "C:\\dev", "keep": true })
    );
    assert_eq!(
        run_params(None, None, None),
        serde_json::json!({ "keep": true })
    );
}

/// A tab created here is addressed by the name the user reads on it, so the
/// name and the `herdr.tab` label are written together (S2, S7).
#[test]
fn run_params_carry_the_name_and_the_label_it_names() {
    assert_eq!(
        run_params(Some("demo"), Some("C:\\dev\\demo"), Some("demo-w")),
        serde_json::json!({
            "name": "demo-w",
            "labels": { "herdr.tab": "demo-w", "herdr.space": "demo" },
            "cwd": "C:\\dev\\demo",
            "keep": true
        })
    );
}

#[test]
fn run_params_with_a_name_and_no_space_still_carry_the_tab_label() {
    assert_eq!(
        run_params(None, None, Some("demo-w")),
        serde_json::json!({
            "name": "demo-w",
            "labels": { "herdr.tab": "demo-w" },
            "keep": true
        })
    );
}

/// The CLI rule (`hc run --help`): 1-32 of `a-z 0-9 - _`, which is stricter than
/// the core's (it also tolerates a `.`), so every name written here is one
/// `hc run --name` accepts.
#[test]
fn a_title_that_is_a_slug_can_be_the_core_name() {
    assert_eq!(usable_name("demo-w"), Some("demo-w"));
    assert_eq!(usable_name("  demo-lead  "), Some("demo-lead"));
    assert_eq!(usable_name("t11r"), Some("t11r"));
    assert_eq!(usable_name("_"), Some("_"));
    assert_eq!(usable_name("work_2"), Some("work_2"));

    let longest = "a".repeat(32);
    assert_eq!(usable_name(&longest), Some(longest.as_str()));
}

#[test]
fn a_title_the_core_would_refuse_is_not_a_name() {
    let too_long = "a".repeat(33);
    for title in [
        "",
        "   ",
        "demo w",
        "Demo-w",
        "demo.w",
        "ñandú",
        "demo/w",
        too_long.as_str(),
    ] {
        assert_eq!(usable_name(title), None, "{title:?} is not a name");
    }
}

/// A finished terminal frees its name, the core keeps names unique among live
/// ones only.
#[test]
fn a_name_is_taken_only_while_its_terminal_is_alive() {
    let live = term(r#"{"address": "t1", "state": "live", "name": "demo-w"}"#);
    let finished = term(r#"{"address": "t2", "state": "finished", "name": "demo-lead"}"#);
    let unnamed = term(r#"{"address": "t3", "state": "live"}"#);

    let taken = taken_names([&live, &finished, &unnamed]);

    assert_eq!(
        taken,
        HashSet::from(["demo-w".to_string()]),
        "only a live terminal holds a name"
    );
}

#[test]
fn a_name_is_offered_only_when_the_live_tabs_do_not_hold_it() {
    let taken = HashSet::from(["demo-w".to_string()]);

    assert_eq!(name_for("demo-w", &taken), None);
    assert_eq!(name_for("demo-lead", &taken), Some("demo-lead".to_string()));
    assert_eq!(name_for("Demo Lead", &taken), None);
}

/// A tab created here must be parked as a live shell when the core restarts,
/// like a restored terminal, not finished as `stopped_by_restart`.
#[test]
fn new_tabs_are_kept_so_the_core_parks_them_on_restart() {
    assert_eq!(
        run_params(None, None, None)["keep"],
        serde_json::json!(true)
    );
}
