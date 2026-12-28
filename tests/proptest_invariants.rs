//! Properties over arbitrary input.
//!
//! The fixed tests pin the examples that were found the hard way. These pin the rules
//! themselves: random sequences of pool operations, random key streams, random text and
//! random widths, and they check the invariant after every step.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::channel;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use proptest::prelude::*;
use serde_json::{json, Value};

use hc_tabs::approve::layout;
use hc_tabs::keymap::KeymapState;
use hc_tabs::new_cmd;
use hc_tabs::newterm;
use hc_tabs::panes::{PanePool, MAX_CLOSED_CHANNELS, MAX_EARLY_CHANNELS};
use hc_tabs::program;
use hc_tabs::protocol::types::Terminal;
use hc_tabs::rename;
use hc_tabs::render::push_truncated;
use hc_tabs::restore::{assign_names, dedupe_resumes, RestorePlan};
use hc_tabs::spaces_doc::merge;
use hc_tabs::tabstrip;
use hc_tabs::vt::VtEvent;
use hc_tabs::width::{display_width, truncate};

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: 64,
        ..ProptestConfig::default()
    }
}

// ---------------------------------------------------------------- PanePool

const ADDRESSES: [&str; 4] = ["A", "B", "C", "D"];
const CHANNELS: std::ops::Range<u32> = 0..6;

#[derive(Debug, Clone)]
enum Step {
    Insert(usize),
    Evict,
    BufferEarly(u32, Vec<u8>),
    Bind(usize, u32),
    Release(u32),
    MarkClosed(u32),
    ForgetClosed(u32),
    Remove(usize),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        (0..ADDRESSES.len()).prop_map(Step::Insert),
        Just(Step::Evict),
        (CHANNELS, prop::collection::vec(any::<u8>(), 0..6))
            .prop_map(|(channel, bytes)| Step::BufferEarly(channel, bytes)),
        (0..ADDRESSES.len(), CHANNELS).prop_map(|(index, channel)| Step::Bind(index, channel)),
        CHANNELS.prop_map(Step::Release),
        CHANNELS.prop_map(Step::MarkClosed),
        CHANNELS.prop_map(Step::ForgetClosed),
        (0..ADDRESSES.len()).prop_map(Step::Remove),
    ]
}

/// The four invariants, checked over the bounded address and channel space.
fn check_pool(pool: &PanePool) -> Result<(), TestCaseError> {
    // A pane owns a channel exactly when the index says it does, in both directions.
    for address in ADDRESSES {
        if let Some(channel) = pool.channel_of(address) {
            prop_assert_eq!(
                pool.addr_for_channel(channel),
                Some(address),
                "the index must point back at the pane that owns the channel"
            );
        }
    }
    for channel in CHANNELS {
        if let Some(address) = pool.addr_for_channel(channel) {
            prop_assert_eq!(
                pool.channel_of(address),
                Some(channel),
                "a mapped channel must be owned by its pane"
            );
        }
    }

    // Both queues hold exactly the entries they describe: one slot per entry, no
    // duplicates, and never past their cap.
    let (early_slots, closed_slots) = pool.bookkeeping_slots();
    prop_assert_eq!(early_slots, pool.early_channels());
    prop_assert!(early_slots <= MAX_EARLY_CHANNELS);
    let closed: usize = CHANNELS.filter(|channel| pool.is_closed(*channel)).count();
    prop_assert_eq!(closed_slots, closed, "no duplicate or stale tombstone slot");
    prop_assert!(closed_slots <= MAX_CLOSED_CHANNELS);
    Ok(())
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn the_pool_keeps_its_indexes_honest(steps in prop::collection::vec(step(), 1..40)) {
        let (tx, rx) = channel::<VtEvent>();
        std::mem::forget(rx);
        let mut pool = PanePool::new();

        for step in steps {
            match step {
                Step::Insert(index) => {
                    pool.insert(ADDRESSES[index], 20, 4, &tx);
                }
                Step::Evict => {
                    pool.evict_lru(ADDRESSES[0]);
                }
                Step::BufferEarly(channel, bytes) => pool.buffer_early(channel, &bytes),
                Step::Bind(index, channel) => {
                    pool.bind_channel(ADDRESSES[index], channel, 20, 4);
                }
                Step::Release(channel) => {
                    pool.release_channel(channel);
                }
                Step::MarkClosed(channel) => pool.mark_closed(channel),
                Step::ForgetClosed(channel) => pool.forget_closed(channel),
                Step::Remove(index) => {
                    pool.remove(ADDRESSES[index]);
                }
            }
            check_pool(&pool)?;
        }
    }
}

