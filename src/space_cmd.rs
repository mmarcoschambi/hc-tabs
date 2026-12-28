//! `hc-tabs space ...` and `hc-tabs ls`: renaming, removing and listing a space
//! without opening a window.
//!
//! The core has no space of its own. A space is the label `herdr.space` on every
//! terminal plus one entry in the `herdr-app` document the herdr app reads, so an
//! edit to a space is a label rewrite plus a reconciliation of that document. Both
//! live here, in this order, because the order is what makes the edit correct:
//! validate against the labels and the document, rewrite the labels, then publish the
//! document so the entry follows its terminals instead of being deleted as "gone"
//! and rebuilt with a fresh id and a cwd for a folder.
//!
//! It runs headless on purpose: the picker is where a space is chosen, and it has to
//! be able to rename or remove one while no window of this client is open, and an
//! agent has to be able to list the tabs of its own space while one is.
//!
//! Every rule below is a function of [`Core`], so a fake core can prove the order of
//! the requests without a real one.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::close::{self, CloseStep, SPACE_LABEL};
use crate::program;
use crate::protocol::rpc::{perform_handshake, send_framed_rpc};
use crate::protocol::types::{JsonRpcResponse, Terminal};
use crate::spaces_doc::{self, Rename, RenameError, DOC_NAME};
use crate::transport::win_pipe::{connect, PipeReader, PipeWriter};

/// How long each part of a command may take.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// How long a removal waits for the core to report a killed terminal finished.
    /// Past it the space is out of the document anyway: every terminal lost its label
    /// before the kill.
    pub remove_wait: Duration,
    /// How often that wait asks the core.
    pub remove_poll: Duration,
    /// How long one request may take before the command gives up on the core. A read
    /// on the pipe has no deadline of its own, so the answer waits here instead.
    pub call: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            remove_wait: Duration::from_secs(3),
            remove_poll: Duration::from_millis(50),
            call: Duration::from_secs(10),
        }
    }
}

/// Attempts at `doc.get` → merge → `doc.set`. The app writes the same document, so a
/// version can be lost between reading it and writing it back.
const PUBLISH_ATTEMPTS: usize = 3;

/// What `hc-tabs space ...` asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Rename { from: String, to: String },
    Remove { name: String },
    /// The tabs of one space, or of the space the caller is in.
    List { space: Option<String> },
}

/// What follows `space` on the command line.
pub fn parse(args: &[String]) -> Result<Command, String> {
    match args.split_first() {
        Some((verb, rest)) if verb == "rename" => match rest {
            [from, to] => Ok(Command::Rename {
                from: from.clone(),
                to: to.clone(),
            }),
            _ => Err("space rename takes two names: space rename <from> <to>".to_string()),
        },
        Some((verb, rest)) if verb == "rm" || verb == "remove" => match rest {
            [name] => Ok(Command::Remove { name: name.clone() }),
            _ => Err("space rm takes one name: space rm <name>".to_string()),
        },
        Some((verb, _)) => Err(format!("unknown space command: {verb}")),
        None => Err("space needs rename <from> <to> or rm <name>".to_string()),
    }
}

/// What follows `hc-tabs ls`: an optional space to list.
///
/// `None` means "the space the calling terminal is in", which the core answers:
/// an agent inside a tab names no space and still gets its own, so a space keeps
/// meaning something for an agent that never learned where it is.
pub fn parse_list(args: &[String]) -> Result<Option<String>, String> {
    match args {
        [] => Ok(None),
        [flag, name] if flag == "--space" => Ok(Some(name.clone())),
        _ => Err("ls takes an optional space: ls [--space <name>]".to_string()),
    }
}

/// Why a space edit did not happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpaceError {
    /// Nothing was written: the name, or the space it points at, cannot be used.
    Refused(String),
    /// The pipe, the core or the document failed part way through.
    Failed(String),
}

impl SpaceError {
    /// 2 for a refusal, 1 for a failure, so a script can tell "you asked for
    /// something impossible" from "the core did not answer".
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Refused(_) => 2,
            Self::Failed(_) => 1,
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Refused(message) | Self::Failed(message) => message,
        }
    }

    /// The core answering that the terminal is not there, which is what a terminal
    /// another client removed says.
    fn is_not_found(&self) -> bool {
        self.message().contains("not_found")
    }
}

/// The core as the commands outside a window need it: one method, one answer.
///
/// Shared with `new_cmd`: both are the same client, without the UI.
pub(crate) trait Core {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, SpaceError>;

    /// The same call, with a deadline of its own, for a wait that is already bounded:
    /// without it a slow answer would stretch the wait past the time it promised.
    fn call_within(
        &mut self,
        method: &str,
        params: Value,
        _within: Duration,
    ) -> Result<Value, SpaceError> {
        self.call(method, params)
    }
}

enum Request {
    Call {
        method: String,
        params: Value,
        reply: mpsc::Sender<Result<Value, SpaceError>>,
    },
}

/// A pipe to the core, driven from its own thread.
///
/// A read on the pipe has no deadline: the overlapped read waits until the core
/// answers, so a core that accepts the pipe and then stops talking would hang the
/// command forever. The requests are queued to a thread that owns the pipe, and the
/// command waits for each answer with a deadline it controls.
pub(crate) struct Session {
    requests: mpsc::Sender<Request>,
    call_timeout: Duration,
}

impl Session {
    pub(crate) fn open(pipe_path: &str, call_timeout: Duration) -> Result<Self, SpaceError> {
        // The thread owns everything it touches: a borrowed path would outlive the
        // scope that opened it.
        let pipe_path = pipe_path.to_string();
        let (requests, queue) = mpsc::channel::<Request>();
        let (ready, opened) = mpsc::channel::<Result<(), SpaceError>>();
        thread::spawn(move || {
            let (mut reader, mut writer) = match connect(&pipe_path, true) {
                Ok(pair) => pair,
                Err(err) => {
                    let _ = ready.send(Err(SpaceError::Failed(format!(
                        "the core is not answering: {err}"
                    ))));
                    return;
                }
            };
            if let Err(err) = perform_handshake(&mut reader, &mut writer) {
                let _ = ready.send(Err(SpaceError::Failed(format!(
                    "the core refused the handshake: {err}"
                ))));
                return;
            }
            let _ = ready.send(Ok(()));

            let mut next_id = 0u64;
            for request in queue {
                let Request::Call {
                    method,
                    params,
                    reply,
                } = request;
                next_id += 1;
                let answer = asked(&mut reader, &mut writer, next_id, &method, params);
                let _ = reply.send(answer);
            }
        });

        match opened.recv_timeout(call_timeout) {
            Ok(Ok(())) => Ok(Self {
                requests,
                call_timeout,
            }),
            Ok(Err(err)) => Err(err),
            Err(_) => Err(SpaceError::Failed(
                "the core did not answer in time".to_string(),
            )),
        }
    }
}

