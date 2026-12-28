//! What a new tab starts with.
//!
//! `terminal.run` without `cwd` starts the program where the core runs — on this
//! machine `%USERPROFILE%\.herdr\bin` — not where the tab the user is looking at
//! lives. The core knows the live working directory of a running terminal, but
//! only `terminal.get` reports it: the `Terminal` this client caches comes from
//! the last subscribe or attach, and a `cd` typed in the pane never refreshes it.

use std::collections::HashSet;
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::protocol::types::Terminal;

/// Working directory for the next tab, asking the sources that can still know it
/// in order of freshness.
///
/// `fresh` is the answer to a live `terminal.get` sent right before the new tab,
/// `cached` is the copy the tab strip holds, and `sidebar_root` is where the file
/// tree already points (it follows the active pane). `None` means "nothing
/// usable": the caller leaves the core default alone rather than inventing a
/// directory.
pub fn preferred_cwd(
    fresh: Option<&Terminal>,
    cached: Option<&Terminal>,
    sidebar_root: Option<&Path>,
) -> Option<String> {
    fresh
        .and_then(Terminal::current_working_dir)
        .or_else(|| cached.and_then(Terminal::current_working_dir))
        .map(str::to_string)
        .or_else(|| sidebar_root.map(|root| root.to_string_lossy().into_owned()))
        .filter(|dir| !dir.trim().is_empty())
}

/// Params for `terminal.run`: the space label, plus the directory when there is
/// one. A blank directory is dropped instead of being sent: the core would take
/// it as a path and fail the spawn.
///
/// `name` is the terminal's own name, and it is written together with the
/// `herdr.tab` label that shows the same text: `hc send demo-w` then reaches the
/// tab the user reads as `demo-w`. A terminal cannot be renamed after it exists,
/// so creation is the only moment the two can be made equal.
///
/// `keep: true` is unconditional, like a restored terminal (`restore::calls`):
/// a kept terminal is parked as a live shell when the core restarts, while a
/// `keep: false` one comes back `finished` with `reason: "stopped_by_restart"`,
/// past the point where anything can be typed into it.
pub fn run_params(space: Option<&str>, cwd: Option<&str>, name: Option<&str>) -> Value {
    let mut params = Map::new();
    params.insert("keep".to_string(), json!(true));
    let mut labels = Map::new();
    if let Some(space) = space {
        labels.insert("herdr.space".to_string(), json!(space));
    }
    if let Some(name) = name {
        labels.insert("herdr.tab".to_string(), json!(name));
        params.insert("name".to_string(), json!(name));
    }
    if !labels.is_empty() {
        params.insert("labels".to_string(), Value::Object(labels));
    }
    if let Some(dir) = cwd.filter(|dir| !dir.trim().is_empty()) {
        params.insert("cwd".to_string(), json!(dir));
    }
    Value::Object(params)
}

/// Longest name the core accepts.
pub const NAME_MAX: usize = 32;

/// Whether a character can appear in a name at all.
///
/// The same alphabet `hc run --name` takes, and the one the create editor types:
/// a field that can only hold a name never has to rewrite one at commit.
pub fn is_name_char(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_'
}

/// The core name a tab title can also be, when the title is one.
///
/// `hc run --name` takes 1-32 of `a-z 0-9 - _`, which is the stricter of the two
/// spellings of the rule (the core's schema also tolerates a `.`), so a name
/// chosen here is always one the CLI can be asked for as well. Everything else —
/// a space, an accent, an upper case letter — stays a label and nothing more: a
/// title the core would refuse must not silently become a different name.
pub fn usable_name(title: &str) -> Option<&str> {
    let title = title.trim();
    let fits = !title.is_empty() && title.len() <= NAME_MAX && title.chars().all(is_name_char);
    fits.then_some(title)
}

/// The names the live terminals hold.
///
/// The core keeps names unique among live terminals only, so a finished one
/// frees its name for the next tab.
pub fn taken_names<'a>(terminals: impl IntoIterator<Item = &'a Terminal>) -> HashSet<String> {
    terminals
        .into_iter()
        .filter(|term| term.state != "finished")
        .filter_map(|term| term.name.clone().filter(|name| !name.is_empty()))
        .collect()
}

/// The core name for a tab titled `title`, when the title is a slug no live
/// terminal holds.
pub fn name_for(title: &str, taken: &HashSet<String>) -> Option<String> {
    let name = usable_name(title)?;
    (!taken.contains(name)).then(|| name.to_string())
}