// ---------------------------------------------------------------- restore

fn recreate(line: &str, cwd: Option<&str>) -> RestorePlan {
    RestorePlan::Recreate {
        argv: None,
        line: Some(line.to_string()),
        cwd: cwd.map(str::to_string),
        labels: HashMap::new(),
        name: None,
    }
}

fn line_of(plan: &RestorePlan) -> Option<String> {
    match plan {
        RestorePlan::Recreate { line, .. } => line.clone(),
        RestorePlan::SendLine { line, .. } => Some(line.clone()),
    }
}

proptest! {
    #![proptest_config(config())]

    /// Any line, including a separator at the very end or a multibyte command, has to
    /// come back without taking the process down.
    #[test]
    fn dedupe_survives_arbitrary_lines(
        lines in prop::collection::vec(".{0,24}", 1..6),
        cwd in proptest::option::of("[A-Za-z]:[\\\\/].{0,12}"),
    ) {
        let plans: Vec<(String, RestorePlan)> = lines
            .iter()
            .enumerate()
            .map(|(index, line)| (format!("t{index}"), recreate(line, cwd.as_deref())))
            .collect();

        let deduped = dedupe_resumes(plans);
        prop_assert_eq!(deduped.len(), lines.len());
        for (_, plan) in &deduped {
            prop_assert!(line_of(plan).is_some());
        }
    }

    /// The same resume in the same directory, any number of times, keeps `-c` exactly
    /// once: the rest start a fresh agent instead of opening the same conversation.
    #[test]
    fn one_resume_per_directory_survives_dedupe(
        dir in "[A-Za-z]:[\\\\/][a-z]{1,10}",
        cmd in "[a-z]{1,8}",
        tabs in 2usize..6,
    ) {
        let cwd = Some(dir.as_str());
        let line = format!("cd {dir} && {cmd} -c");
        let plans: Vec<(String, RestorePlan)> = (0..tabs)
            .map(|index| (format!("t{index}"), recreate(&line, cwd)))
            .collect();

        let deduped = dedupe_resumes(plans);
        let resuming = deduped
            .iter()
            .filter(|(_, plan)| line_of(plan).map(|l| l.contains(" -c")).unwrap_or(false))
            .count();
        prop_assert_eq!(resuming, 1);
    }
}

// ---------------------------------------------------------------- keymap

fn key_stream() -> impl Strategy<Value = Vec<(KeyCode, KeyModifiers, KeyEventKind)>> {
    let codes = prop::sample::select(vec![
        KeyCode::Char('a'),
        KeyCode::Char('b'),
        KeyCode::Char(' '),
        KeyCode::Char('\x01'),
        KeyCode::Char('\0'),
        KeyCode::Char('n'),
        KeyCode::Char('c'),
        KeyCode::Tab,
        KeyCode::BackTab,
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::PageUp,
        KeyCode::Esc,
    ]);
    let mods = prop::sample::select(vec![
        KeyModifiers::NONE,
        KeyModifiers::SHIFT,
        KeyModifiers::CONTROL,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        KeyModifiers::ALT,
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    ]);
    let kinds = prop::sample::select(vec![
        KeyEventKind::Press,
        KeyEventKind::Release,
        KeyEventKind::Repeat,
    ]);
    prop::collection::vec((codes, mods, kinds), 1..30)
}

