//! `split_resume` separates the `cd <dir> &&` prefix this module prepends from the
//! resume command, because the dedupe key must see only the command.
//!
//! It cut the separator at 5 bytes instead of 4. Two things followed: every key
//! lost the first character of the command (`agy -c` was keyed as `gy -c`), so two
//! tabs resuming the same conversation in the same directory were both restored;
//! and slicing one byte past the separator panicked by byte index or by char
//! boundary, which aborts the process (`panic = "abort"`).

use std::collections::HashMap;

use hc_tabs::restore::{dedupe_resumes, RestorePlan};

fn recreate(line: &str, cwd: Option<&str>) -> RestorePlan {
    RestorePlan::Recreate {
        argv: None,
        line: Some(line.to_string()),
        cwd: cwd.map(str::to_string),
        labels: HashMap::new(),
        name: None,
    }
}

fn line_of(plan: &RestorePlan) -> String {
    match plan {
        RestorePlan::Recreate { line, .. } => line.clone().unwrap_or_default(),
        RestorePlan::SendLine { line, .. } => line.clone(),
    }
}

#[test]
fn a_prefixed_resume_and_a_bare_one_are_the_same_conversation() {
    // The core hands the same work back in two shapes: the line it stored with the
    // directory change prepended, and one that never had it. Both mean "the most
    // recent session in C:/proj", so the second tab must not open it again.
    let plans = vec![
        (
            "t70".to_string(),
            recreate("cd /d \"C:/proj\" && agy -c", Some("C:/proj")),
        ),
        ("t71".to_string(), recreate("agy -c", Some("C:/proj"))),
    ];

    let deduped = dedupe_resumes(plans);
    assert_eq!(
        line_of(&deduped[0].1),
        "cd /d \"C:/proj\" && agy -c",
        "the first tab keeps the conversation"
    );
    assert_eq!(
        line_of(&deduped[1].1),
        "agy",
        "the second tab starts a fresh agent: the key must not swallow the `a` of `agy`"
    );
}

#[test]
fn a_resume_that_starts_with_a_multibyte_character_is_not_torn_apart() {
    let plans = vec![(
        "t72".to_string(),
        recreate("cd /d \"C:/proj\" && ñandú -c", Some("C:/proj")),
    )];

    let deduped = dedupe_resumes(plans);
    assert_eq!(
        line_of(&deduped[0].1),
        "cd /d \"C:/proj\" && ñandú -c",
        "splitting inside a multibyte character panics, and the binary aborts"
    );
}

#[test]
fn a_line_that_ends_at_the_separator_does_not_panic() {
    let plans = vec![(
        "t73".to_string(),
        recreate("cd /d \"C:/proj\" && ", Some("C:/proj")),
    )];

    let deduped = dedupe_resumes(plans);
    assert_eq!(
        line_of(&deduped[0].1),
        "cd /d \"C:/proj\" && ",
        "a line that ends at the separator keeps it instead of taking the process down"
    );
}