impl Session {
    fn ask(
        &mut self,
        method: &str,
        params: Value,
        within: Option<Duration>,
    ) -> Result<Value, SpaceError> {
        let (reply, answer) = mpsc::channel();
        let sent = self.requests.send(Request::Call {
            method: method.to_string(),
            params,
            reply,
        });
        if sent.is_err() {
            return Err(SpaceError::Failed(
                "the connection to the core is gone".to_string(),
            ));
        }
        let timeout = within.unwrap_or(self.call_timeout);
        match answer.recv_timeout(timeout) {
            Ok(result) => result,
            Err(_) => Err(SpaceError::Failed(format!(
                "{method}: the core did not answer in time"
            ))),
        }
    }
}

impl Core for Session {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, SpaceError> {
        self.ask(method, params, None)
    }

    fn call_within(
        &mut self,
        method: &str,
        params: Value,
        within: Duration,
    ) -> Result<Value, SpaceError> {
        self.ask(method, params, Some(within))
    }
}

/// One request, one answer: other channels and other ids are not this call's.
fn asked(
    reader: &mut PipeReader,
    writer: &mut PipeWriter,
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, SpaceError> {
    send_framed_rpc(writer, id, method, params)
        .map_err(|err| SpaceError::Failed(format!("{method}: {err}")))?;
    loop {
        let frame = reader
            .read_frame()
            .map_err(|err| SpaceError::Failed(format!("{method}: the pipe closed: {err}")))?;
        if frame.channel != 0 {
            continue;
        }
        let Ok(response) = serde_json::from_slice::<JsonRpcResponse<Value>>(&frame.payload) else {
            continue;
        };
        if response.id != Some(id) {
            continue;
        }
        if let Some(err) = response.error {
            return Err(SpaceError::Failed(format!(
                "{method}: {} ({})",
                err.message, err.code
            )));
        }
        return Ok(response.result.unwrap_or(Value::Null));
    }
}

/// Run the command and return the line to print, or `None` when there is nothing
/// to say: a listing of a space with no tabs prints nothing at all, not a blank
/// line. The decision lives here, not in the caller, so it can be proved without
/// a terminal.
pub fn run(command: &Command, pipe_path: &str) -> Result<Option<String>, SpaceError> {
    let limits = Limits::default();
    let mut session = Session::open(pipe_path, limits.call)?;
    edit(&mut session, command, limits)
}

fn edit<C: Core>(
    core: &mut C,
    command: &Command,
    limits: Limits,
) -> Result<Option<String>, SpaceError> {
    match command {
        Command::Rename { from, to } => Ok(Some(rename(core, from, to)?)),
        Command::Remove { name } => Ok(Some(remove(core, name, limits)?)),
        Command::List { space } => list_lines(core, space.as_deref()),
    }
}

fn rename<C: Core>(core: &mut C, from: &str, to: &str) -> Result<String, SpaceError> {
    let mut terminals = core_terminals(core, true)?;
    let (current, _) = document(core)?;
    let rename = Rename {
        from: from.trim().to_string(),
        to: to.trim().to_string(),
    };

    // Read only until here: a refused rename has written nothing at all.
    if let Some(refusal) = spaces_doc::rename_conflict(&current, &terminals, &rename) {
        return Err(SpaceError::Refused(refusal.message()));
    }

    let moving: Vec<String> = terminals
        .iter()
        .filter(|term| in_space(term, &rename.from))
        .map(|term| term.address.clone())
        .collect();

    // From here on something is written, so every way out has to put it back: half a
    // rename is a space split in two, and the document would follow the wrong half.
    if !label_all(core, &mut terminals, &moving, &rename.to) {
        return Err(SpaceError::Failed(if label_all(core, &mut terminals, &moving, &rename.from) {
            "the labels could not all be rewritten, so the space was left as it was".to_string()
        } else {
            "the labels could not all be rewritten nor put back".to_string()
        }));
    }

    match publish(core, &terminals, Some(&rename)) {
        Ok(()) => Ok(format!(
            "renamed space {} -> {} ({} tab(s))",
            rename.from,
            rename.to,
            moving.len()
        )),
        // Another client named `to` between the check and the write, or the document
        // kept moving under the write. Either way the labels go back, so a refusal
        // really changed nothing: left at `to`, the next publish would drop the `from`
        // entry and rebuild the space with a fresh id and a cwd for a folder.
        Err(failure) => {
            if !label_all(core, &mut terminals, &moving, &rename.from) {
                return Err(SpaceError::Failed(format!(
                    "{}; the labels could not all be put back",
                    failure.message()
                )));
            }
            Err(failure)
        }
    }
}

fn remove<C: Core>(core: &mut C, name: &str, limits: Limits) -> Result<String, SpaceError> {
    let name = name.trim();
    let closing: Vec<Terminal> = core_terminals(core, true)?.into_iter().filter(|term| in_space(term, name)).collect();
    if closing.is_empty() {
        return Err(SpaceError::Refused(
            RenameError::Missing(name.to_string()).message(),
        ));
    }

    let mut waiting: Vec<String> = Vec::new();
    for term in &closing {
        for step in close::close_steps(term) {
            match step {
                // Out of the space first: even if the kill never lands, a restart
                // cannot rebuild a tab that no longer belongs to a space.
                CloseStep::DetachSpace { terminal } => set_label(core, &terminal, "")?,
                // A terminal that is already gone answers `not_found`, which is the
                // outcome we wanted; the document is reconciled below either way.
                CloseStep::Remove { terminal } => {
                    let _ = core.call("terminal.rm", json!({ "terminal": terminal }));
                }
                // The core ends a program asynchronously and `terminal.rm` refuses a
                // live terminal, so the removal waits for the finish below.
                CloseStep::Kill { terminal } => {
                    core.call("terminal.kill", json!({ "terminal": terminal }))?;
                    waiting.push(terminal);
                }
            }
        }
    }

    wait_for_finish(core, waiting, limits);

    // Reconciled from what is left, not from a list that still believes those
    // terminals are there: that is what takes the space out of the document.
    let after = core_terminals(core, true)?;
    publish(core, &after, None)?;
    Ok(format!("removed space {name} ({} tab(s))", closing.len()))
}

/// Drop the terminals the core reported finished, until they all are or the wait
/// runs out.
///
/// Whatever survives the wait is out of the document already — it lost its label
/// before the kill — and is left to the core: a program that ignores the hangup ends
/// when it ends, and it belongs to no space either way.
fn wait_for_finish<C: Core>(core: &mut C, mut waiting: Vec<String>, limits: Limits) {
    let deadline = Instant::now() + limits.remove_wait;
    while !waiting.is_empty() && Instant::now() < deadline {
        let mut still: Vec<String> = Vec::new();
        for address in waiting.drain(..) {
            // Never longer than what is left of the wait: a core that answers slowly
            // would otherwise stretch "three seconds" by a full call per tab.
            let left = deadline
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1));
            match core.call_within("terminal.get", json!({ "terminal": address }), left) {
                Ok(value) => match serde_json::from_value::<Terminal>(value) {
                    Ok(term) if term.state == "finished" => {
                        let _ = core.call("terminal.rm", json!({ "terminal": address }));
                    }
                    // Still running: the removal keeps waiting for it.
                    Ok(_) => still.push(address),
                    // An answer that is not a terminal tells us nothing about it.
                    Err(_) => still.push(address),
                },
                // Gone already: another client removed it while we waited.
                Err(err) if err.is_not_found() => {}
                // Any other failure is not a finish: dropping it here would leave the
                // terminal behind without a removal ever being sent.
                Err(_) => still.push(address),
            }
        }
        waiting = still;
        if !waiting.is_empty() {
            thread::sleep(limits.remove_poll);
        }
    }
}