proptest! {
    #![proptest_config(config())]

    /// A release is never a keystroke, and a prefix never stays armed after the key it
    /// armed for — for every configured prefix and any stream of events.
    #[test]
    fn a_release_never_acts_and_a_prefix_never_sticks(
        prefix in prop::sample::select(vec![
            (KeyCode::Char('a'), KeyModifiers::CONTROL),
            (KeyCode::Char('b'), KeyModifiers::CONTROL),
            (KeyCode::Char(' '), KeyModifiers::CONTROL),
        ]),
        events in key_stream(),
    ) {
        let mut keymap = KeymapState::with_prefix(prefix.0, prefix.1);

        for (code, mods, kind) in events {
            let armed_before = keymap.is_prefix_active();
            let action = keymap.handle_key(KeyEvent::new_with_kind(code, mods, kind));

            if kind == KeyEventKind::Release {
                prop_assert!(action.is_none(), "a release produced {:?}", action);
                prop_assert_eq!(keymap.is_prefix_active(), armed_before);
            } else if armed_before {
                prop_assert!(
                    !keymap.is_prefix_active(),
                    "the prefix stayed armed after {:?} {:?}",
                    code,
                    mods
                );
            }
        }
    }
}

// ---------------------------------------------------------------- width

proptest! {
    #![proptest_config(config())]

    #[test]
    fn nothing_ever_exceeds_its_column_budget(
        text in ".{0,30}",
        max in 0usize..40,
    ) {
        prop_assert!(display_width(&truncate(&text, max)) <= max);

        let mut pushed = String::new();
        push_truncated(&mut pushed, &text, 0, max);
        prop_assert!(display_width(&pushed) <= max);
    }

    /// The hint ends exactly where the button starts: not one column over, not a gap.
    #[test]
    fn the_hint_never_runs_into_the_button(
        question in ".{0,40}",
        start in 0usize..10,
        cols in 20usize..90,
    ) {
        if let Some(hint) = layout(start, cols, &question) {
            prop_assert_eq!(
                hint.first_col + display_width(&hint.text),
                hint.button_start
            );
            prop_assert!(hint.first_col >= start);
        }
    }

    /// Whatever the tabs and the bar are, the strip draws a window inside the
    /// columns it was given and never hides the active tab. The only exception is
    /// a bar too narrow for one card, which is drawn cut on purpose: an empty strip
    /// tells the user nothing about where the tabs went.
    #[test]
    fn the_strip_window_stays_inside_the_bar_and_shows_the_active_tab(
        widths in prop::collection::vec(4usize..30, 0..24),
        active in 0usize..30,
        budget in 0usize..120,
    ) {
        let strip = tabstrip::StripFrame::new(&widths, tabstrip::layout(&widths, active, budget));
        prop_assert!(strip.first() <= strip.end());
        prop_assert!(strip.end() <= widths.len());
        prop_assert_eq!(strip.left(), tabstrip::marker_width(strip.hidden_left()));
        prop_assert_eq!(strip.right(), tabstrip::marker_width(strip.hidden_right()));

        if widths.is_empty() {
            prop_assert_eq!((strip.first(), strip.end()), (0, 0));
            return Ok(());
        }

        let active = active.min(widths.len() - 1);
        prop_assert!(active >= strip.first() && active < strip.end());

        if strip.end() > strip.first() {
            prop_assert!(
                strip.total_col() <= budget || strip.end() == strip.first() + 1,
                "a window of more than one card fits in {} columns, got {}",
                budget,
                strip.total_col()
            );
        }

        // The card cut short is the one that could not fit: it never reaches past
        // the strip, so the columns the `+` button owns are not a card.
        prop_assert_eq!(strip.hit(strip.total_col()), None);
    }

    /// The markers are the only thing between a column and a card: every column a
    /// drawn card occupies is that card, and nothing is a card outside the window.
    ///
    /// The card is measured as it was drawn, after the cut: measuring the tab it
    /// came from put the `+` button's columns on a tab the bar never drew.
    #[test]
    fn a_click_lands_on_the_card_that_was_drawn(
        widths in prop::collection::vec(4usize..30, 0..12),
        active in 0usize..12,
    ) {
        let budget = 120;
        let strip = tabstrip::StripFrame::new(&widths, tabstrip::layout(&widths, active, budget));
        let active = match widths.is_empty() {
            true => return Ok(()),
            false => active.min(widths.len() - 1),
        };
        prop_assert!(active >= strip.first() && active < strip.end());

        let mut start = strip.left();
        for idx in strip.first()..strip.end() {
            let width = strip.width(idx);
            for col in start..start + width {
                prop_assert_eq!(strip.hit(col), Some(idx));
            }
            start += width + 1;
        }
        // Past the last drawn card, and on the markers, nothing answers.
        prop_assert_eq!(strip.hit(start), None);
        for col in 0..strip.left() {
            prop_assert_eq!(strip.hit(col), None);
        }
    }
}

