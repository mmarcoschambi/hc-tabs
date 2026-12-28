//! `hc-tabs new --name <slug>`: a tab whose name is also the one it shows.
//!
//! The core has no `terminal.rename`: a name is given to `terminal.run` and never
//! changes. A tab that hc-tabs creates only by its `herdr.tab` label is therefore
//! invisible to `hc send <tab>`, and the user is left hunting for the address.
//! This verb creates the tab with both — the name the core keeps and the label the
//! strip reads — so a script can name the worker it starts and address it later.
//!
//! It runs headless, like `space rename | rm`: the consoles that start agents have
//! no window of this client open. The decision is a function of [`Core`], so a fake
//! core proves it writes nothing when it refuses, and writes both flags when it
//! does not.

use serde_json::Value;

use crate::newterm;
use crate::space_cmd::{core_terminals, Core, Limits, Session, SpaceError};

/// What `hc-tabs new ...` asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTab {
    pub name: String,
    /// The space to label the tab with; a space that does not exist yet starts
    /// here, exactly like a tab opened from the strip.
    pub space: Option<String>,
    pub cwd: Option<String>,
}

/// What follows `new` on the command line.
pub fn parse(args: &[String]) -> Result<NewTab, String> {
    let mut name: Option<String> = None;
    let mut space: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut args = args.iter();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--name" => name = Some(next_value(&mut args, "--name")?),
            "--space" => space = Some(next_value(&mut args, "--space")?),
            "--cwd" => cwd = Some(next_value(&mut args, "--cwd")?),
            other => return Err(format!("unknown new option: {other}")),
        }
    }

    let name = name.ok_or_else(|| "new needs a name: new --name <slug>".to_string())?;
    Ok(NewTab { name, space, cwd })
}

fn next_value(args: &mut std::slice::Iter<String>, flag: &str) -> Result<String, String> {
    args.next()
        .cloned()
        .ok_or_else(|| format!("{flag} needs a value"))
}

/// Create the tab and report it, or say why nothing was created.
pub fn run(tab: &NewTab, pipe_path: &str) -> Result<String, SpaceError> {
    // Before the pipe: a name the core would refuse is a refusal whether or not
    // the core is up, and exit 2 must not depend on it answering.
    check_name(tab)?;
    let mut core = Session::open(pipe_path, Limits::default().call)?;
    create(&mut core, tab)
}

/// The name to create, or the refusal that states the rule.
///
/// Nothing is trimmed: the name the user typed is the name the core gets, so a
/// padded one is refused instead of silently becoming a different one.
///
/// Public because it is the rule itself, not plumbing: the property tests pin it
/// against [`newterm::usable_name`] for arbitrary text, and a second spelling of it
/// would be a rule that could drift.
pub fn check_name(tab: &NewTab) -> Result<&str, SpaceError> {
    let refused = || {
        SpaceError::Refused(format!(
            "`{}` is not a tab name: 1-32 of a-z 0-9 - _",
            tab.name
        ))
    };
    let name = newterm::usable_name(&tab.name).ok_or_else(refused)?;
    if name != tab.name.as_str() {
        return Err(refused());
    }
    Ok(name)
}

fn create<C: Core>(core: &mut C, tab: &NewTab) -> Result<String, SpaceError> {
    let name = check_name(tab)?;

    // The core answers `name_taken`, and the tab is not created; saying it here
    // keeps the refusal in the same shape as the other ones (exit 2, nothing
    // written) instead of a failure halfway through a run.
    //
    // Only the live terminals: a finished one frees its name, and asking for them
    // only to filter them out was a row each — `terminal.list` without `all` is
    // already the whole core, live, every space.
    let terminals = core_terminals(core, false)?;
    if newterm::taken_names(&terminals).contains(name) {
        return Err(SpaceError::Refused(format!(
            "a live terminal is already called `{name}`"
        )));
    }

    let params = newterm::run_params(tab.space.as_deref(), tab.cwd.as_deref(), Some(name));
    let created = match core.call("terminal.run", params) {
        Ok(created) => created,
        // The core checks the name again when the run arrives, so a name another
        // client took since the listing is its refusal to make — the same refusal
        // as above, and the same exit 2. Reporting it as a failure would say "the
        // core did not answer" about a core that answered perfectly well.
        Err(err) if is_name_taken(&err) => {
            return Err(SpaceError::Refused(format!(
                "a live terminal is already called `{name}`"
            )))
        }
        Err(err) => return Err(err),
    };
    let address = created
        .get("address")
        .and_then(Value::as_str)
        .unwrap_or_default();

    Ok(match address.is_empty() {
        true => format!("created {name}"),
        false => format!("created {address} ({name})"),
    })
}