/// Write the reconciled document, retrying against the version the app may have
/// moved under us.
fn publish<C: Core>(
    core: &mut C,
    terminals: &[Terminal],
    rename: Option<&Rename>,
) -> Result<(), SpaceError> {
    let mut last = String::new();
    for _ in 0..PUBLISH_ATTEMPTS {
        let (current, version) = document(core)?;
        let (merged, refusal) = spaces_doc::merge(&current, terminals, rename);
        if let Some(refusal) = refusal {
            return Err(SpaceError::Refused(refusal.message()));
        }
        if merged == current {
            return Ok(());
        }
        match core.call(
            "doc.set",
            json!({ "name": DOC_NAME, "version": version, "value": merged }),
        ) {
            Ok(_) => return Ok(()),
            // Somebody wrote the document between the read and the write: read it
            // again and merge onto what they left, which may hold tabs of theirs.
            Err(err) => last = err.message().to_string(),
        }
    }
    Err(SpaceError::Failed(format!(
        "the document kept changing under the write: {last}"
    )))
}

/// The terminals the core knows, from the one envelope every listing reads.
///
/// `all` brings the finished ones too: a space edit has to move or remove the tabs a
/// core restart left `finished`, while a listing is about what runs now. The
/// parameter is left out rather than sent as `false`, so the request stays the one
/// the core already answered.
pub(crate) fn core_terminals<C: Core>(core: &mut C, all: bool) -> Result<Vec<Terminal>, SpaceError> {
    #[derive(serde::Deserialize)]
    struct List {
        #[serde(default)]
        terminals: Vec<Terminal>,
    }
    let params = match all {
        true => json!({ "all": true }),
        false => json!({}),
    };
    let list: List = typed(core, "terminal.list", params)?;
    Ok(list.terminals)
}

/// The tabs of one space, one per line, in the order the strip draws them.
///
/// `space` is what was asked for; `None` takes the `herdr.space` label of the
/// terminal this process runs in, so an agent inside a tab gets its own space
/// without naming it, and a process outside any terminal lists them all.
fn list_lines<C: Core>(core: &mut C, space: Option<&str>) -> Result<Option<String>, SpaceError> {
    let caller = std::env::var("HC_TERMINAL_ID").ok();
    list_lines_for(core, space, caller.as_deref())
}

fn list_lines_for<C: Core>(
    core: &mut C,
    space: Option<&str>,
    caller: Option<&str>,
) -> Result<Option<String>, SpaceError> {
    // A `--space` that is only blanks is a request nobody can answer: taking it as
    // "no space" listed every space instead, which reads as the caller's own tabs
    // when it is really everybody's.
    let space = match space {
        Some(given) => Some(asked_space(given)?),
        None => None,
    };
    let mut terminals = core_terminals(core, false)?;
    let space = match space {
        Some(space) => Some(space),
        None => caller_space(core, &terminals, caller)?,
    };
    if let Some(space) = space.as_deref() {
        terminals.retain(|term| in_space(term, space));
    }
    crate::tabstrip::sort_by_order(&mut terminals);
    let lines = terminals.iter().map(line).collect::<Vec<_>>().join("\n");
    Ok((!lines.is_empty()).then_some(lines))
}

/// The space `--space` asks for, or the refusal that says why it cannot be one.
fn asked_space(given: &str) -> Result<String, SpaceError> {
    let space = given.trim();
    if space.is_empty() {
        return Err(SpaceError::Refused(
            "`--space` cannot be blank: name the space, or leave the flag out".to_string(),
        ));
    }
    Ok(space.to_string())
}

/// The space of the terminal this process runs in, when the core still knows it.
///
/// A caller the core does not know, or one without a space, resolves to `None`,
/// which lists every terminal instead of inventing a space. A core that failed to
/// answer is different: the caller's space is unknown then, not absent, so the
/// failure is reported instead of being turned into "list everybody's tabs".
fn caller_space<C: Core>(
    core: &mut C,
    terminals: &[Terminal],
    caller: Option<&str>,
) -> Result<Option<String>, SpaceError> {
    let caller = match caller.map(str::trim).filter(|caller| !caller.is_empty()) {
        Some(caller) => caller,
        None => return Ok(None),
    };
    // The listing already described the caller, so the round trip is only for a
    // terminal it left out: a caller the core keeps finished, or one it lost.
    let terminal = match terminals.iter().find(|term| term.address == caller) {
        Some(terminal) => terminal.clone(),
        None => match typed::<C, Terminal>(core, "terminal.get", json!({ "terminal": caller })) {
            Ok(terminal) => terminal,
            // The core answered that it is not there: there is no space to list, so
            // nothing is invented.
            Err(err) if err.is_not_found() => return Ok(None),
            Err(err) => return Err(err),
        },
    };
    Ok(terminal
        .labels
        .get(SPACE_LABEL)
        .map(|space| space.trim().to_string())
        .filter(|space| !space.is_empty()))
}

/// `address  name  program`.
///
/// The name is the one `hc send` accepts (`-` when the tab was born unnamed) and
/// the program is what runs now, never a `herdr.agent` label an ended agent left
/// behind: that label is what made a parked shell pass for a live agent.
fn line(term: &Terminal) -> String {
    let name = term
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("-");
    format!("{}  {}  {}", term.address, name, program_of(term))
}

/// The program running in the tab right now, without its folder or its `.exe`.
fn program_of(term: &Terminal) -> String {
    let Some(foreground) = term.foreground.as_ref() else {
        return "-".to_string();
    };
    if foreground.name.is_empty() {
        return "-".to_string();
    }
    program::key(&foreground.name)
}