// ---------------------------------------------------------------- spaces_doc

fn terminal(address: &str, space: &str) -> Terminal {
    let mut labels = serde_json::Map::new();
    labels.insert("herdr.space".to_string(), json!(space));
    serde_json::from_value(json!({
        "address": address, "state": "live", "labels": labels, "cwd": "C:/dev/work",
    }))
    .expect("terminal json")
}

proptest! {
    #![proptest_config(config())]

    /// Merging twice changes nothing the second time, and the keys the app owns are
    /// none of this client's business.
    #[test]
    fn merge_is_idempotent_and_keeps_foreign_keys(
        space in "[a-z]{1,8}",
        address in "t[0-9]{1,2}",
        foreign in "[a-z]{1,8}",
        value in 0u32..100,
    ) {
        // "spaces" is the key this client owns: generating it as the foreign one would
        // assert something the merge is supposed to overwrite.
        prop_assume!(foreign != "spaces");

        let terms = vec![terminal(&address, &space)];
        let mut top = serde_json::Map::new();
        top.insert(foreign.clone(), json!(value));
        top.insert("spaces".to_string(), Value::Array(Vec::new()));
        let document = Value::Object(top);

        let once = merge(&document, &terms, None).0;
        let twice = merge(&once, &terms, None).0;

        prop_assert_eq!(&once, &twice);
        prop_assert_eq!(once.get(&foreign), Some(&json!(value)));
    }
}

// ---------------------------------------------------------------- names

fn name_text() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop::sample::select(vec![
            'a', 'z', '0', '9', '-', '_', 'A', ' ', '.', 'ñ', '\n', '/',
        ]),
        0..40,
    )
    .prop_map(|chars| chars.into_iter().collect())
}

proptest! {
    #![proptest_config(config())]

    /// `usable_name` accepts exactly what the core accepts: 1-32 characters of
    /// `a-z 0-9 - _`, trimmed, and nothing else. Anything it rewrote would be a name
    /// that is not the one the user asked for.
    #[test]
    fn usable_name_accepts_exactly_the_cores_names(text in name_text()) {
        let trimmed = text.trim();
        let fits = !trimmed.is_empty()
            && trimmed.len() <= newterm::NAME_MAX
            && trimmed.chars().all(newterm::is_name_char);

        match newterm::usable_name(&text) {
            Some(name) => {
                prop_assert!(fits, "accepted something the core would refuse: {:?}", name);
                prop_assert_eq!(name, trimmed, "a usable name is the trimmed text");
            }
            None => prop_assert!(!fits, "refused a name the core accepts: {:?}", trimmed),
        }
    }

    /// The command line refuses a padded name instead of trimming it, and a refusal
    /// is always exit 2: the name that was typed is the name the core gets, or
    /// nothing is created.
    #[test]
    fn check_name_refuses_anything_it_would_have_to_rewrite(text in name_text()) {
        let tab = new_cmd::NewTab {
            name: text.clone(),
            space: None,
            cwd: None,
        };

        match new_cmd::check_name(&tab) {
            Ok(name) => {
                prop_assert_eq!(name, text.as_str(), "an accepted name is the one typed");
                prop_assert_eq!(
                    newterm::usable_name(&text),
                    Some(name),
                    "an accepted name is a usable one"
                );
            }
            Err(err) => {
                prop_assert_eq!(err.exit_code(), 2);
                prop_assert_ne!(
                    newterm::usable_name(&text),
                    Some(text.as_str()),
                    "refused a name that needed no rewriting"
                );
            }
        }
    }
}

