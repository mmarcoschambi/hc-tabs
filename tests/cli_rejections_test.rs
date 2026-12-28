//! What the binary says when it refuses a command line.
//!
//! Every case here is decided while the arguments are read: the process exits
//! before it opens the pipe, so these tests need no core and cannot disturb one.

use std::process::{Command, Output};

fn refused(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hc-tabs"))
        .args(args)
        .output()
        .expect("the binary runs")
}

/// The refusal: exit 1, the reason first on stderr, the usage after it, and
/// nothing on stdout, so a script reading the output cannot take it for a listing
/// that found no tabs. The trailing `Error: "…"` the runtime adds is not pinned
/// here: it belongs to the shared invalid-argument path, not to this test.
fn assert_refused(args: &[&str], reason: &str) {
    let out = refused(args);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert_eq!(
        out.status.code(),
        Some(1),
        "hc-tabs {args:?} exits 1: {stderr}"
    );
    assert!(
        stdout.is_empty(),
        "hc-tabs {args:?} writes nothing on stdout: {stdout:?}"
    );
    assert_eq!(
        stderr.lines().next(),
        Some(reason),
        "the reason comes first: {stderr}"
    );
    assert!(
        stderr.contains("Usage: hc-tabs [--space <name>]"),
        "the usage follows the reason: {stderr}"
    );
}

#[test]
fn a_bare_name_after_ls_is_refused() {
    assert_refused(
        &["ls", "demo"],
        "ls takes an optional space: ls [--space <name>]",
    );
}

#[test]
fn an_unknown_argument_is_refused() {
    assert_refused(&["--nope"], "unknown argument: --nope");
}

#[test]
fn an_unknown_space_verb_is_refused() {
    assert_refused(&["space", "borrar"], "unknown space command: borrar");
}