/// The `herdr-app` document and the version a write has to still match.
fn document<C: Core>(core: &mut C) -> Result<(Value, u64), SpaceError> {
    #[derive(serde::Deserialize)]
    struct Doc {
        #[serde(default)]
        value: Value,
        #[serde(default)]
        version: u64,
    }
    let doc: Doc = typed(core, "doc.get", json!({ "name": DOC_NAME }))?;
    Ok((doc.value, doc.version))
}

fn typed<C: Core, T: DeserializeOwned>(
    core: &mut C,
    method: &str,
    params: Value,
) -> Result<T, SpaceError> {
    let value = core.call(method, params)?;
    serde_json::from_value(value).map_err(|err| SpaceError::Failed(format!("{method}: {err}")))
}

/// Write `space` on every address, keeping the cached terminals in step with what
/// the core accepted, and report whether all of them landed.
///
/// It never stops at the first failure: a rollback needs to know which labels it has
/// to put back, and stopping early would leave the rest on the new name.
fn label_all<C: Core>(
    core: &mut C,
    terminals: &mut [Terminal],
    addresses: &[String],
    space: &str,
) -> bool {
    let mut all = true;
    for address in addresses {
        if set_label(core, address, space).is_err() {
            all = false;
            continue;
        }
        if let Some(term) = terminals.iter_mut().find(|term| &term.address == address) {
            if space.is_empty() {
                term.labels.remove(SPACE_LABEL);
            } else {
                term.labels.insert(SPACE_LABEL.to_string(), space.to_string());
            }
        }
    }
    all
}

fn set_label<C: Core>(core: &mut C, terminal: &str, value: &str) -> Result<(), SpaceError> {
    let mut labels = serde_json::Map::new();
    labels.insert(SPACE_LABEL.to_string(), json!(value));
    core.call(
        "terminal.label",
        json!({ "terminal": terminal, "labels": labels }),
    )?;
    Ok(())
}