// ---------------------------------------------------------------- create editor

fn create_key() -> impl Strategy<Value = KeyEvent> {
    // Enter and Esc are left out on purpose: they end the editor, and the property
    // here is about the buffer every other key may leave behind.
    let codes = prop::sample::select(vec![
        KeyCode::Char('a'),
        KeyCode::Char('z'),
        KeyCode::Char('0'),
        KeyCode::Char('-'),
        KeyCode::Char('_'),
        KeyCode::Char('A'),
        KeyCode::Char(' '),
        KeyCode::Char('ñ'),
        KeyCode::Backspace,
        KeyCode::Left,
        KeyCode::Tab,
    ]);
    let mods = prop::sample::select(vec![
        KeyModifiers::NONE,
        KeyModifiers::CONTROL,
        KeyModifiers::ALT,
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    ]);
    (codes, mods).prop_map(|(code, mods)| KeyEvent::new(code, mods))
}

/// Text arriving through the clipboard: name characters, and everything the card must
/// refuse — a capital, a space, a path separator, a newline, a tab, an escape.
fn paste_text() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop::sample::select(vec![
            'a',
            'z',
            '0',
            '-',
            '_',
            'A',
            ' ',
            'ñ',
            '/',
            '\n',
            char::from(27),
        ]),
        0..24,
    )
    .prop_map(|chars| chars.into_iter().collect())
}

proptest! {
    #![proptest_config(config())]

    /// Whatever is typed into the create editor, and whatever is pasted into it, its
    /// buffer is still a name the core accepts — never a capital, a space, a control
    /// character or a 33rd character — and `Enter` decides about exactly that buffer.
    #[test]
    fn the_create_editor_only_ever_holds_a_name_the_core_accepts(
        keys in prop::collection::vec(create_key(), 0..40),
        pastes in prop::collection::vec(paste_text(), 0..6),
        held in prop::collection::vec(prop::option::of("[a-z]{1,4}"), 0..3),
        core in prop::option::of(prop::collection::vec(("[a-z]{1,4}", "t[0-9]"), 0..3)),
    ) {
        let mut state = rename::NewTabState::default();
        let mut pastes = pastes.iter();
        for (index, key) in keys.into_iter().enumerate() {
            let _ = rename::handle_new_key(&mut state, key);
            // A paste is the same buffer by another route, so it is held to the same
            // rule: the alphabet and the cap decide what lands, not the keystroke.
            if index % 4 == 3 {
                if let Some(text) = pastes.next() {
                    let _ = rename::handle_new_paste(&mut state, text);
                }
            }
            if !state.buffer.is_empty() {
                prop_assert_eq!(
                    newterm::usable_name(&state.buffer),
                    Some(state.buffer.as_str()),
                    "the editor holds only what the core accepts, typed or pasted"
                );
            }
        }

        let terminals: Vec<Terminal> = held
            .iter()
            .enumerate()
            .map(|(index, name)| held_terminal(&format!("t{index}"), name.as_deref(), "live"))
            .collect();
        let core: Option<HashMap<String, String>> = core.map(|pairs| pairs.into_iter().collect());
        let buffer = state.buffer.clone();

        let decision = rename::commit_new_tab(&buffer, &terminals, core.as_ref());
        let taken = tabstrip::name_is_taken(&terminals, core.as_ref(), None, &buffer);
        prop_assert_eq!(
            decision == rename::NewTabCommit::Refused,
            taken,
            "the card and the commit must decide alike about {:?}", buffer
        );
        match decision {
            rename::NewTabCommit::Refused => {}
            rename::NewTabCommit::Create(None) => {
                prop_assert!(buffer.is_empty(), "only an empty buffer is the unnamed shell");
            }
            rename::NewTabCommit::Create(Some(name)) => {
                prop_assert_eq!(name, buffer, "a created tab carries the buffer it showed");
            }
        }
    }
}

