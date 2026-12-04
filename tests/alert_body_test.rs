//! What a toast actually says.
//!
//! Windows shows one line of the banner, and the agent's message arrives as
//! written: markdown, code ticks, several paragraphs. The toasts the user
//! reported read `done: Pre-flight de `#318` listo (solo lectura):`, so the body
//! is formatted before it leaves.

use hc_tabs::notify::alert_body;

#[test]
fn the_state_alone_says_enough_when_the_program_said_nothing() {
    assert_eq!(alert_body("done", None), "done");
    assert_eq!(alert_body("blocked", Some("   ")), "blocked");
}

#[test]
fn markdown_and_code_ticks_do_not_reach_the_banner() {
    assert_eq!(
        alert_body("done", Some("En esta run **ya entregaste lo principal**:")),
        "done: En esta run ya entregaste lo principal:"
    );
    assert_eq!(
        alert_body("done", Some("Pre-flight de `#318` listo (solo lectura):")),
        "done: Pre-flight de #318 listo (solo lectura):"
    );
}

#[test]
fn only_the_first_useful_line_is_shown() {
    let msg = "```\nAprobado.\n\nEl resto del mensaje no entra en un banner.\n```";
    assert_eq!(alert_body("done", Some(msg)), "done: Aprobado.");
}

#[test]
fn a_pasted_screenshot_is_reported_by_its_file_name() {
    assert_eq!(
        alert_body(
            "done",
            Some("%USERPROFILE%\\AppData\\Local\\Temp\\herdr_clip_1795958836580.png")
        ),
        "done: image herdr_clip_1795958836580.png",
        "a %TEMP% path says nothing in a banner; the name does"
    );
}

#[test]
fn a_long_message_is_cut_where_the_banner_stops() {
    let body = alert_body("done", Some(&"palabra ".repeat(40)));
    let text = body.strip_prefix("done: ").expect("state prefix");

    assert!(text.ends_with('…'), "the cut is visible: {text:?}");
    assert!(
        text.chars().count() <= 91,
        "one line of banner, not a paragraph: {} chars",
        text.chars().count()
    );
}

#[test]
fn newlines_never_break_the_banner_into_two_rows() {
    let body = alert_body("blocked", Some("Necesito permiso\npara borrar el archivo"));
    assert_eq!(body, "blocked: Necesito permiso");
    assert!(!body.contains('\n'));
}