/// Whether this terminal is in `space`.
///
/// The label is trimmed, like everywhere else that reads it: a stored `" A "` is the
/// space `A`, and matching it raw would relabel nothing and still report success.
fn in_space(term: &Terminal, space: &str) -> bool {
    term.labels
        .get(SPACE_LABEL)
        .map(|label| label.trim())
        == Some(space.trim())
        && !space.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn the_two_verbs_take_the_names_they_need() {
        assert_eq!(
            parse(&args(&["rename", "demo-bloqueo", "demo"])),
            Ok(Command::Rename {
                from: "demo-bloqueo".to_string(),
                to: "demo".to_string()
            })
        );
        assert_eq!(
            parse(&args(&["rm", "demo-bloqueo"])),
            Ok(Command::Remove {
                name: "demo-bloqueo".to_string()
            })
        );
        assert_eq!(
            parse(&args(&["remove", "demo"])),
            Ok(Command::Remove {
                name: "demo".to_string()
            })
        );
    }

    #[test]
    fn a_missing_or_unknown_verb_is_reported_and_names_what_it_wanted() {
        for (given, expected) in [
            (vec![], "rename <from> <to>"),
            (vec!["rename", "solo"], "rename <from> <to>"),
            (vec!["rename", "a", "b", "c"], "rename <from> <to>"),
            (vec!["rm"], "rm <name>"),
            (vec!["rm", "a", "b"], "rm <name>"),
            (vec!["duplicate", "a"], "unknown space command: duplicate"),
        ] {
            let message = parse(&args(&given)).expect_err("refused");
            assert!(
                message.contains(expected),
                "{given:?} said {message:?}, expected {expected:?}"
            );
        }
    }

    /// A refusal is the user's typo, a failure is the core: a script has to be able
    /// to tell them apart without parsing the message.
    #[test]
    fn a_refusal_and_a_failure_leave_by_different_codes() {
        assert_eq!(SpaceError::Refused("x".to_string()).exit_code(), 2);
        assert_eq!(SpaceError::Failed("x".to_string()).exit_code(), 1);
        assert_eq!(SpaceError::Refused("taken".to_string()).message(), "taken");
        assert_eq!(
            SpaceError::Failed("pipe closed".to_string()).message(),
            "pipe closed"
        );
    }

    // ---------------------------------------------------------------- fake core

    fn term(address: &str, space: &str, state: &str) -> Terminal {
        serde_json::from_value(json!({
            "address": address,
            "state": state,
            "labels": { "herdr.space": space },
            "cwd": "C:/dev/hc-tabs",
        }))
        .expect("terminal json")
    }

    fn space_entry(id: &str, name: &str, folder: &str) -> Value {
        json!({"id": id, "name": name, "folder": folder, "tabs": []})
    }

    /// A core that answers like the real one and remembers the order it was asked.
    #[derive(Default)]
    struct FakeCore {
        terminals: Vec<Terminal>,
        doc: Value,
        version: u64,
        calls: Vec<String>,
        /// `doc.set` attempts that lose a version race to another writer.
        races: usize,
        /// A space another client names on the first `doc.set`, which is the race a
        /// validation cannot see.
        appears_late: Option<String>,
        /// Terminals that ignore the kill and stay live.
        stubborn: Vec<String>,
        /// Terminals another client removes right after the kill, so asking about
        /// them answers `not_found`.
        vanishes: Vec<String>,
        /// Which `terminal.label` calls fail, counting from one: a forward write and
        /// the rollback that follows it are different calls.
        label_fails_at: Vec<usize>,
        /// How many `terminal.label` calls have been made.
        label_calls: usize,
        /// `terminal.get` failing with something other than `not_found`.
        blind: bool,
        /// Every `terminal.get` failing like a broken pipe, whoever is asked about.
        get_broken: bool,
    }

    impl FakeCore {
        fn with(terminals: Vec<Terminal>, doc: Value) -> Self {
            Self {
                terminals,
                doc,
                ..Self::default()
            }
        }

        fn methods(&self) -> Vec<&str> {
            self.calls
                .iter()
                .map(|call| call.split(' ').next().unwrap_or(""))
                .collect()
        }

        fn labels_of(&self, address: &str) -> HashMap<String, String> {
            self.terminals
                .iter()
                .find(|term| term.address == address)
                .map(|term| term.labels.clone())
                .unwrap_or_default()
        }

        fn asked_about(&self, address: &str) -> usize {
            let needle = format!("\"terminal\":\"{address}\"");
            self.calls
                .iter()
                .filter(|call| call.starts_with("terminal.get ") && call.contains(&needle))
                .count()
        }

        fn names(&self) -> Vec<String> {
            self.doc["spaces"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|space| space["name"].as_str().unwrap_or("").to_string())
                .collect()
        }
    }

    fn version_race() -> SpaceError {
        SpaceError::Failed("doc.set: version_mismatch (-32000)".to_string())
    }

    impl Core for FakeCore {
        fn call(&mut self, method: &str, params: Value) -> Result<Value, SpaceError> {
            self.calls.push(format!("{method} {params}"));
            match method {
                "terminal.list" => {
                    let include_finished = params
                        .get("all")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let terminals: Vec<Value> = self
                        .terminals
                        .iter()
                        .filter(|term| include_finished || term.state == "live")
                        .map(|term| serde_json::to_value(term).expect("terminal"))
                        .collect();
                    Ok(json!({ "terminals": terminals }))
                }
                "terminal.label" => {
                    self.label_calls += 1;
                    if self.label_fails_at.contains(&self.label_calls) {
                        return Err(SpaceError::Failed(
                            "terminal.label: the core refused (-32000)".to_string(),
                        ));
                    }
                    let address = params["terminal"].as_str().unwrap_or("").to_string();
                    let labels = params["labels"].as_object().cloned().unwrap_or_default();
                    let term = self
                        .terminals
                        .iter_mut()
                        .find(|term| term.address == address)
                        .expect("a label for a known terminal");
                    for (key, value) in labels {
                        let value = value.as_str().unwrap_or("").to_string();
                        if value.is_empty() {
                            term.labels.remove(&key);
                        } else {
                            term.labels.insert(key, value);
                        }
                    }
                    Ok(Value::Null)
                }
                "terminal.get" => {
                    if self.get_broken {
                        return Err(SpaceError::Failed(
                            "terminal.get: the pipe broke (-32000)".to_string(),
                        ));
                    }
                    let address = params["terminal"].as_str().unwrap_or("").to_string();
                    match self.terminals.iter().find(|term| term.address == address) {
                        Some(term) if self.blind && term.state != "finished" => Err(
                            SpaceError::Failed("terminal.get: the pipe broke (-32000)".to_string()),
                        ),
                        Some(term) => Ok(serde_json::to_value(term).expect("terminal")),
                        None => Err(SpaceError::Failed(
                            "terminal.get: not_found (-32000)".to_string(),
                        )),
                    }
                }
                "terminal.kill" => {
                    let address = params["terminal"].as_str().unwrap_or("").to_string();
                    if self.vanishes.contains(&address) {
                        self.terminals.retain(|term| term.address != address);
                        return Ok(Value::Null);
                    }
                    if !self.stubborn.contains(&address) {
                        if let Some(term) = self
                            .terminals
                            .iter_mut()
                            .find(|term| term.address == address)
                        {
                            term.state = "finished".to_string();
                        }
                    }
                    Ok(Value::Null)
                }
                "terminal.rm" => {
                    let address = params["terminal"].as_str().unwrap_or("").to_string();
                    self.terminals.retain(|term| term.address != address);
                    Ok(Value::Null)
                }
                "doc.get" => Ok(json!({ "value": self.doc, "version": self.version })),
                "doc.set" => {
                    if let Some(name) = self.appears_late.take() {
                        let spaces = self.doc["spaces"].as_array_mut().expect("spaces");
                        spaces.push(space_entry("sp-otro", &name, "C:/otro"));
                        self.version += 1;
                        return Err(version_race());
                    }
                    if self.races > 0 {
                        self.races -= 1;
                        // Another writer touched the document: the version moves and
                        // the content stays ours to reconcile again.
                        self.doc["rev"] = json!(self.version + 1);
                        self.version += 1;
                        return Err(version_race());
                    }
                    let version = params["version"].as_u64().unwrap_or(0);
                    if version != self.version {
                        return Err(version_race());
                    }
                    self.doc = params["value"].clone();
                    self.version += 1;
                    Ok(json!({ "version": self.version }))
                }
                other => panic!("the core was asked something unexpected: {other}"),
            }
        }
    }

    fn quick() -> Limits {
        Limits {
            remove_wait: Duration::from_millis(30),
            remove_poll: Duration::from_millis(1),
            call: Duration::from_millis(50),
        }
    }

    // ---------------------------------------------------------------- rename

    /// Nothing may be written before the check passes: a refusal is a no-op.
    #[test]
    fn a_refused_rename_writes_no_label_at_all() {
        let mut core = FakeCore::with(
            vec![term("t1", "demo-bloqueo", "live")],
            json!({"spaces": [
                space_entry("sp1", "demo-bloqueo", "D:/demo"),
                space_entry("sp2", "demo", "C:/dev")
            ]}),
        );

        let refused = edit(
            &mut core,
            &Command::Rename {
                from: "demo-bloqueo".to_string(),
                to: "demo".to_string(),
            },
            quick(),
        );

        assert!(
            matches!(refused, Err(SpaceError::Refused(ref message)) if message.contains("demo")),
            "{refused:?}"
        );
        assert!(
            !core.methods().contains(&"terminal.label"),
            "no label was written: {:?}",
            core.calls
        );
        assert_eq!(core.labels_of("t1")["herdr.space"], "demo-bloqueo");
    }

    /// The race validation cannot see: another client names the target between the
    /// check and the write. The labels go back, so nothing changed.
    #[test]
    fn a_collision_found_at_publish_time_puts_the_labels_back() {
        let mut core = FakeCore::with(
            vec![term("t1", "demo-bloqueo", "live"), term("t2", "demo-bloqueo", "live")],
            json!({"spaces": [space_entry("sp1", "demo-bloqueo", "D:/demo")]}),
        );
        core.appears_late = Some("demo".to_string());

        let refused = edit(
            &mut core,
            &Command::Rename {
                from: "demo-bloqueo".to_string(),
                to: "demo".to_string(),
            },
            quick(),
        );

        assert!(
            matches!(refused, Err(SpaceError::Refused(ref message)) if message.contains("demo")),
            "{refused:?}"
        );
        assert_eq!(core.labels_of("t1")["herdr.space"], "demo-bloqueo");
        assert_eq!(core.labels_of("t2")["herdr.space"], "demo-bloqueo");
        assert!(
            core.names().contains(&"demo-bloqueo".to_string()),
            "the document was left as it was: {doc}",
            doc = core.doc
        );
    }

    /// The app writes the same document: a lost version is read again, not lost.
    #[test]
    fn a_lost_version_is_retried_and_the_rename_lands() {
        let mut core = FakeCore::with(
            vec![term("t1", "demo-bloqueo", "live")],
            json!({"spaces": [space_entry("sp1", "demo-bloqueo", "D:/demo")]}),
        );
        core.races = 2;

        let done = edit(
            &mut core,
            &Command::Rename {
                from: "demo-bloqueo".to_string(),
                to: "demo".to_string(),
            },
            quick(),
        )
        .expect("the rename lands");

        assert_eq!(done.as_deref(), Some("renamed space demo-bloqueo -> demo (1 tab(s))"));
        assert_eq!(core.labels_of("t1")["herdr.space"], "demo");
        assert_eq!(core.names(), ["demo"], "{doc}", doc = core.doc);
        assert_eq!(
            core.doc["spaces"][0]["id"],
            json!("sp1"),
            "the id the app had, not a rebuilt one"
        );
        assert_eq!(core.doc["spaces"][0]["folder"], json!("D:/demo"));
        assert_eq!(
            core.methods().iter().filter(|m| **m == "doc.set").count(),
            3,
            "two versions lost, one write: {:?}",
            core.calls
        );
    }

    /// A label stored with spaces around it is still that space.
    #[test]
    fn a_label_with_spaces_around_it_counts_as_its_space() {
        let mut core = FakeCore::with(
            vec![term("t1", " demo-bloqueo ", "live")],
            json!({"spaces": [space_entry("sp1", "demo-bloqueo", "D:/demo")]}),
        );

        let done = edit(
            &mut core,
            &Command::Rename {
                from: "demo-bloqueo".to_string(),
                to: "demo".to_string(),
            },
            quick(),
        )
        .expect("the rename lands");

        assert_eq!(done.as_deref(), Some("renamed space demo-bloqueo -> demo (1 tab(s))"));
        assert_eq!(core.labels_of("t1")["herdr.space"], "demo");
    }

    // ---------------------------------------------------------------- remove

    /// Out of the space first, then the kill, then the removal the finish allows.
    #[test]
    fn removing_a_space_detaches_it_before_the_kill_and_removes_after_the_finish() {
        let mut core = FakeCore::with(
            vec![term("t1", "demo", "live"), term("t2", "otro", "live")],
            json!({"spaces": [
                space_entry("sp1", "demo", ""),
                space_entry("sp2", "otro", "")
            ]}),
        );

        let done = edit(
            &mut core,
            &Command::Remove {
                name: "demo".to_string(),
            },
            quick(),
        )
        .expect("the space is removed");

        assert_eq!(done.as_deref(), Some("removed space demo (1 tab(s))"));
        let methods = core.methods();
        let order = |needle: &str| methods.iter().position(|m| *m == needle);
        assert!(
            order("terminal.label") < order("terminal.kill"),
            "the tab leaves the space before the kill: {methods:?}"
        );
        assert!(
            order("terminal.kill") < order("terminal.rm"),
            "a live terminal is removed only once it finished: {methods:?}"
        );
        assert_eq!(
            core.names(),
            ["otro"],
            "the space is out of the document: {doc}",
            doc = core.doc
        );
        assert_eq!(
            core.terminals.len(),
            1,
            "only the other space's tab is left: {:?}",
            core.terminals
        );
    }

    /// A program that ignores the kill must not hold the command forever.
    #[test]
    fn the_wait_for_a_finish_is_bounded_and_a_straggler_is_left_alone() {
        let mut core = FakeCore::with(
            vec![term("t1", "demo", "live")],
            json!({"spaces": [space_entry("sp1", "demo", "")]}),
        );
        core.stubborn = vec!["t1".to_string()];

        let done = edit(
            &mut core,
            &Command::Remove {
                name: "demo".to_string(),
            },
            quick(),
        )
        .expect("the space leaves the document anyway");

        assert_eq!(done.as_deref(), Some("removed space demo (1 tab(s))"));
        assert!(
            !core.methods().contains(&"terminal.rm"),
            "nothing is removed while it is still live: {:?}",
            core.calls
        );
        assert!(core.names().is_empty(), "{doc}", doc = core.doc);
        assert!(!core.labels_of("t1").contains_key("herdr.space"));
    }

    /// A failure asking about a terminal is not a finish: it keeps being asked until
    /// the wait ends, instead of being dropped as if it were gone.
    #[test]
    fn a_failure_other_than_not_found_keeps_the_terminal_in_the_wait() {
        let mut core = FakeCore::with(
            vec![term("t1", "demo", "live")],
            json!({"spaces": [space_entry("sp1", "demo", "")]}),
        );
        core.blind = true;
        // It has to stay live for the question to be the thing that fails: a finished
        // terminal answers `finished` and is removed, which is correct.
        core.stubborn = vec!["t1".to_string()];

        edit(
            &mut core,
            &Command::Remove {
                name: "demo".to_string(),
            },
            quick(),
        )
        .expect("the document is published anyway");

        assert!(
            !core.methods().contains(&"terminal.rm"),
            "an unanswered question is not permission to remove: {:?}",
            core.calls
        );
        assert!(
            core.asked_about("t1") > 1,
            "it kept asking instead of dropping it after the first failure: {:?}",
            core.calls
        );
    }

    /// `not_found` is the one answer that means gone: that terminal asked once and is
    /// never removed, while another one still live keeps the wait going.
    #[test]
    fn a_terminal_another_client_removed_is_dropped_from_the_wait() {
        let mut core = FakeCore::with(
            vec![term("t1", "demo", "live"), term("t2", "demo", "live")],
            json!({"spaces": [space_entry("sp1", "demo", "")]}),
        );
        core.vanishes = vec!["t1".to_string()];
        core.stubborn = vec!["t2".to_string()];

        edit(
            &mut core,
            &Command::Remove {
                name: "demo".to_string(),
            },
            quick(),
        )
        .expect("the space leaves the document");

        assert_eq!(
            core.asked_about("t1"),
            1,
            "the core said it was gone, so there is nothing to ask again: {:?}",
            core.calls
        );
        assert!(
            core.asked_about("t2") > 1,
            "the live one keeps being asked: {:?}",
            core.calls
        );
        assert!(
            !core.methods().contains(&"terminal.rm"),
            "nothing is removed while it is still live or already gone: {:?}",
            core.calls
        );
    }

    /// A label that cannot be written undoes the whole rename: the tabs that were
    /// moved go back, and the document is never touched.
    #[test]
    fn a_label_write_that_fails_puts_the_moved_tabs_back() {
        let mut core = FakeCore::with(
            vec![term("t1", "demo-bloqueo", "live"), term("t2", "demo-bloqueo", "live")],
            json!({"spaces": [space_entry("sp1", "demo-bloqueo", "D:/demo")]}),
        );
        core.label_fails_at = vec![1];

        let failed = edit(
            &mut core,
            &Command::Rename {
                from: "demo-bloqueo".to_string(),
                to: "demo".to_string(),
            },
            quick(),
        );

        assert!(
            matches!(failed, Err(SpaceError::Failed(ref message)) if message.contains("left as it was")),
            "{failed:?}"
        );
        assert_eq!(core.labels_of("t1")["herdr.space"], "demo-bloqueo");
        assert_eq!(core.labels_of("t2")["herdr.space"], "demo-bloqueo");
        assert!(
            !core.methods().contains(&"doc.set"),
            "the document was never written: {:?}",
            core.calls
        );
    }

    /// The rollback keeps going after its own failure: the tabs it can put back are
    /// put back, even when another one refuses.
    #[test]
    fn a_rollback_that_fails_does_not_stop_at_the_first_tab() {
        let mut core = FakeCore::with(
            vec![term("t1", "demo-bloqueo", "live"), term("t2", "demo-bloqueo", "live")],
            json!({"spaces": [space_entry("sp1", "demo-bloqueo", "D:/demo")]}),
        );
        // The first call (forward, `t1`) and the third (rollback, `t1`) fail: `t2`
        // takes the new name and then has to go back anyway.
        core.label_fails_at = vec![1, 3];

        let failed = edit(
            &mut core,
            &Command::Rename {
                from: "demo-bloqueo".to_string(),
                to: "demo".to_string(),
            },
            quick(),
        );

        assert!(
            matches!(failed, Err(SpaceError::Failed(ref message)) if message.contains("nor put back")),
            "{failed:?}"
        );
        assert_eq!(
            core.labels_of("t2")["herdr.space"],
            "demo-bloqueo",
            "the tab that could be put back was: {:?}",
            core.calls
        );
        assert!(!core.methods().contains(&"doc.set"), "{:?}", core.calls);
    }

    /// Removing a space that is not there is a refusal, and writes nothing.
    #[test]
    fn removing_a_space_that_is_not_there_is_refused() {
        let mut core = FakeCore::with(vec![term("t1", "otro", "live")], json!({}));

        let refused = edit(
            &mut core,
            &Command::Remove {
                name: "demo".to_string(),
            },
            quick(),
        );

        assert_eq!(
            refused,
            Err(SpaceError::Refused("no space named `demo`".to_string()))
        );
        assert_eq!(core.calls.len(), 1, "one list, nothing else: {:?}", core.calls);
    }

    /// After a core restart, non-`keep` tabs sit in the core as `finished` until
    /// `hc-tabs` opens the space and restores them. `terminal.list` omits them
    /// unless `all: true` is passed, so a rename must ask for all terminals or
    /// those tabs stay stranded on the old space name.
    #[test]
    fn renaming_a_space_moves_finished_tabs_left_by_a_restart() {
        let mut core = FakeCore::with(
            vec![
                term("t1", "demo-bloqueo", "live"),
                term("t2", "demo-bloqueo", "finished"),
                term("t3", "demo-bloqueo", "finished"),
            ],
            json!({"spaces": [space_entry("sp1", "demo-bloqueo", "D:/demo")]}),
        );

        let done = edit(
            &mut core,
            &Command::Rename {
                from: "demo-bloqueo".to_string(),
                to: "demo".to_string(),
            },
            quick(),
        )
        .expect("the rename moves live and finished tabs alike");

        assert_eq!(done.as_deref(), Some("renamed space demo-bloqueo -> demo (3 tab(s))"));
        assert_eq!(core.labels_of("t1")["herdr.space"], "demo");
        assert_eq!(core.labels_of("t2")["herdr.space"], "demo");
        assert_eq!(core.labels_of("t3")["herdr.space"], "demo");
        assert_eq!(
            core.doc["spaces"][0]["tabs"]
                .as_array()
                .map(|tabs| tabs.len()),
            Some(3),
            "finished tabs stay represented in the document: {doc}",
            doc = core.doc
        );
    }

    /// A removal must also detach and drop `finished` terminals left by a restart,
    /// otherwise they survive as hidden entries in the core.
    #[test]
    fn removing_a_space_also_removes_finished_tabs_left_by_a_restart() {
        let mut core = FakeCore::with(
            vec![
                term("t1", "demo", "live"),
                term("t2", "demo", "finished"),
            ],
            json!({"spaces": [space_entry("sp1", "demo", "D:/demo")]}),
        );

        let done = edit(
            &mut core,
            &Command::Remove {
                name: "demo".to_string(),
            },
            quick(),
        )
        .expect("the space is removed");

        assert_eq!(done.as_deref(), Some("removed space demo (2 tab(s))"));
        assert!(
            core.terminals.is_empty(),
            "both live and finished terminals are gone: {:?}",
            core.terminals
        );
        assert!(core.names().is_empty(), "{doc}", doc = core.doc);
    }

    /// A terminal as the core reports it, with only the fields a listing reads.
    fn tab(
        address: &str,
        space: &str,
        name: Option<&str>,
        program: Option<&str>,
        order: &str,
    ) -> Terminal {
        let mut value = json!({
            "address": address,
            "state": "live",
            "labels": { "herdr.space": space, "herdr.order": order },
        });
        if let Some(name) = name {
            value["name"] = json!(name);
        }
        if let Some(program) = program {
            value["foreground"] = json!({
                "argv": [program],
                "cwd": "C:/dev",
                "name": program,
                "pid": 1
            });
        }
        serde_json::from_value(value).expect("terminal json")
    }

    #[test]
    fn a_space_edit_asks_for_finished_tabs_and_a_listing_asks_for_the_live_ones() {
        // One envelope serves both readers, so the flag that separates them has to
        // be pinned: a listing is about what runs now, while a space edit must see
        // the tabs a core restart left `finished`.
        let mut listing = FakeCore::with(
            vec![tab("t11r", "demo", None, Some("node.exe"), "2")],
            json!({ "spaces": [] }),
        );
        let _ = edit(
            &mut listing,
            &Command::List {
                space: Some("demo".to_string()),
            },
            quick(),
        );

        let mut editing = FakeCore::with(
            vec![term("t1", "demo", "live")],
            json!({ "spaces": [space_entry("s1", "demo", "C:/dev")] }),
        );
        let _ = edit(
            &mut editing,
            &Command::Rename {
                from: "demo".to_string(),
                to: "demo-2".to_string(),
            },
            quick(),
        );

        assert!(
            listing
                .calls
                .iter()
                .any(|call| call.starts_with("terminal.list {}")),
            "a listing asks for the live ones: {:?}",
            listing.calls
        );
        assert!(
            editing
                .calls
                .iter()
                .any(|call| call.starts_with("terminal.list {\"all\":true}")),
            "a space edit sees the finished ones too: {:?}",
            editing.calls
        );
    }

    #[test]
    fn ls_takes_an_optional_space_and_nothing_else() {
        assert_eq!(parse_list(&args(&[])), Ok(None));
        assert_eq!(
            parse_list(&args(&["--space", "demo"])),
            Ok(Some("demo".to_string()))
        );
        assert!(parse_list(&args(&["demo"])).is_err(), "a bare name is not a flag");
        assert!(parse_list(&args(&["--space"])).is_err(), "the flag needs a name");
        assert!(
            parse_list(&args(&["--space", "a", "b"])).is_err(),
            "one space at a time"
        );
    }

    #[test]
    fn a_line_names_the_address_the_name_hc_send_takes_and_what_runs() {
        assert_eq!(
            line(&tab("t11w", "demo", None, Some("agy.EXE"), "0")),
            "t11w  -  agy",
            "an unnamed tab shows no name, so the address is what hc send takes"
        );
        assert_eq!(
            line(&tab("t11r", "demo", Some("demo-w"), Some("node.exe"), "1")),
            "t11r  demo-w  node"
        );
        assert_eq!(
            line(&tab("t10b", "momentum-v3", None, None, "0")),
            "t10b  -  -",
            "nothing running has no program to name"
        );
    }

    #[test]
    fn a_label_left_by_an_agent_that_already_ended_does_not_pass_for_one() {
        let mut parked = tab("t10n", "momentum-v3", None, Some("pwsh.exe"), "0");
        parked
            .labels
            .insert("herdr.agent".to_string(), "pi".to_string());

        assert_eq!(
            line(&parked),
            "t10n  -  pwsh",
            "the running program answers, never the label an ended agent left"
        );
    }

    #[test]
    fn ls_lists_only_the_tabs_of_the_space_asked_for_in_strip_order() {
        let mut core = FakeCore::with(
            vec![
                tab("t11y", "demo", None, Some("agy.EXE"), "3"),
                tab("t11r", "demo", None, Some("node.exe"), "2"),
                term("t10b", "momentum-v3", "live"),
            ],
            json!({ "spaces": [] }),
        );

        let listed = list_lines_for(&mut core, Some("demo"), None)
            .expect("the space is listed")
            .expect("the space has tabs");

        assert_eq!(listed, "t11r  -  node\nt11y  -  agy");
        assert_eq!(
            list_lines_for(&mut core, Some("nothing-here"), None),
            Ok(None),
            "a space with no tabs lists nothing"
        );
    }

    #[test]
    fn without_a_space_ls_lists_the_one_the_calling_terminal_is_in() {
        let mut core = FakeCore::with(
            vec![
                tab("t11x", "demo", None, Some("node.exe"), "1"),
                tab("t11r", "demo", None, Some("node.exe"), "2"),
                tab("t10b", "momentum-v3", None, Some("pwsh.exe"), "0"),
            ],
            json!({ "spaces": [] }),
        );

        let listed = list_lines_for(&mut core, None, Some("t11x"))
            .expect("the caller's space")
            .expect("the caller's space has tabs");

        assert_eq!(listed, "t11x  -  node\nt11r  -  node");
        assert_eq!(
            list_lines_for(&mut core, None, Some("t999")),
            list_lines_for(&mut core, None, None),
            "a caller the core does not know lists what it would list outside a terminal"
        );
    }

    /// The listing already holds the caller, so its space is read from there: asking
    /// the core again for a terminal it just described was one round trip per `ls`.
    #[test]
    fn the_callers_space_is_read_from_the_listing_already_in_hand() {
        let mut core = FakeCore::with(
            vec![tab("t11x", "demo", None, Some("node.exe"), "1")],
            json!({ "spaces": [] }),
        );

        let listed = list_lines_for(&mut core, None, Some("t11x"))
            .expect("the caller's space")
            .expect("the caller's space has tabs");

        assert_eq!(listed, "t11x  -  node");
        assert_eq!(
            core.asked_about("t11x"),
            0,
            "the caller was already described by the listing"
        );
    }

    /// A lookup that failed for its own reasons is reported, never turned into "list
    /// every space": the caller's space is unknown then, not absent, and a script
    /// would have been reading somebody else's tabs as its own.
    #[test]
    fn a_failing_callers_lookup_is_reported_instead_of_listing_every_space() {
        let mut core = FakeCore::with(
            vec![tab("t11x", "demo", None, Some("node.exe"), "1")],
            json!({ "spaces": [] }),
        );
        core.get_broken = true;

        let err = list_lines_for(&mut core, None, Some("t778-pipe"))
            .expect_err("a broken lookup is a failure");

        assert_eq!(err.exit_code(), 1);
        assert!(
            err.message().contains("pipe broke"),
            "the core's own reason is what is reported: {}",
            err.message()
        );
    }

    /// `--space "   "` is a request nobody can answer. Taking it as "no space" listed
    /// every space, which reads as the caller's own tabs.
    #[test]
    fn a_blank_space_argument_is_refused_before_the_core_is_asked() {
        let mut core = FakeCore::with(
            vec![tab("t11x", "demo", None, Some("node.exe"), "1")],
            json!({ "spaces": [] }),
        );

        let err = list_lines_for(&mut core, Some("   "), None).expect_err("refused");

        assert_eq!(err.exit_code(), 2);
        assert!(
            core.methods().is_empty(),
            "the rule is checked before the core: {:?}",
            core.methods()
        );
    }

    #[test]
    fn outside_a_terminal_ls_lists_them_all() {
        let mut core = FakeCore::with(
            vec![
                tab("t11x", "demo", None, Some("node.exe"), "1"),
                tab("t10b", "momentum-v3", None, Some("pwsh.exe"), "0"),
            ],
            json!({ "spaces": [] }),
        );

        assert_eq!(
            list_lines_for(&mut core, None, None),
            Ok(Some("t10b  -  pwsh\nt11x  -  node".to_string()))
        );
    }

    #[test]
    fn ls_leaves_a_finished_tab_out() {
        let mut finished = tab("t11g", "demo", None, Some("pwsh.exe"), "4");
        finished.state = "finished".to_string();
        let mut core = FakeCore::with(
            vec![
                tab("t11r", "demo", None, Some("node.exe"), "2"),
                finished,
            ],
            json!({ "spaces": [] }),
        );

        assert_eq!(
            list_lines_for(&mut core, Some("demo"), None),
            Ok(Some("t11r  -  node".to_string())),
            "a listing is about what runs now, so a finished tab is left out"
        );
    }

    #[test]
    fn the_program_column_keeps_only_the_file_name() {
        assert_eq!(
            line(&tab(
                "t11r",
                "demo",
                Some("demo-w"),
                Some("C:\\Program Files\\PowerShell\\7\\pwsh.EXE"),
                "1"
            )),
            "t11r  demo-w  pwsh",
            "a full path is reduced to the program, lowercased, without .exe"
        );
    }
}