/// Whether the core's answer is the name being taken.
///
/// Matched on the rule the core states, not on "some error": a broken pipe or an
/// unknown space is a failure, and turning those into refusals would tell a script
/// to change its argument when the core is what broke.
fn is_name_taken(err: &SpaceError) -> bool {
    err.message().contains("name_taken")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::types::Terminal;
    use serde_json::json;
    use std::cell::RefCell;

    /// A core that records what it was asked, so a refusal can be proven not to
    /// have created anything.
    struct FakeCore {
        terminals: Vec<Terminal>,
        calls: RefCell<Vec<(String, Value)>>,
        /// The answer `terminal.run` gives when the core is told to refuse it.
        run_refusal: Option<String>,
    }

    impl FakeCore {
        fn with(terminals: &[&str]) -> Self {
            Self {
                terminals: terminals
                    .iter()
                    .map(|json| serde_json::from_str(json).expect("valid terminal json"))
                    .collect(),
                calls: RefCell::new(Vec::new()),
                run_refusal: None,
            }
        }

        /// A core that answers the listing and then refuses the run, like one whose
        /// name was taken by another client in between.
        fn refusing_run(terminals: &[&str], message: &str) -> Self {
            Self {
                run_refusal: Some(message.to_string()),
                ..Self::with(terminals)
            }
        }

        fn methods(&self) -> Vec<String> {
            self.calls
                .borrow()
                .iter()
                .map(|(method, _)| method.clone())
                .collect()
        }

        fn run_params(&self) -> Value {
            self.calls
                .borrow()
                .iter()
                .find(|(method, _)| method == "terminal.run")
                .map(|(_, params)| params.clone())
                .expect("terminal.run was sent")
        }
    }

    impl Core for FakeCore {
        fn call(&mut self, method: &str, params: Value) -> Result<Value, SpaceError> {
            self.calls
                .borrow_mut()
                .push((method.to_string(), params.clone()));
            match method {
                "terminal.list" => Ok(json!({ "terminals": self.terminals })),
                "terminal.run" => match self.run_refusal.as_deref() {
                    Some(message) => Err(SpaceError::Failed(message.to_string())),
                    None => Ok(json!({ "address": "t42" })),
                },
                other => Err(SpaceError::Failed(format!("unexpected {other}"))),
            }
        }
    }

    fn new_tab(name: &str) -> NewTab {
        NewTab {
            name: name.to_string(),
            space: Some("demo".to_string()),
            cwd: Some("C:\\dev\\demo-260".to_string()),
        }
    }

    /// A name belongs to the whole core, not to the space this tab goes into, so the
    /// listing is every live terminal the core holds — every space, one row each.
    ///
    /// `all` is deliberately absent: it only adds the finished terminals, whose
    /// names are free again, which is exactly what `a_finished_terminal_frees_its_name`
    /// proves. Asking for them to then drop them was the contradiction between the
    /// two tests.
    #[test]
    fn the_name_check_lists_the_cores_live_terminals() {
        let mut core = FakeCore::with(&[]);

        let _ = create(&mut core, &new_tab("demo-w"));

        let listed = core
            .calls
            .borrow()
            .iter()
            .find(|(method, _)| method == "terminal.list")
            .map(|(_, params)| params.clone())
            .expect("the name check lists the terminals");

        assert_eq!(
            listed,
            json!({}),
            "the whole core, live terminals only"
        );
    }

    /// The core checks the name again when the run arrives, so a name another client
    /// took since the listing is a refusal (exit 2), not a failure (exit 1): a script
    /// that raced another one is told to pick a different name, not that the core
    /// broke.
    #[test]
    fn a_name_taken_when_the_run_arrives_is_a_refusal_not_a_failure() {
        let mut core = FakeCore::refusing_run(
            &[],
            "name_taken: a live terminal is already called `demo-w`",
        );

        let err = create(&mut core, &new_tab("demo-w")).expect_err("refused");

        assert_eq!(err.exit_code(), 2);
        assert_eq!(err.message(), "a live terminal is already called `demo-w`");
    }

    /// Any other answer from the run stays a failure: the exit code is what tells a
    /// script whether to change its argument or wait for the core.
    #[test]
    fn a_run_that_failed_for_another_reason_is_still_a_failure() {
        let mut core = FakeCore::refusing_run(&[], "core_unavailable: the pipe closed");

        let err = create(&mut core, &new_tab("demo-w")).expect_err("failed");

        assert_eq!(err.exit_code(), 1);
        assert_eq!(err.message(), "core_unavailable: the pipe closed");
    }

    /// A script names the worker once, and both the core and the strip know it.
    #[test]
    fn a_created_tab_carries_the_name_and_the_label_the_strip_reads() {
        let mut core = FakeCore::with(&[]);

        let done = create(&mut core, &new_tab("demo-w")).expect("created");

        assert_eq!(done, "created t42 (demo-w)");
        assert_eq!(core.methods(), vec!["terminal.list", "terminal.run"]);
        assert_eq!(
            core.run_params(),
            json!({
                "name": "demo-w",
                "labels": { "herdr.tab": "demo-w", "herdr.space": "demo" },
                "cwd": "C:\\dev\\demo-260",
                "keep": true
            })
        );
    }

    #[test]
    fn a_name_a_live_terminal_holds_is_refused_before_anything_is_created() {
        let mut core = FakeCore::with(&[
            r#"{"address": "t1", "state": "live", "name": "demo-w"}"#,
        ]);

        let err = create(&mut core, &new_tab("demo-w")).expect_err("refused");

        assert_eq!(err.exit_code(), 2);
        assert_eq!(err.message(), "a live terminal is already called `demo-w`");
        assert_eq!(
            core.methods(),
            vec!["terminal.list"],
            "nothing was created"
        );
    }

    /// A finished terminal frees its name: the core keeps names unique among live
    /// ones only, so a restarted worker can take the same name back.
    ///
    /// The listing already excludes them, so this is the rule holding even if one
    /// arrives: [`newterm::taken_names`] drops it, which is why the request never has
    /// to ask for finished terminals in the first place.
    #[test]
    fn a_finished_terminal_frees_its_name() {
        let mut core = FakeCore::with(&[
            r#"{"address": "t1", "state": "finished", "name": "demo-w"}"#,
        ]);

        assert_eq!(
            create(&mut core, &new_tab("demo-w")).expect("created"),
            "created t42 (demo-w)"
        );
    }

    #[test]
    fn a_padded_name_is_refused_instead_of_trimmed() {
        let mut core = FakeCore::with(&[]);

        let err = create(&mut core, &new_tab(" demo-w ")).expect_err("refused");

        assert_eq!(err.exit_code(), 2);
        assert_eq!(
            err.message(),
            "` demo-w ` is not a tab name: 1-32 of a-z 0-9 - _"
        );
        assert!(core.methods().is_empty(), "the core was never asked");
    }

    /// A refusal does not need the core to be up: the rule is checked first, so
    /// the exit code does not turn into "the core is not answering".
    #[test]
    fn a_refused_name_does_not_wait_for_the_core() {
        let err = run(&new_tab("Demo W"), r"\.\pipe\hc-tabs-no-such-core")
            .expect_err("refused");

        assert_eq!(err.exit_code(), 2);
        assert_eq!(
            err.message(),
            "`Demo W` is not a tab name: 1-32 of a-z 0-9 - _"
        );
    }

    #[test]
    fn a_title_the_core_would_refuse_never_reaches_it() {
        let mut core = FakeCore::with(&[]);

        let err = create(&mut core, &new_tab("Demo W")).expect_err("refused");

        assert_eq!(err.exit_code(), 2);
        assert_eq!(
            err.message(),
            "`Demo W` is not a tab name: 1-32 of a-z 0-9 - _"
        );
        assert!(core.methods().is_empty(), "the core was never asked");
    }

    #[test]
    fn a_new_command_reads_the_name_the_space_and_the_directory() {
        let parsed = parse(&[
            "--name".to_string(),
            "demo-w".to_string(),
            "--space".to_string(),
            "demo".to_string(),
            "--cwd".to_string(),
            "C:\\dev\\demo-260".to_string(),
        ]);

        assert_eq!(
            parsed,
            Ok(NewTab {
                name: "demo-w".to_string(),
                space: Some("demo".to_string()),
                cwd: Some("C:\\dev\\demo-260".to_string()),
            })
        );
    }

    #[test]
    fn a_new_command_without_a_name_says_so() {
        assert_eq!(
            parse(&["--cwd".to_string(), "C:\\dev".to_string()]),
            Err("new needs a name: new --name <slug>".to_string())
        );
        assert_eq!(
            parse(&["--name".to_string()]),
            Err("--name needs a value".to_string())
        );
        assert_eq!(
            parse(&["--nmae".to_string(), "x".to_string()]),
            Err("unknown new option: --nmae".to_string())
        );
    }
}