// ---------------------------------------------------------------- name_is_taken

fn held_terminal(address: &str, name: Option<&str>, state: &str) -> Terminal {
    let mut labels = serde_json::Map::new();
    if let Some(name) = name {
        labels.insert(tabstrip::NAME_LABEL.to_string(), json!(name));
    }
    serde_json::from_value(json!({
        "address": address,
        "state": state,
        "name": name,
        "title": "pi",
        "labels": labels,
        "cwd": "C:/dev/work",
    }))
    .expect("terminal json")
}

proptest! {
    #![proptest_config(config())]

    /// A name is taken exactly when a live terminal other than `except` holds it —
    /// whether that terminal is in front of this window or only in the core's map.
    /// A finished terminal holds nothing: its name is free again.
    #[test]
    fn a_name_is_taken_exactly_when_a_live_terminal_holds_it(
        names in prop::collection::vec(prop::option::of("[a-z]{1,3}"), 0..4),
        states in prop::collection::vec(prop::sample::select(vec!["live", "finished"]), 0..4),
        probe in "[a-z]{0,3}",
        except in prop::option::of(0usize..4),
        core in prop::option::of(prop::collection::vec(("[a-z]{1,3}", "t[0-9]"), 0..4)),
    ) {
        let terminals: Vec<Terminal> = names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let state = states.get(index).copied().unwrap_or("live");
                held_terminal(&format!("t{index}"), name.as_deref(), state)
            })
            .collect();
        let except = except.map(|index| format!("t{index}"));
        let core: Option<HashMap<String, String>> = core.map(|pairs| pairs.into_iter().collect());

        let taken = tabstrip::name_is_taken(&terminals, core.as_ref(), except.as_deref(), &probe);
        let holder = tabstrip::name_holder(terminals.iter(), except.as_deref(), &probe);

        if probe.is_empty() {
            prop_assert!(!taken, "an empty name is never taken");
            prop_assert!(holder.is_none());
        } else if let Some(holder) = holder {
            prop_assert!(taken, "a visible holder makes the name taken");
            prop_assert_eq!(holder.name.as_deref(), Some(probe.as_str()));
            prop_assert_ne!(
                holder.state.as_str(),
                "finished",
                "a finished tab holds nothing"
            );
            prop_assert_ne!(Some(holder.address.as_str()), except.as_deref());
        } else {
            let held_by_core = core
                .as_ref()
                .and_then(|names| names.get(probe.as_str()))
                .is_some_and(|address| Some(address.as_str()) != except.as_deref());
            prop_assert_eq!(
                taken,
                held_by_core,
                "with no visible holder, the core's map is what decides"
            );
        }
    }
}

// ---------------------------------------------------------------- assign_names

fn plan_name(plan: &RestorePlan) -> Option<String> {
    match plan {
        RestorePlan::Recreate { name, .. } => name.clone(),
        RestorePlan::SendLine { .. } => None,
    }
}

