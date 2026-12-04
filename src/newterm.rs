//! What a new tab starts with.
//!
//! `terminal.run` without `cwd` starts the program where the core runs — on this
//! machine `%USERPROFILE%\.herdr\bin` — not where the tab the user is looking at
//! lives. The core knows the live working directory of a running terminal, but
//! only `terminal.get` reports it: the `Terminal` this client caches comes from
//! the last subscribe or attach, and a `cd` typed in the pane never refreshes it.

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
pub fn run_params(space: Option<&str>, cwd: Option<&str>) -> Value {
    let mut params = Map::new();
    if let Some(space) = space {
        params.insert("labels".to_string(), json!({ "herdr.space": space }));
    }
    if let Some(dir) = cwd.filter(|dir| !dir.trim().is_empty()) {
        params.insert("cwd".to_string(), json!(dir));
    }
    Value::Object(params)
}