proptest! {
    #![proptest_config(config())]

    /// Every name the planner hands out is free: not a live name of the core, not one
    /// another plan already brings, and not one it handed out a moment ago. A repeat
    /// is a `terminal.run` refused with `name_taken`, which is a tab that never comes
    /// back.
    #[test]
    fn assign_names_never_hands_out_a_name_twice(
        labels in prop::collection::vec("[a-z0-9-]{0,6}", 0..4),
        brought in prop::collection::vec(prop::option::of("[a-z]{1,5}"), 0..4),
        held in prop::collection::vec("[a-z]{1,5}", 0..4),
    ) {
        let mut plans: Vec<(String, RestorePlan)> = labels
            .iter()
            .enumerate()
            .map(|(index, label)| {
                let mut plan_labels = HashMap::new();
                if !label.is_empty() {
                    plan_labels.insert(tabstrip::NAME_LABEL.to_string(), label.clone());
                }
                (
                    format!("t{index}"),
                    RestorePlan::Recreate {
                        argv: None,
                        line: Some(label.clone()),
                        cwd: None,
                        labels: plan_labels,
                        name: brought.get(index).cloned().flatten(),
                    },
                )
            })
            .collect();
        let taken: HashSet<String> = held.into_iter().collect();
        let before: Vec<Option<String>> = plans.iter().map(|(_, plan)| plan_name(plan)).collect();

        assign_names(&mut plans, &taken);

        // The names the plans already bring are taken from the first moment: a derived
        // name that repeats one would be a `terminal.run` refused after the plans were
        // built, which is a tab that never comes back.
        let mut handed_out: HashSet<String> = before.iter().flatten().cloned().collect();
        for (index, (_, plan)) in plans.iter().enumerate() {
            let RestorePlan::Recreate { name, labels, .. } = plan else {
                continue;
            };
            let Some(name) = name else { continue };
            match &before[index] {
                Some(brought) => prop_assert_eq!(
                    name,
                    brought,
                    "the name a tab was born with wins over the label a rename put on it"
                ),
                None => {
                    prop_assert!(
                        !taken.contains(name),
                        "{:?} is a live name of the core", name
                    );
                    prop_assert!(
                        handed_out.insert(name.clone()),
                        "{:?} was handed out twice", name
                    );
                    let title = labels
                        .get(tabstrip::NAME_LABEL)
                        .map(String::as_str)
                        .unwrap_or_default();
                    prop_assert_eq!(
                        newterm::usable_name(title),
                        Some(name.as_str()),
                        "a derived name is the label's own name, or there is none"
                    );
                }
            }
        }

        // Running it again has nothing left to do.
        let once = plans.clone();
        assign_names(&mut plans, &taken);
        prop_assert_eq!(plans, once);
    }
}

// ---------------------------------------------------------------- program

fn program_spelling() -> impl Strategy<Value = String> {
    let path = prop::sample::select(vec![
        "",
        "C:/tools/",
        "C:\\bin\\",
        "/usr/local/bin/",
        "./",
    ]);
    let stem = "[A-Za-z0-9_-]{0,8}";
    let suffix = prop::sample::select(vec!["", ".exe", ".EXE", ".Exe", ".cmd", ".mjs"]);
    (path, stem, suffix).prop_map(|(path, stem, suffix)| format!("{path}{stem}{suffix}"))
}

proptest! {
    #![proptest_config(config())]

    /// One key per program however it is spelled: the file name, lowercased, with a
    /// `.exe` taken off — and taking it off again changes nothing. Two spellings of
    /// that rule are how `agy.EXE` was missed while `agy.exe` was seen.
    #[test]
    fn a_program_key_is_the_same_for_every_spelling(name in program_spelling()) {
        let key = program::key(&name);

        prop_assert!(
            !key.contains('\\') && !key.contains('/'),
            "a key is a file name, not a path: {:?}", key
        );
        prop_assert_eq!(
            key.to_ascii_lowercase(),
            key.clone(),
            "a key is lowercased"
        );
        prop_assert!(
            !key.ends_with(".exe"),
            "a key carries no `.exe`: {:?}", key
        );
        prop_assert_eq!(program::key(&key), key.clone(), "the rule is idempotent");
        prop_assert_eq!(
            program::file_name(&name),
            program::file_name(&program::file_name(&name)),
            "reading the file name twice changes nothing"
        );

        // The upper-case spelling of the same file is the same program.
        let stem = program::file_name(&name);
        let stem = stem.strip_suffix(".exe").unwrap_or(&stem);
        prop_assert_eq!(
            program::key(&format!("{stem}.EXE")),
            key,
            "{:?} spelled in upper case",
            name
        );
    }
}
