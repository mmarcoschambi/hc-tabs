// All modules live in the library crate: the binary must not declare them again,
// or every file gets compiled twice and log_debug exists in two places.
use hc_tabs::log_debug;
use hc_tabs::sgr_mouse as sgr_mouse_bytes;
use hc_tabs::sgr_wheel;
use hc_tabs::x10_wheel;
use hc_tabs::{approve, attach, clipboard, close, keymap, newterm, notify, panes, protocol, render, restore, session_lock, sidebar, spaces_doc, tabstrip, transport, vt};

use std::collections::{HashMap, HashSet};
use std::io::{stdout, BufWriter, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use alacritty_terminal::index::{Column, Line, Point};
use crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture,
    EnableBracketedPaste, EnableFocusChange, EnableMouseCapture, Event as CrosstermEvent,
    KeyCode, KeyEvent, KeyboardEnhancementFlags, KeyModifiers, MouseButton, MouseEventKind,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::cursor::{Hide, Show};

use keymap::{Action, KeymapState};
use notify::NotificationManager;
use panes::{PanePool, SwitchPlan};
use protocol::frame::{
    Frame, KIND_AUTOMATIC_INPUT, KIND_CLOSE, KIND_DATA, KIND_FOCUS,
};
use protocol::rpc::{perform_handshake, send_framed_rpc, send_subscribe};
use protocol::types::{
    AttachParams, AttachResult, EventNotification, JsonRpcResponse, SubscribeResult, Terminal,
};
use render::{Renderer, TabBarPosition, TabItem};
use sidebar::{FocusTarget, Sidebar, SidebarAction};
use transport::win_pipe::{connect, resolve_pipe_path, PipeWriter};
use vt::{VtEmulator, VtEvent};

enum AppEvent {
    /// A button pressed in a notification, e.g. `accept:t2v`.
    ToastAction(String),
    PipeFrame(Frame),
    InputEvent(CrosstermEvent),
    VtEvent(VtEvent),
    PipeError(String),
}

struct RawModeGuard;

impl RawModeGuard {
    fn new() -> std::io::Result<Self> {
        enable_raw_mode()?;
        crossterm::execute!(
            stdout(),
            EnterAlternateScreen,
            EnableFocusChange,
            EnableMouseCapture,
            EnableBracketedPaste,
            Hide
        )?;
        // Best-effort progressive keyboard enhancement (only available on terminals supporting Kitty protocol)
        let _ = crossterm::execute!(
            stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        );
        Ok(Self)
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = crossterm::execute!(stdout(), PopKeyboardEnhancementFlags);
        let _ = crossterm::execute!(
            stdout(),
            DisableBracketedPaste,
            DisableMouseCapture,
            DisableFocusChange,
            Show,
            LeaveAlternateScreen
        );
        let _ = disable_raw_mode();
    }
}

fn scan_sync_output(payload: &[u8]) -> Option<bool> {
    let mut state = None;
    for window in payload.windows(8) {
        if window == b"\x1b[?2026h" {
            state = Some(true);
        } else if window == b"\x1b[?2026l" {
            state = Some(false);
        }
    }
    state
}

fn prepare_paste_payload(text: &str, bracketed: bool) -> Vec<u8> {
    let mut payload = Vec::new();
    if bracketed {
        payload.extend_from_slice(b"\x1b[200~");
        // xterm bracketed paste specification:
        // Inside bracketed paste, line breaks MUST be \n (LF), NOT \r (CR / Enter)!
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        payload.extend_from_slice(normalized.as_bytes());
        payload.extend_from_slice(b"\x1b[201~");
    } else {
        let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
        payload.extend_from_slice(normalized.as_bytes());
    }
    payload
}

struct WheelArgs {
    up: bool,
    shift: bool,
    col: u16,
    row: u16,
    mouse_mode: bool,
    sgr_mouse: bool,
    in_alt_screen: bool,
}

/// Routes a wheel event to the pane.
///
/// - The program asked for mouse reports: forward a real wheel event (SGR when
///   it asked for that encoding, legacy X10 otherwise).
/// - Full-screen program without mouse reports: send nothing. PageUp/PageDown
///   used to be sent here, and it corrupted Pi/OpenCode/AGY layouts.
/// - Plain shell: scroll hc-tabs' own scrollback.
fn wheel(vt: &mut VtEmulator, writer: &mut PipeWriter, channel: Option<u32>, args: &WheelArgs) {
    if args.mouse_mode {
        if let Some(ch) = channel {
            let payload = if args.sgr_mouse {
                sgr_wheel(args.col, args.row, args.up, args.shift)
            } else {
                x10_wheel(args.col, args.row, args.up, args.shift)
            };
            log_debug!(
                "wheel up={} mouse=1 sgr={} shift={} -> {} bytes on ch={}",
                args.up,
                args.sgr_mouse,
                args.shift,
                payload.len(),
                ch
            );
            let _ = writer.write_frame(&Frame::data(ch, payload));
        }
        return;
    }

    if args.in_alt_screen {
        log_debug!(
            "wheel up={} ignored: full-screen program without mouse mode",
            args.up
        );
        return;
    }

    if args.up {
        vt.scroll_up(3);
    } else {
        vt.scroll_down(3);
    }
    log_debug!(
        "wheel up={} -> local scrollback, offset={}",
        args.up,
        vt.display_offset()
    );
}

/// Debug aid: `HC_TABS_DUMP=<path>` writes the last frame twice, once as the
/// exact bytes sent to the terminal and once as the grid it was built from.
/// Diffing them shows which cell the renderer placed at the wrong position.
fn dump_frame(
    path: &str,
    template: &Renderer,
    vt: &VtEmulator,
    tabs: &[TabItem],
    sidebar: &Sidebar,
    cols: u16,
    rows: u16,
    is_prefix: bool,
    rename: Option<render::TabRenameView<'_>>,
) {
    // Render into memory with the same inputs the live frame used.
    let mut renderer = Renderer::new(template.position);
    let mut bytes: Vec<u8> = Vec::new();
    if renderer
        .render_frame(&mut bytes, vt, tabs, Some(sidebar), cols, rows, is_prefix, rename)
        .is_err()
    {
        return;
    }
    let _ = std::fs::write(path, &bytes);

    // The grid the frame was built from, as plain text rows.
    let content = vt.term.renderable_content();
    let offset = content.display_offset as i32;
    let mut text_rows: Vec<String> = vec![String::new(); rows.saturating_sub(1) as usize];
    for cell in content.display_iter {
        let screen_line = cell.point.line.0 + offset;
        if screen_line >= 0 && (screen_line as usize) < text_rows.len() {
            text_rows[screen_line as usize].push(cell.c);
        }
    }
    let mut grid = String::new();
    for row in text_rows {
        grid.push_str(&row);
        grid.push('\n');
    }
    let _ = std::fs::write(format!("{path}.grid"), grid);
}

/// Draws a readable notice in place of a pane that cannot be attached, such as a
/// terminal whose process already finished.
fn show_unattachable(vt: &mut VtEmulator, terminal: Option<&protocol::types::Terminal>, message: &str) {
    vt.reset_state();

    let mut text = String::new();
    text.push_str("hc-tabs: this terminal cannot be attached\n\n");
    text.push_str(&format!("  reason: {}\n", message));

    if let Some(term) = terminal {
        text.push_str(&format!("  terminal: {} ({})\n", term.address, term.state));
        if !term.title.is_empty() {
            text.push_str(&format!("  title: {}\n", term.title.trim()));
        }
        if let Some(ref cwd) = term.cwd {
            text.push_str(&format!("  cwd: {}\n", cwd));
        }
        if let Some(code) = term.exit_code {
            text.push_str(&format!("  exit code: {}\n", code));
        }
        if let Some(ref reason) = term.reason {
            text.push_str(&format!("  ended: {}\n", reason));
        }
    }

    text.push_str("\n  Ctrl+A x closes this tab  ·  Ctrl+A c opens a new terminal\n");

    // Feed it as terminal output so the normal renderer draws it.
    for line in text.split('\n') {
        vt.advance(line.as_bytes());
        vt.advance(b"\r\n");
    }
}

/// Remembers which agent lives in a live terminal, and the command that restores
/// the ones without a resume convention, in the terminal's own labels. The core
/// clears `status` and `foreground` when it parks a kept terminal on reboot, so
/// labels are the only thing that survives (see `restore::label_update`).
fn capture_restore_labels(writer: &mut PipeWriter, terminals: &[Terminal], req_counter: &mut u64) {
    for term in terminals {
        let Some((address, labels)) = restore::label_update(term) else {
            continue;
        };
        *req_counter += 1;
        let _ = send_framed_rpc(
            writer,
            *req_counter,
            "terminal.label",
            serde_json::json!({ "terminal": address, "labels": labels }),
        );
        log_debug!("captured restore labels for {address}: {labels:?}");
    }
}

/// How long a requested tab waits for its `created` event before the client
/// stops expecting one.
const NEW_TAB_SELECT_WINDOW: Duration = Duration::from_secs(5);

/// Ask the core for a pane's stream.
///
/// The history asked for is what the local emulator keeps, so a switch back to
/// an evicted tab replays what the user could scroll to and no more.
fn do_attach(writer: &mut PipeWriter, term_addr: &str, req_id: u64, w: u16, h: u16) {
    log_debug!(
        "do_attach: addr={}, req_id={}, cols={}, rows={}",
        term_addr, req_id, w, h
    );
    let params = AttachParams {
        terminal: term_addr.to_string(),
        cols: w,
        rows: h,
        history: vt::SCROLLBACK_LINES,
    };
    let _ = send_framed_rpc(writer, req_id, "terminal.attach", params);
}

/// The terminal of the tab in front: the only one that may paint or take input.
fn active_addr(terminals: &[Terminal], active_tab_idx: usize) -> Option<&str> {
    terminals.get(active_tab_idx).map(|term| term.address.as_str())
}

/// The open stream of the tab in front.
fn active_channel(pool: &PanePool, terminals: &[Terminal], active_tab_idx: usize) -> Option<u32> {
    active_addr(terminals, active_tab_idx).and_then(|address| pool.channel_of(address))
}

/// Resize the pane in front, and only that one.
///
/// Background panes take the new geometry when they are switched to, which is
/// exactly when it matters: a resize frame to a pane nobody is looking at only
/// makes its program reflow.
fn resize_active_pane(
    pool: &mut PanePool,
    terminals: &[Terminal],
    active_tab_idx: usize,
    writer: &mut PipeWriter,
    pane_sizes: &mut HashMap<String, ((u16, u16), (u16, u16))>,
    t_cols: u16,
    term_rows: u16,
) {
    let address = active_addr(terminals, active_tab_idx).map(str::to_string);
    if let Some(pane) = pool.active_mut(address.as_deref()) {
        pane.vt.resize(t_cols, term_rows);
        if let Some(channel) = pane.channel {
            let _ = writer.write_frame(&Frame::resize(channel, t_cols, term_rows));
        }
    }
    if let Some(address) = address {
        // The size this client just imposed is also the size the core has now.
        pane_sizes.insert(address, ((t_cols, term_rows), (t_cols, term_rows)));
    }
}

/// The emulator to draw: the pane in front, or the empty viewport of a space with
/// no tab at all. The renderer always draws one frame, tab bar included, so this
/// never has to return nothing.
fn viewport_vt<'a>(
    pool: &'a mut PanePool,
    active_address: Option<&str>,
    cols: u16,
    rows: u16,
    tx: &Sender<VtEvent>,
) -> &'a VtEmulator {
    let present = active_address.map(|address| pool.contains(address)).unwrap_or(false);
    if present {
        let address = active_address.unwrap_or_default();
        return &pool.get(address).expect("the pane was just found").vt;
    }
    &pool.scratch(cols, rows, tx).vt
}

/// Everything one tab switch needs to read and write.
struct TabSwitch<'a> {
    pool: &'a mut PanePool,
    terminals: &'a [Terminal],
    pane_sizes: &'a mut HashMap<String, ((u16, u16), (u16, u16))>,
    vt_tx: &'a Sender<VtEvent>,
    writer: &'a mut PipeWriter,
    req_counter: &'a mut u64,
    t_cols: u16,
    term_rows: u16,
}

/// Bring tab `to` to the front.
///
/// This is the only implementation of a tab switch. A tab that is still resident
/// keeps its emulator, its stream and its scroll offset, so the frame the previous
/// tab left on screen is replaced by the pane exactly as it was left — no close, no
/// reset, no attach. Only a tab that was never visited, or one the pool evicted,
/// attaches again, and only that attach waits for a replay before painting.
fn activate_tab(switch: TabSwitch<'_>, from: Option<&str>, to: usize) {
    let Some(term) = switch.terminals.get(to) else {
        return;
    };
    let address = term.address.clone();
    let target = (switch.t_cols, switch.term_rows);

    match switch.pool.switch_plan(&address) {
        SwitchPlan::Live { channel } => {
            // The pane was left at some geometry; the window or the sidebar may
            // have changed while it was in the background, and a pane drawn at the
            // wrong width is the reflow this client is trying not to cause.
            let stored = switch.pane_sizes.get(&address).copied();
            let core = stored.map(|(_, core)| core).unwrap_or(target);
            if attach::needs_resize(stored, target, Some(core)) {
                if let Some(pane) = switch.pool.get_mut(&address) {
                    pane.vt.resize(switch.t_cols, switch.term_rows);
                }
                let _ = switch
                    .writer
                    .write_frame(&Frame::resize(channel, switch.t_cols, switch.term_rows));
                switch.pane_sizes.insert(address, (target, core));
            }
            log_debug!("switch: {} is live on channel {channel}", term.address);
        }
        SwitchPlan::Attach => {
            // Lazy attach: a tab the user never opened costs nothing until now.
            // The pool frees a slot first, so it never grows past its cap.
            if !switch.pool.contains(&address) {
                if let Some(evicted) = switch.pool.evict_lru(from.unwrap_or_default()) {
                    if let Some(evicted_channel) = evicted.channel {
                        let _ = switch.writer.write_frame(&Frame::close(evicted_channel));
                        switch.pool.mark_closed(evicted_channel);
                    }
                    log_debug!(
                        "evicted pane {} to stay at {} live panes (channel {:?})",
                        evicted.address,
                        panes::MAX_LIVE_PANES,
                        evicted.channel
                    );
                }
            }
            let pane = switch
                .pool
                .insert(&address, switch.t_cols, switch.term_rows, switch.vt_tx);
            pane.begin_attach();
            *switch.req_counter += 1;
            do_attach(
                switch.writer,
                &term.address,
                *switch.req_counter,
                switch.t_cols,
                switch.term_rows,
            );
        }
    }
}

/// Start a terminal in `space`, in `cwd` when the caller knows one.
fn spawn_new_terminal(
    writer: &mut PipeWriter,
    req_counter: &mut u64,
    space: Option<&str>,
    cwd: Option<&str>,
) {
    *req_counter += 1;
    let _ = send_framed_rpc(
        writer,
        *req_counter,
        "terminal.run",
        newterm::run_params(space, cwd),
    );
}

/// Press Enter in a tab that is waiting for an answer, without switching to it.
///
/// `terminal.keys` types by address, so the tab the user is reading keeps its
/// stream, its scroll offset and its size: only the blocked program's dialog
/// moves. The core ignores the request for a terminal that no longer exists.
fn answer_blocked_terminal(
    writer: &mut PipeWriter,
    terminals: &[Terminal],
    idx: usize,
    req_counter: &mut u64,
) {
    let Some(term) = terminals.get(idx) else {
        return;
    };
    let (method, params) = approve::approve_call(&term.address);
    *req_counter += 1;
    log_debug!("approve {}: {} {}", term.address, method, params);
    let _ = send_framed_rpc(writer, *req_counter, method, params);
}

/// Ask the core where the active tab lives right now, then start the new tab
/// there.
///
/// Without the live lookup the new tab lands wherever `herdr-core` runs: a `cd`
/// inside the pane is never reported to this client, so the cached `Terminal`
/// still carries the directory of the last subscribe or attach. The request id is
/// remembered so its answer is recognized on channel 0, where every RPC result
/// arrives.
fn request_new_terminal(
    writer: &mut PipeWriter,
    terminals: &[Terminal],
    active_tab_idx: usize,
    space: Option<&str>,
    sidebar_root: &std::path::Path,
    req_counter: &mut u64,
    pending: &mut HashSet<u64>,
    select_created_until: &mut Option<Instant>,
) {
    match terminals.get(active_tab_idx) {
        Some(active) => {
            *req_counter += 1;
            pending.insert(*req_counter);
            let _ = send_framed_rpc(
                writer,
                *req_counter,
                "terminal.get",
                serde_json::json!({ "terminal": active.address }),
            );
        }
        // No tab to ask: the sidebar root is the best guess left.
        None => {
            let cwd = newterm::preferred_cwd(None, None, Some(sidebar_root))
                .or_else(process_cwd);
            *select_created_until = Some(Instant::now() + NEW_TAB_SELECT_WINDOW);
            spawn_new_terminal(writer, req_counter, space, cwd.as_deref());
        }
    }
}

/// Answer to `terminal.list`: every terminal of the core.
///
/// The document must be reconciled against the whole core, never against the tabs
/// this window shows: a client started with `--space` knows one space, and
/// publishing only that would delete every other space from the app.
#[derive(serde::Deserialize)]
struct TerminalListReply {
    #[serde(default)]
    terminals: Vec<Terminal>,
}

/// Space a terminal belongs to, as its own labels say.
fn terminal_space(terminals: &[Terminal], address: &str) -> Option<String> {
    terminals
        .iter()
        .find(|t| t.address == address)
        .and_then(|t| t.labels.get(close::SPACE_LABEL))
        .cloned()
}

/// The terminal that started this one, when it was delegated.
fn terminal_parent(terminals: &[Terminal], address: &str) -> Option<String> {
    terminals
        .iter()
        .find(|t| t.address == address)
        .and_then(|t| t.parent.clone())
        .filter(|parent| !parent.trim().is_empty())
}

/// Name a notification shows for a terminal: `<space> · <tab>`.
///
/// The space comes from the terminal's own label, so it is right even when this
/// client lists every space at once.
fn alert_name(terminals: &[Terminal], address: &str) -> String {
    match terminals.iter().find(|t| t.address == address) {
        Some(term) => notify::notify_title(
            term.labels.get("herdr.space").map(String::as_str),
            term.display_name(),
        ),
        None => address.to_string(),
    }
}

/// Drop a finished terminal from the core.
fn send_remove_terminal(writer: &mut PipeWriter, req_counter: &mut u64, terminal: &str) {
    *req_counter += 1;
    let _ = send_framed_rpc(
        writer,
        *req_counter,
        "terminal.rm",
        serde_json::json!({ "terminal": terminal }),
    );
}

/// Wait a moment for the kills of closing tabs to land, then remove whatever is
/// left. Called when the client is about to exit: without it, a `terminal.rm`
/// queued behind a slow kill never leaves and the tab survives the restart.
fn drain_pending_removals(
    writer: &mut PipeWriter,
    req_counter: &mut u64,
    event_rx: &Receiver<AppEvent>,
    events_channel: Option<u32>,
    pending: &mut close::PendingRemovals,
) {
    const DRAIN_MAX: Duration = Duration::from_millis(1500);
    let deadline = Instant::now() + DRAIN_MAX;

    while !pending.is_empty() {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        match event_rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok(AppEvent::PipeFrame(frame)) => {
                for address in close::settle_frame(&frame, events_channel, pending) {
                    send_remove_terminal(writer, req_counter, &address);
                }
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    // Whatever is still waiting gets its removal now: a terminal that went away
    // on its own answers `not_found`, which is the outcome we wanted anyway.
    for address in pending.addresses() {
        send_remove_terminal(writer, req_counter, &address);
    }
}

/// The inline rename in progress: which tab, and what has been typed so far.
struct TabRenameState {
    address: String,
    buffer: String,
}

/// A tab being dragged across the tab bar.
struct TabDragState {
    current_idx: usize,
    start_col: u16,
    moved: bool,
}

/// Open the rename editor for one tab, starting from its current custom name.
fn begin_rename(terminals: &[Terminal], idx: usize) -> Option<TabRenameState> {
    let term = terminals.get(idx)?;
    let buffer = match term.labels.get(tabstrip::NAME_LABEL) {
        Some(name) if !name.is_empty() => name.clone(),
        _ => String::new(),
    };
    Some(TabRenameState {
        address: term.address.clone(),
        buffer,
    })
}

/// One keystroke inside the rename editor. Returns true when the strip has to be
/// repainted. While the editor is open nothing typed may reach the pane.
fn handle_rename_key(
    rename: &mut Option<TabRenameState>,
    key: KeyEvent,
    writer: &mut PipeWriter,
    req_counter: &mut u64,
    terminals: &mut [Terminal],
) -> bool {
    if !keymap::is_key_press(&key) {
        return false;
    }
    let Some(state) = rename.as_mut() else {
        return false;
    };

    match key.code {
        KeyCode::Enter => {
            let value = state.buffer.trim().to_string();
            // An empty value removes the label (`key=` in `terminal.label`), so
            // the tab goes back to its own title instead of showing nothing.
            let labels = tabstrip::single_label(tabstrip::NAME_LABEL, &value);
            *req_counter += 1;
            let _ = send_framed_rpc(
                writer,
                *req_counter,
                "terminal.label",
                serde_json::json!({ "terminal": state.address, "labels": labels }),
            );
            if let Some(term) = terminals.iter_mut().find(|t| t.address == state.address) {
                tabstrip::apply_labels(term, &labels);
            }
            *rename = None;
        }
        KeyCode::Esc => *rename = None,
        KeyCode::Backspace => {
            state.buffer.pop();
        }
        KeyCode::Char(c)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            state.buffer.push(c);
        }
        _ => {}
    }

    true
}

/// Writes `herdr.order` for every tab that moved, so the order survives a
/// restart: the core has no reorder RPC, only labels.
fn persist_tab_order(terminals: &mut [Terminal], writer: &mut PipeWriter, req_counter: &mut u64) {
    for (address, position) in tabstrip::order_writes(terminals) {
        let labels = tabstrip::single_label(tabstrip::ORDER_LABEL, &position);
        *req_counter += 1;
        let _ = send_framed_rpc(
            writer,
            *req_counter,
            "terminal.label",
            serde_json::json!({ "terminal": address, "labels": labels }),
        );
        if let Some(term) = terminals.iter_mut().find(|t| t.address == address) {
            tabstrip::apply_labels(term, &labels);
        }
    }
}

/// The directory this client was started in, as a last resort.
fn process_cwd() -> Option<String> {
    std::env::current_dir()
        .ok()
        .map(|dir| dir.to_string_lossy().into_owned())
        .filter(|dir| !dir.trim().is_empty())
}

fn do_paste(
    sidebar: &mut Sidebar,
    vt: &mut VtEmulator,
    channel: Option<u32>,
    writer: &mut PipeWriter,
    text: &str,
) {
    if sidebar.open && sidebar.focus != FocusTarget::Terminal {
        if let FocusTarget::Prompt(_) = sidebar.focus {
            let sanitized = text.replace(['\r', '\n'], "");
            sidebar.prompt_input.push_str(&sanitized);
            if let FocusTarget::Prompt(sidebar::PromptMode::Filter) = sidebar.focus {
                // Pasting into the filter prompt edits the filter without going
                // through `handle_key`; `set_filter` keeps the cached list in sync.
                let filter = sidebar.prompt_input.clone();
                sidebar.set_filter(filter);
                sidebar.selected_idx = 0;
            }
        }
    } else {
        vt.scroll_to_bottom();
        if let Some(ch) = channel {
            let is_multiline = text.contains('\n') || text.contains('\r');
            let mode = vt.term.mode();
            let mode_bracketed = mode.contains(alacritty_terminal::term::TermMode::BRACKETED_PASTE);
            let bracketed = mode_bracketed || is_multiline;
            log_debug!(
                "paste ch={} bytes={} multiline={} mode_bracketed={} mode_mouse={} mode_alt={} => bracketed={}",
                ch,
                text.len(),
                is_multiline,
                mode_bracketed,
                mode.intersects(alacritty_terminal::term::TermMode::MOUSE_MODE),
                mode.contains(alacritty_terminal::term::TermMode::ALT_SCREEN),
                bracketed
            );
            let payload = prepare_paste_payload(text, bracketed);
            let frame = Frame::data(ch, payload);
            let _ = writer.write_frame(&frame);
        }
    }
}

/// Bench-only instrumentation (measurement, never behavior). With
/// `HC_TABS_BENCH=<path>` set, every frame records the wall time from "the byte
/// that made the view dirty" to "the frame left the buffer", plus how much of
/// that was VT parsing and how much rendering.
#[cfg(feature = "bench")]
struct BenchSamples {
    latency_ms: Vec<f64>,
    parse_ms: Vec<f64>,
    render_ms: Vec<f64>,
}

#[cfg(feature = "bench")]
impl BenchSamples {
    fn new() -> Self {
        Self {
            latency_ms: Vec::new(),
            parse_ms: Vec::new(),
            render_ms: Vec::new(),
        }
    }

    fn push(&mut self, latency_ms: f64, parse_ms: f64, render_ms: f64) {
        self.latency_ms.push(latency_ms);
        self.parse_ms.push(parse_ms);
        self.render_ms.push(render_ms);
    }
}

/// Forwards every write to the terminal and, when a path is set, keeps a copy so
/// the bench can dump exactly what the terminal was told to paint.
struct FrameTap<W: Write> {
    inner: W,
    path: Option<String>,
    kept: Vec<u8>,
}

impl<W: Write> FrameTap<W> {
    fn new(inner: W, path: Option<String>) -> Self {
        Self {
            inner,
            path,
            kept: Vec::new(),
        }
    }

    #[allow(dead_code)]
    /// Append the frame just written to the bench file.
    fn record(&mut self) {
        if let Some(ref path) = self.path {
            use std::io::Write as _;
            if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(file, "--- frame {} bytes", self.kept.len());
                let _ = file.write_all(&self.kept);
                let _ = writeln!(file);
            }
            self.kept.clear();
        }
    }
}

impl<W: Write> Write for FrameTap<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let written = self.inner.write(buf)?;
        if self.path.is_some() {
            self.kept.extend_from_slice(&buf[..written]);
        }
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(feature = "bench")]
fn bench_percentiles(values: &[f64]) -> (f64, f64, f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let pick = |q: f64| -> f64 {
        let idx = ((sorted.len() as f64 - 1.0) * q).round() as usize;
        sorted[idx.min(sorted.len() - 1)]
    };
    (pick(0.5), pick(0.95), pick(0.99), sorted[sorted.len() - 1])
}

#[cfg(feature = "bench")]
fn bench_dump(path: &str, samples: &BenchSamples) {
    let (l50, l95, l99, lmax) = bench_percentiles(&samples.latency_ms);
    let (p50, p95, p99, pmax) = bench_percentiles(&samples.parse_ms);
    let (r50, r95, r99, rmax) = bench_percentiles(&samples.render_ms);
    let body = format!(
        "frames={}\nlatency_ms p50={l50:.3} p95={l95:.3} p99={l99:.3} max={lmax:.3}\nparse_ms p50={p50:.3} p95={p95:.3} p99={p99:.3} max={pmax:.3}\nrender_ms p50={r50:.3} p95={r95:.3} p99={r99:.3} max={rmax:.3}\n",
        samples.latency_ms.len()
    );
    let _ = std::fs::write(path, body);
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut session = None;
    let mut space: Option<String> = None;
    let mut socket = None;
    let mut enable_notify = true;
    // `--notify` is explicit: it overrides the "another window owns the alerts"
    // rule below, for someone who wants both windows to announce.
    let mut notify_forced = false;
    let mut enable_bell = true;
    // A sound rings even when the tab that finished is the one being watched.
    let mut sound = notify::SoundMode::System;
    let mut enable_sidebar = false;
    // Restoring is the default: the picker and the taskbar shortcut launch this
    // with nothing but `--space`, and a space that comes back without its agents
    // is exactly what this app exists to avoid. `--no-restore` opens the space
    // as it is.
    let mut restore_on_start = true;
    let mut tab_position = TabBarPosition::Top;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--session" => {
                let s = args.next();
                if space.is_none() {
                    space = s.clone();
                }
                session = s;
            }
            "--space" => space = args.next(),
            "--socket" => socket = args.next(),
            "--notify" => {
                enable_notify = true;
                notify_forced = true;
            }
            "--no-notify" => enable_notify = false,
            "--no-bell" => enable_bell = false,
            "--no-sound" => sound = notify::SoundMode::Off,
            "--notify-sound" => {
                let value = args.next().unwrap_or_default();
                sound = if value.eq_ignore_ascii_case("off") {
                    notify::SoundMode::Off
                } else if value.eq_ignore_ascii_case("system") || value.is_empty() {
                    notify::SoundMode::System
                } else {
                    notify::SoundMode::File(std::path::PathBuf::from(value))
                };
            }
            "--sidebar" => enable_sidebar = true,
            "--restore" => restore_on_start = true,
            "--no-restore" => restore_on_start = false,
            "--bottom" => tab_position = TabBarPosition::Bottom,
            "-h" | "--help" => {
                println!("Usage: hc-tabs [--space <name>] [--session <name>] [--socket <path>] [--sidebar] [--notify] [--no-bell] [--bottom] [--restore | --no-restore]");
                println!("Restoring is on by default: the agents a space had before the core restarted are started again.");
                println!("--no-restore opens the space without starting anything.");
                println!("Tabs: Ctrl+A n (or c) opens one in the active tab's directory and switches to it,");
                println!("Ctrl+A x closes, Ctrl+A p / Left / Ctrl+Shift+Tab go back,");
                println!("Right or Ctrl+Tab go forward, and Shift+Tab is left to the program in the pane.");
                println!("Ctrl+A , (or r) renames, and dragging a tab in the bar reorders it.");
                println!("Sounds: --notify-sound <system|file.wav> (default system), --no-sound to silence;");
                println!("the sound plays even when the finished tab is the one in front.");
                println!("A second window of the same space opens without notifications or sound");
                println!("(only one client announces; --notify forces it in that window too).");
                println!("Mouse: the wheel and clicks go to panes that report the mouse; hold Shift to select text instead.");
                println!("Prompt: Ctrl+A y answers yes to an agent waiting on a dialog, Ctrl+A Y answers no;");
                println!("both only act while that tab reports blocked.");
                println!("Tab bar: double click or right click a tab to rename it, drag it to move it.");
                return Ok(());
            }
            _ => {}
        }
    }

    let pipe_path = resolve_pipe_path(session.as_deref(), socket.as_deref());
    let (mut reader, mut writer) = connect(&pipe_path, true)?;

    let hello = perform_handshake(&mut reader, &mut writer)?;
    let core_supports_automatic_input = hello.features.iter().any(|f| f == "automatic_input");

    // Channels
    let (event_tx, event_rx): (Sender<AppEvent>, Receiver<AppEvent>) = mpsc::channel();
    let (vt_tx, vt_rx): (Sender<VtEvent>, Receiver<VtEvent>) = mpsc::channel();

    // Reader thread
    let tx_pipe = event_tx.clone();
    thread::spawn(move || loop {
        match reader.read_frame() {
            Ok(frame) => {
                if tx_pipe.send(AppEvent::PipeFrame(frame)).is_err() {
                    break;
                }
            }
            Err(e) => {
                let _ = tx_pipe.send(AppEvent::PipeError(e.to_string()));
                break;
            }
        }
    });

    // Input thread
    let tx_input = event_tx.clone();
    thread::spawn(move || loop {
        match event::read() {
            Ok(ev) => {
                if tx_input.send(AppEvent::InputEvent(ev)).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    });

    // Forward VtEvents into AppEvent channel
    let tx_vt = event_tx.clone();
    thread::spawn(move || {
        while let Ok(vte) = vt_rx.recv() {
            if tx_vt.send(AppEvent::VtEvent(vte)).is_err() {
                break;
            }
        }
    });

    // Enter raw mode
    let _guard = RawModeGuard::new()?;

    let (mut cols, mut rows) = crossterm::terminal::size().unwrap_or((80, 24));
    let mut term_rows = rows.saturating_sub(1).max(1);
    log_debug!("Startup terminal size: cols={}, rows={}, term_rows={}", cols, rows, term_rows);

    let initial_cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let mut sidebar = Sidebar::new(initial_cwd);
    // Reads the tree only when the sidebar is actually shown.
    sidebar.set_open(enable_sidebar);

    let calc_term_cols = |sb_open: bool, sb: &Sidebar, total_cols: u16| -> u16 {
        if sb_open {
            total_cols.saturating_sub(sb.effective_width(total_cols) + 1).max(10)
        } else {
            total_cols
        }
    };

    let sync_sidebar_root = |sb: &mut Sidebar, term: Option<&Terminal>| {
        if let Some(t) = term {
            if let Some(cwd) = t.current_working_dir() {
                let p = std::path::PathBuf::from(cwd);
                if p.is_dir() {
                    sb.set_root(p);
                }
            }
        }
    };

    // Every visited tab keeps its own emulator and stream here. The renderer only
    // ever reads the pane of the tab in front, which is what removes the empty
    // grid and the half-drawn replay from a tab switch.
    let mut pool = PanePool::new();
    let mut renderer = Renderer::new(tab_position);
    let dump_frame_path: Option<String> = std::env::var("HC_TABS_DUMP")
        .ok()
        .filter(|value| !value.is_empty());
    let mut keymap = KeymapState::new();
    // Two windows of the same space each see every event: the first one announces,
    // the second one stays a viewer instead of doubling every toast and sound.
    let lock_dir = session_lock::lock_dir();
    let mut sound = sound;
    match session_lock::claim(&lock_dir, space.as_deref()) {
        session_lock::Claim::Acquired => {}
        session_lock::Claim::HeldBy(owner) => {
            if notify_forced {
                log_debug!("another hc-tabs for this space runs as pid {owner}: notifications forced by --notify");
            } else {
                log_debug!("another hc-tabs for this space runs as pid {owner}: notifications and sound stay off here");
                enable_notify = false;
                enable_bell = false;
                sound = notify::SoundMode::Off;
            }
        }
    }

    let toast_wake = event_tx.clone();
    let mut notify_mgr = NotificationManager::new(
        enable_notify,
        enable_bell,
        sound,
        std::sync::Arc::new(move |action: String| {
            let _ = toast_wake.send(AppEvent::ToastAction(action));
        }),
    );

    let mut terminals: Vec<Terminal> = Vec::new();
    let mut unread_alerts: HashMap<String, bool> = HashMap::new();
    // True while a click-drag belongs to the program in the pane, not to a
    // local text selection.
    let mut mouse_forwarding = false;
    // Per pane: the size this client imposed and the size the core last reported.
    // The core's metadata lags behind (it kept saying 200x120 for a pane this
    // client had already resized), so trusting it projected a redundant resize
    // on every tab switch and the child app reflowed its whole screen each time.
    let mut pane_sizes: HashMap<String, ((u16, u16), (u16, u16))> = HashMap::new();
    // Restoring is a one-shot: it runs when the space is first listed.
    let mut restore_done = false;
    let mut active_tab_idx: usize = 0;
    let mut events_channel: Option<u32> = None;
    let mut is_focused = true;

    let mut req_counter: u64 = 10;
    // `terminal.get` requests whose answer decides where the next tab starts.
    let mut pending_new_term: HashSet<u64> = HashSet::new();
    // Set when this client asked for a tab: the next `created` event it
    // recognizes is the one to switch to. A deadline keeps a failed run from
    // stealing the tab another client creates later.
    let mut select_created_until: Option<Instant> = None;
    // The document the herdr app reads: this client publishes its own tabs there
    // whenever they change, reconciled with what the app already wrote.
    let mut spaces_doc_dirty = false;
    let mut doc_list_pending: Option<u64> = None;
    let mut doc_terminals: Vec<Terminal> = Vec::new();
    let mut doc_get_pending: Option<u64> = None;
    let mut doc_set_pending: Option<u64> = None;
    let mut doc_publish_retries: u8 = 0;
    // Tabs whose program is being ended: the removal waits for the kill.
    let mut pending_removals = close::PendingRemovals::new();
    // Inline rename and drag-and-drop in the tab bar.
    let mut tab_rename: Option<TabRenameState> = None;
    let mut tab_drag: Option<TabDragState> = None;
    let mut last_tab_click: Option<(Instant, usize)> = None;
    // The 8 KB `BufWriter::new` default split every frame into several blocking
    // `WriteFile` calls to ConPTY, cutting the synchronized update
    // (`ESC [ ? 2026 h` .. `ESC [ ? 2026 l`) into chunks and stalling the loop on
    // each one. 512 KB covers the worst case — a 150x40 viewport where every
    // one of the 6000 cells carries its own flags and two 24-bit colours
    // (~66 bytes each, ~400 KB) — so a frame leaves in a single write.
    const STDOUT_BUFFER_BYTES: usize = 512 * 1024;
    // Bench only: when HC_TABS_BENCH points somewhere, keep the bytes of the frame
    // that was just sent so a real tab switch can be replayed offline.
    let tap_path: Option<String> = {
        #[cfg(feature = "bench")]
        {
            std::env::var("HC_TABS_BENCH")
                .ok()
                .filter(|value| !value.is_empty())
                .map(|path| format!("{path}.frames"))
        }
        #[cfg(not(feature = "bench"))]
        {
            None
        }
    };
    let mut stdout_lock = FrameTap::new(
        BufWriter::with_capacity(STDOUT_BUFFER_BYTES, stdout().lock()),
        tap_path,
    );

    // Send subscribe
    let sub_req_id = 2;
    send_subscribe(&mut writer, sub_req_id)?;

    // `dirty` belongs to the tab in front: a background pane parses its output but
    // never asks for a frame, so its traffic cannot slow the pane being read.
    let mut dirty = false;
    let mut dirty_start: Option<Instant> = None;

    const SYNC_SAFETY_TIMEOUT: Duration = Duration::from_millis(50);
    // A tab switch empties the emulator and the core replays the pane. Painting
    // after the first chunk showed pi's half-drawn layout (text shifted up, no
    // bar, no sidebar) and a black frame in opencode, so the first paint waits
    // for the replay to go quiet. The caps stop a pane that streams forever, or
    // one that never answers, from freezing the previous frame on screen.
    // Measured on a real pane: the replay arrives in chunks with gaps of
    // 10.6 / 17.4 / 149 / 2 ms, so a 15 ms window painted in the middle of it and
    // the tab looked like it morphed letter by letter. 40 ms sits above the
    // intra-replay gaps, and the caps bound the wait for a chatty pane.
    const REPLAY_SETTLE: Duration = Duration::from_millis(40);
    const REPLAY_SETTLE_MAX: Duration = Duration::from_millis(600);
    const REPLAY_WAIT_MAX: Duration = Duration::from_millis(800);

    #[cfg(feature = "bench")]
    let bench_path: Option<String> = std::env::var("HC_TABS_BENCH")
        .ok()
        .filter(|value| !value.is_empty());
    #[cfg(feature = "bench")]
    let benchmark = bench_path.is_some();
    #[cfg(feature = "bench")]
    let mut bench_samples = BenchSamples::new();
    #[cfg(feature = "bench")]
    let mut bench_parse_us: u64 = 0;

    'main_loop: loop {
        // 1. Safety timeout for Synchronized Output (?2026h without ?2026l).
        //
        // The flag lives with the pane that set it: a background stream can leave
        // its own flag stuck without holding this view back, and a closed stream
        // cannot leave the pane waiting forever.
        let active_address = active_addr(&terminals, active_tab_idx).map(str::to_string);
        if let Some(pane) = pool.active_mut(active_address.as_deref()) {
            if pane.sync_output_active {
                if let Some(start) = pane.sync_output_start {
                    if start.elapsed() >= SYNC_SAFETY_TIMEOUT {
                        pane.sync_output_active = false;
                        pane.sync_output_start = None;
                    }
                }
            }
        }

        // 2. Adaptive coalescing & frame pacing, read from the pane in front.
        // - First paint (within 150 ms of attach before first render): 30 ms coalescing window
        // - Alt Screen (OpenCode, agy, nvim): 4 ms coalescing window
        // - Primary Screen (!ALT_SCREEN, pi, pwsh): 14 ms coalescing window
        let pane = pool.active(active_address.as_deref());
        let pane_painted = pane.map(|p| p.has_rendered_first_paint).unwrap_or(false);
        let pane_live = pane.map(|p| p.channel.is_some()).unwrap_or(false);
        let pane_attach = pane.and_then(|p| p.last_attach_time);
        let pane_pty = pane.and_then(|p| p.last_pty_time);
        let pane_sync = pane.map(|p| p.sync_output_active).unwrap_or(false);
        let pane_sync_start = pane.and_then(|p| p.sync_output_start);
        let pane_alt = pane
            .map(|p| {
                p.vt.term
                    .mode()
                    .contains(alacritty_terminal::term::TermMode::ALT_SCREEN)
            })
            .unwrap_or(false);

        let is_first_paint = !pane_painted
            && pane_attach.map_or(false, |t| t.elapsed() < Duration::from_millis(150));

        let (silence_timeout, max_burst_delay) = if is_first_paint {
            (Duration::from_millis(30), Duration::from_millis(150))
        } else if pane_alt {
            (Duration::from_millis(4), Duration::from_millis(16))
        } else {
            (Duration::from_millis(14), Duration::from_millis(32))
        };

        // True while a pane's first paint is still loading: no replay byte yet
        // (wait for it) or bytes still arriving (wait for the settle silence). The
        // frame of the previous tab stays on screen the whole time, so neither the
        // half-drawn replay nor an empty grid is ever painted. Only an attach has a
        // replay to wait for: a live pane already has its grid on screen.
        let attach_age = pane_attach.map(|t| t.elapsed()).unwrap_or(Duration::ZERO);
        let awaiting_replay = !pane_painted
            && pane_attach.is_some()
            && match pane_pty {
                Some(last) => last.elapsed() < REPLAY_SETTLE && attach_age < REPLAY_SETTLE_MAX,
                None => attach_age < REPLAY_WAIT_MAX,
            };

        let mut time_to_render = false;
        if dirty && !pane_sync {
            let elapsed_dirty = dirty_start.map(|t| t.elapsed()).unwrap_or(Duration::ZERO);
            let elapsed_silence = pane_pty.map(|t| t.elapsed()).unwrap_or(silence_timeout);
            if elapsed_dirty >= max_burst_delay || elapsed_silence >= silence_timeout {
                time_to_render = true;
            }
        }

        if time_to_render && !awaiting_replay {
            #[cfg(feature = "bench")]
            let bench_batch_start = dirty_start;
            dirty = false;
            dirty_start = None;
            // Only a painted, attached view has a meaningful scroll position, and
            // a live pane keeps its own: this paint must not touch it.
            let was_painted = pane_painted && pane_live;
            if let Some(pane) = pool.active_mut(active_address.as_deref()) {
                pane.has_rendered_first_paint = true;
                pane.last_pty_time = None;
            }
            if !was_painted {
                // A different pane now owns the screen: nothing on it can be
                // diffed against what the previous tab left there.
                renderer.invalidate();
            }

            #[cfg(feature = "bench")]
            let bench_render_start = if benchmark { Some(Instant::now()) } else { None };
            let tabs: Vec<TabItem> = terminals
                .iter()
                .enumerate()
                .map(|(i, t)| TabItem {
                    terminal: t,
                    unread_alert: unread_alerts.get(&t.address).copied().unwrap_or(false),
                    is_active: i == active_tab_idx,
                })
                .collect();
            // The editor tracks the tab by address, so a drag under it cannot
            // leave the buffer painted on the wrong card.
            let rename_idx = tab_rename.as_ref().and_then(|state| {
                terminals
                    .iter()
                    .position(|term| term.address == state.address)
            });
            let rename_view = rename_idx.and_then(|tab_idx| {
                tab_rename.as_ref().map(|state| render::TabRenameView {
                    tab_idx,
                    buffer: state.buffer.as_str(),
                })
            });

            // The pane of the tab in front owns the viewport. A space with no tab
            // still draws one frame (the bar), over an empty emulator.
            let t_cols = calc_term_cols(sidebar.open, &sidebar, cols);
            let vt = viewport_vt(
                &mut pool,
                active_address.as_deref(),
                t_cols,
                term_rows,
                &vt_tx,
            );
            let frame_result = renderer.render_frame(
                &mut stdout_lock,
                vt,
                &tabs,
                Some(&sidebar),
                cols,
                rows,
                keymap.is_prefix_active(),
                rename_view,
            );
            if let Some(ref dump_path) = dump_frame_path {
                dump_frame(
                    dump_path,
                    &renderer,
                    vt,
                    &tabs,
                    &sidebar,
                    cols,
                    rows,
                    keymap.is_prefix_active(),
                    rename_view,
                );
            }
            if let Err(e) = frame_result {
                log_debug!("render_frame ERROR: {:?}", e);
            }

            // Bench only: what this frame actually told the terminal to paint.
            #[cfg(feature = "bench")]
            if let Some(ref path) = bench_path {
                use std::io::Write as _;
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(format!("{path}.paint"))
                {
                    let age = pane_attach.map(|t| t.elapsed().as_micros()).unwrap_or(0);
                    let _ = writeln!(
                        file,
                        "age_us={age} term={}x{} view={}x{} term_rows={} emitted={} skipped={} clear_first={}",
                        vt.size.cols,
                        vt.size.rows,
                        cols,
                        rows,
                        term_rows,
                        renderer.emitted_rows,
                        renderer.skipped_rows,
                        renderer.emitted_rows == term_rows as u32
                    );
                }
                stdout_lock.record();
            }

            #[cfg(feature = "bench")]
            if benchmark && bench_parse_us > 0 {
                if let (Some(batch_start), Some(render_start)) = (bench_batch_start, bench_render_start) {
                    let end = Instant::now();
                    bench_samples.push(
                        end.duration_since(batch_start).as_secs_f64() * 1000.0,
                        bench_parse_us as f64 / 1000.0,
                        end.duration_since(render_start).as_secs_f64() * 1000.0,
                    );
                    bench_parse_us = 0;
                    if bench_samples.latency_ms.len() % 25 == 0 {
                        if let Some(ref path) = bench_path {
                            bench_dump(path, &bench_samples);
                        }
                    }
                }
            }
        }

        // 3. Receive next event with exact timeout pacing
        let app_event = if dirty {
            if pane_sync {
                let wait = SYNC_SAFETY_TIMEOUT
                    .saturating_sub(pane_sync_start.map(|t| t.elapsed()).unwrap_or(Duration::ZERO))
                    .max(Duration::from_millis(1));
                match event_rx.recv_timeout(wait) {
                    Ok(ev) => Some(ev),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break 'main_loop,
                }
            } else {
                let rem_silence = silence_timeout
                    .saturating_sub(pane_pty.map(|t| t.elapsed()).unwrap_or(Duration::ZERO));
                let rem_burst = max_burst_delay
                    .saturating_sub(dirty_start.map(|t| t.elapsed()).unwrap_or(Duration::ZERO));
                let mut wait = rem_silence.min(rem_burst).max(Duration::from_millis(1));
                if awaiting_replay {
                    // The paint is deferred, not cancelled: sleep until the
                    // settle deadline instead of waking up every millisecond.
                    let remaining = match pane_pty {
                        Some(last) => REPLAY_SETTLE.saturating_sub(last.elapsed()),
                        None => REPLAY_WAIT_MAX.saturating_sub(attach_age),
                    };
                    wait = wait.max(remaining).max(Duration::from_millis(1));
                }
                match event_rx.recv_timeout(wait) {
                    Ok(ev) => Some(ev),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break 'main_loop,
                }
            }
        } else {
            // Idle: blocking wait
            match event_rx.recv() {
                Ok(ev) => Some(ev),
                Err(_) => break 'main_loop,
            }
        };

        if let Some(first_ev) = app_event {
            let mut ev_opt = Some(first_ev);
            while let Some(current_ev) = ev_opt.take() {
                let mut needs_render = false;
                // Every switch trigger only names the tab it wants in front; the
                // single implementation below decides what that costs.
                let mut pending_switch: Option<usize> = None;

                match current_ev {
            AppEvent::PipeFrame(frame) => {
                // No per-frame logging here: this arm runs once per pipe packet
                // (hundreds of times per second during a burst) and would put a
                // blocking file write in front of the emulator.
                if frame.channel == 0 && frame.kind == KIND_DATA {
                    // The app's document: read it, reconcile this client's tabs
                    // and write it back only when something differs.
                    if let Ok(res) = serde_json::from_slice::<JsonRpcResponse<serde_json::Value>>(&frame.payload) {
                        if let Some(id) = res.id {
                            if doc_list_pending == Some(id) {
                                doc_list_pending = None;
                                if let Ok(list) = serde_json::from_value::<TerminalListReply>(
                                    res.result.unwrap_or(serde_json::Value::Null),
                                ) {
                                    doc_terminals = list.terminals;
                                    req_counter += 1;
                                    doc_get_pending = Some(req_counter);
                                    let _ = send_framed_rpc(
                                        &mut writer,
                                        req_counter,
                                        "doc.get",
                                        serde_json::json!({ "name": spaces_doc::DOC_NAME }),
                                    );
                                }
                            } else if doc_get_pending == Some(id) {
                                doc_get_pending = None;
                                if let Some(result) = res.result {
                                    let version = result.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
                                    let current = result.get("value").cloned().unwrap_or(serde_json::Value::Null);
                                    let merged = spaces_doc::merge(&current, &doc_terminals);
                                    if merged == current {
                                        log_debug!("spaces doc: already up to date");
                                    } else {
                                        req_counter += 1;
                                        doc_set_pending = Some(req_counter);
                                        let _ = send_framed_rpc(
                                            &mut writer,
                                            req_counter,
                                            "doc.set",
                                            serde_json::json!({
                                                "name": spaces_doc::DOC_NAME,
                                                "version": version,
                                                "value": merged
                                            }),
                                        );
                                    }
                                }
                            } else if doc_set_pending == Some(id) {
                                doc_set_pending = None;
                                match res.error {
                                    None => {
                                        doc_publish_retries = 0;
                                        log_debug!("spaces doc: published");
                                    }
                                    Some(err) => {
                                        log_debug!("spaces doc: doc.set failed ({}), retry {}", err.message, doc_publish_retries);
                                        if doc_publish_retries < 2 {
                                            doc_publish_retries += 1;
                                            spaces_doc_dirty = true;
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // A `terminal.kill` that answered frees its terminal for the
                    // removal: `terminal.rm` refuses a live one.
                    for address in close::settle_frame(&frame, events_channel, &mut pending_removals) {
                        send_remove_terminal(&mut writer, &mut req_counter, &address);
                    }

                    // The live answer about the active tab: start the new tab in
                    // the directory it reports right now.
                    if let Ok(res) = serde_json::from_slice::<JsonRpcResponse<Terminal>>(&frame.payload) {
                        if let Some(id) = res.id {
                            if pending_new_term.remove(&id) {
                                let cwd = newterm::preferred_cwd(
                                    res.result.as_ref(),
                                    terminals.get(active_tab_idx),
                                    Some(&sidebar.root_path),
                                )
                                .or_else(process_cwd);
                                log_debug!("new tab cwd: {:?}", cwd);
                                select_created_until = Some(Instant::now() + NEW_TAB_SELECT_WINDOW);
                                spawn_new_terminal(
                                    &mut writer,
                                    &mut req_counter,
                                    space.as_deref(),
                                    cwd.as_deref(),
                                );
                            }
                        }
                    }

                    // Check SubscribeResult
                    if let Ok(res) = serde_json::from_slice::<JsonRpcResponse<SubscribeResult>>(&frame.payload) {
                        if res.id == Some(sub_req_id) {
                            if let Some(sub) = res.result {
                                events_channel = sub.channel;
                                terminals = if let Some(ref sp) = space {
                                    sub.terminals
                                        .into_iter()
                                        .filter(|t| t.labels.get("herdr.space").map(|v| v == sp).unwrap_or(false))
                                        .collect()
                                } else {
                                    sub.terminals
                                };
                                // A drag stores the order as `herdr.order`: put
                                // the tabs back where the user left them.
                                tabstrip::sort_by_order(&mut terminals);
                                capture_restore_labels(&mut writer, &terminals, &mut req_counter);
                                if restore_on_start && !restore_done {
                                    restore_done = true;
                                    // One resume per conversation: several tabs in the
                                    // same folder would all open the same `-c` session.
                                    let plans: Vec<(String, restore::RestorePlan)> = restore::dedupe_resumes(
                                        restore::candidates(&terminals)
                                            .into_iter()
                                            .map(|(term, plan)| (term.address.clone(), plan))
                                            .collect(),
                                    );
                                    log_debug!("restore: {} candidate(s) in this space", plans.len());
                                    for (address, plan) in &plans {
                                        log_debug!("restore {address}: {}", plan.describe());
                                        for step in restore::calls(address, plan) {
                                            match step {
                                                restore::RestoreCall::Run(params) => {
                                                    req_counter += 1;
                                                    let _ = send_framed_rpc(&mut writer, req_counter, "terminal.run", params);
                                                }
                                                restore::RestoreCall::Rm { terminal } => {
                                                    req_counter += 1;
                                                    let _ = send_framed_rpc(
                                                        &mut writer,
                                                        req_counter,
                                                        "terminal.rm",
                                                        serde_json::json!({ "terminal": terminal }),
                                                    );
                                                }
                                                restore::RestoreCall::Send { terminal, text } => {
                                                    req_counter += 1;
                                                    let _ = send_framed_rpc(
                                                        &mut writer,
                                                        req_counter,
                                                        "terminal.send",
                                                        serde_json::json!({ "terminal": terminal, "text": text }),
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                                spaces_doc_dirty = true;
                                if !terminals.is_empty() {
                                    // The first visit of the space goes through the
                                    // same switch as every other one: the pool
                                    // decides whether the pane already exists.
                                    active_tab_idx = 0;
                                    pending_switch = Some(0);
                                }
                                needs_render = true;
                            }
                        }
                    }

                    // Check AttachResult
                    if let Ok(res) = serde_json::from_slice::<JsonRpcResponse<AttachResult>>(&frame.payload) {
                        if let Some(att) = res.result {
                            let address = att.terminal.address.clone();
                            log_debug!(
                                "AttachResult OK: channel={}, addr={}",
                                att.channel, address
                            );
                            // Refresh what the tab strip caches: the attach is the
                            // only place the core's live facts reach this client,
                            // and the next new tab reads them when the live lookup
                            // cannot answer. The sidebar follows the real CWD.
                            if let Some(term) = terminals
                                .iter_mut()
                                .find(|t| t.address == att.terminal.address)
                            {
                                if att.terminal.cwd.is_some() {
                                    term.cwd = att.terminal.cwd.clone();
                                }
                                if att.terminal.foreground.is_some() {
                                    term.foreground = att.terminal.foreground.clone();
                                }
                                // An attach only succeeds on a live terminal, so a
                                // cached `finished` is wrong: the close path would
                                // try to remove a live one and the core would refuse.
                                term.state = att.terminal.state.clone();
                                term.reason = att.terminal.reason.clone();
                                term.exit_code = att.terminal.exit_code;
                            }
                            // A tab where the user `cd`'d and then started an agent only
                            // reveals that directory on attach, so the labels are captured
                            // here too and not only on the first subscribe.
                            if let Some(term) = terminals
                                .iter()
                                .find(|t| t.address == att.terminal.address)
                            {
                                if let Some((address, labels)) = restore::label_update(term) {
                                    log_debug!("captured restore labels for {address} on attach: {labels:?}");
                                    req_counter += 1;
                                    let _ = send_framed_rpc(
                                        &mut writer,
                                        req_counter,
                                        "terminal.label",
                                        serde_json::json!({ "terminal": address, "labels": labels }),
                                    );
                                }
                            }
                            sync_sidebar_root(&mut sidebar, terminals.get(active_tab_idx));
                            // Resize only when this client has not already imposed
                            // this exact size on the pane and the core has not
                            // changed the size behind our back. Sending it on every
                            // attach made pi/opencode take a resize they did not
                            // need and reflow their whole screen on each switch.
                            let t_cols = calc_term_cols(sidebar.open, &sidebar, cols);
                            let target = (t_cols, term_rows);
                            let core_size = attach::core_size(att.terminal.cols, att.terminal.rows);
                            if attach::needs_resize(
                                pane_sizes.get(&address).copied(),
                                target,
                                core_size,
                            ) {
                                let _ = writer.write_frame(&Frame::resize(att.channel, t_cols, term_rows));
                            }
                            if let Some(core) = core_size {
                                pane_sizes.insert(address.clone(), (target, core));
                            }
                            // Bind the channel to its own pane and play whatever the
                            // stream sent before this answer: the pane is sized first,
                            // so the replay lands at the right geometry instead of
                            // being laid out at the previous tab's width and
                            // corrected afterwards (the double layout that made pi
                            // duck small and then settle).
                            let automatic_input = att.automatic_input && core_supports_automatic_input;
                            let drained = pool.bind_channel(&address, att.channel, t_cols, term_rows);
                            if let Some(pane) = pool.get_mut(&address) {
                                pane.automatic_input = automatic_input;
                                pane.unattachable = false;
                            }
                            if drained.bytes > 0 {
                                log_debug!(
                                    "bound channel {} to {}: replayed {} early chunk(s), {} bytes",
                                    att.channel, address, drained.frames, drained.bytes
                                );
                            }
                            needs_render = true;
                        } else if let Some(err) = res.error {
                            log_debug!("AttachResult ERROR: code={}, msg={}", err.code, err.message);
                            // A finished (or otherwise unattachable) terminal used to
                            // render as an empty viewport, which reads as a black pane.
                            // Show what is known about it instead.
                            let address = active_addr(&terminals, active_tab_idx).map(str::to_string);
                            if let Some(pane) = pool.active_mut(address.as_deref()) {
                                pane.unattachable = true;
                                pane.last_attach_time = None;
                                show_unattachable(&mut pane.vt, terminals.get(active_tab_idx), &err.message);
                            }
                            needs_render = true;
                        }
                    }
                } else if Some(frame.channel) == events_channel && frame.kind == KIND_DATA {
                    // Replenish credit on events channel
                    let _ = writer.write_frame(&Frame::credit(frame.channel, frame.payload.len() as u32));

                    // A closing tab whose program just finished can be removed.
                    for address in close::settle_frame(&frame, events_channel, &mut pending_removals) {
                        send_remove_terminal(&mut writer, &mut req_counter, &address);
                    }

                    // Parse event notifications
                    let text = String::from_utf8_lossy(&frame.payload);
                    for line in text.lines() {
                        let line = line.trim();
                        if line.is_empty() {
                            continue;
                        }
                        if let Ok(notif) = serde_json::from_str::<EventNotification>(line) {
                            if notif.method == "event" {
                                if let Some(params) = notif.params {
                                    let t_addr = params.terminal.as_deref().unwrap_or("");
                                    let is_active = terminals.get(active_tab_idx).map(|t| t.address.as_str()) == Some(t_addr);

                                    match params.type_.as_deref() {
                                        Some("status") => {
                                            if let Some(data) = params.data {
                                                // The core wraps the reported status with
                                                // its own bookkeeping (`records`,
                                                // `reported`), so the payload has to be read
                                                // as the event and never as a bare `Status`:
                                                // reading it bare failed with "missing field
                                                // `state`" on every event this machine ever
                                                // sent, and the toast was never considered.
                                                match serde_json::from_value::<protocol::types::StatusEvent>(data.clone()) {
                                                    Ok(protocol::types::StatusEvent { status: Some(status), .. }) => {
                                                    let t_name = alert_name(&terminals, t_addr);
                                                    // Another space has no context here: this
                                                    // client only announces what it shows.
                                                    let in_scope = notify::in_scope(
                                                        space.as_deref(),
                                                        terminal_space(&terminals, t_addr).as_deref(),
                                                    );
                                                    // A delegated terminal is part of its parent's
                                                    // work: no toast, and the parent's tab shows
                                                    // the attention instead.
                                                    let parent = terminal_parent(&terminals, t_addr);
                                                    let subagent = notify::is_subagent(parent.as_deref());
                                                    if let Some(parent) = parent.as_ref().filter(|_| subagent) {
                                                        if !is_active {
                                                            unread_alerts.insert(parent.clone(), true);
                                                        }
                                                        log_debug!("status {t_addr} not announced: subagent of {parent}");
                                                    }
                                                    let alert = in_scope && !subagent && notify_mgr.check_status_transition(
                                                        t_addr,
                                                        &t_name,
                                                        &status.state,
                                                        status.msg.as_deref(),
                                                        is_active,
                                                        is_focused,
                                                    );
                                                    if alert && !is_active {
                                                        unread_alerts.insert(t_addr.to_string(), true);
                                                    }
                                                    if let Some(t) = terminals.iter_mut().find(|t| t.address == t_addr) {
                                                        t.status = Some(status);
                                                    }
                                                    needs_render = true;
                                                    }
                                                    Ok(_) => {}
                                                    Err(error) => {
                                                        log_debug!(
                                                            "status event for {t_addr} did not parse: {error}; payload={}",
                                                            data.to_string().chars().take(200).collect::<String>()
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                        Some("title") => {
                                            if let Some(data) = params.data {
                                                if let Some(title_str) = data.get("title").and_then(|v| v.as_str()) {
                                                    if let Some(t) = terminals.iter_mut().find(|t| t.address == t_addr) {
                                                        t.title = title_str.to_string();
                                                    }
                                                    needs_render = true;
                                                }
                                            }
                                        }
                                        Some("labels") => {
                                            if let Some(data) = params.data {
                                                if let Ok(labels) = serde_json::from_value::<HashMap<String, String>>(data) {
                                                    if let Some(t) = terminals.iter_mut().find(|t| t.address == t_addr) {
                                                        // The event may carry every label or only
                                                        // the changed ones; merging keeps the tab
                                                        // right either way, and an empty value is
                                                        // how the core reports a removal.
                                                        tabstrip::apply_labels(t, &labels);
                                                        needs_render = true;
                                                    }
                                                }
                                            }
                                        }
                                        Some("created") => {
                                            if let Some(data) = params.data {
                                                if let Ok(t) = serde_json::from_value::<Terminal>(data) {
                                                    let belongs = if let Some(ref sp) = space {
                                                        t.labels.get("herdr.space").map(|v| v == sp).unwrap_or(false)
                                                    } else {
                                                        true
                                                    };
                                                    if belongs && !terminals.iter().any(|existing| existing.address == t.address) {
                                                        terminals.push(t);
                                                        spaces_doc_dirty = true;
                                                        // A tab this client asked for opens
                                                        // selected: pressing the key and staying
                                                        // on the old tab hides where it went.
                                                        let asked = select_created_until
                                                            .take()
                                                            .map(|deadline| Instant::now() < deadline)
                                                            .unwrap_or(false);
                                                        if asked {
                                                            pending_switch = Some(terminals.len() - 1);
                                                        }
                                                        needs_render = true;
                                                    }
                                                }
                                            }
                                        }
                                        Some("removed") => {
                                            // The core dropped it: nothing is waiting
                                            // for this address any more.
                                            pending_removals.forget(t_addr);
                                            spaces_doc_dirty = true;
                                            // The pane goes with the tab: its emulator is
                                            // dropped now and its stream is closed, so a
                                            // terminal the core removed cannot keep a
                                            // channel or a screen alive locally.
                                            pane_sizes.remove(t_addr);
                                            if let Some(pane) = pool.remove(t_addr) {
                                                if let Some(ch) = pane.channel {
                                                    log_debug!("Removed tab {t_addr}: closing stream channel {}", ch);
                                                    let _ = writer.write_frame(&Frame::close(ch));
                                                    pool.mark_closed(ch);
                                                }
                                            }
                                            if let Some(pos) = terminals.iter().position(|t| t.address == t_addr) {
                                                let was_active = pos == active_tab_idx;
                                                terminals.remove(pos);
                                                unread_alerts.remove(t_addr);
                                                if was_active {
                                                    if terminals.is_empty() {
                                                        active_tab_idx = 0;
                                                    } else {
                                                        pending_switch =
                                                            Some(pos.min(terminals.len() - 1));
                                                    }
                                                } else if active_tab_idx > pos {
                                                    active_tab_idx -= 1;
                                                }
                                                needs_render = true;
                                            }
                                        }
                                        Some("finished") => {
                                            // What the tab shows has to match what the
                                            // core says, or a later close and the
                                            // restore planner both work from a
                                            // terminal that still looks alive.
                                            if let Some(t) = terminals.iter_mut().find(|t| t.address == t_addr) {
                                                t.state = "finished".to_string();
                                                if let Some(data) = params.data.as_ref() {
                                                    if let Some(reason) = data.get("reason").and_then(|v| v.as_str()) {
                                                        t.reason = Some(reason.to_string());
                                                    }
                                                    if let Some(code) = data.get("exit_code").and_then(|v| v.as_i64()) {
                                                        t.exit_code = Some(code as i32);
                                                    }
                                                }
                                                t.foreground = None;
                                                t.status = None;
                                            }
                                            let in_scope = notify::in_scope(
                                                space.as_deref(),
                                                terminal_space(&terminals, t_addr).as_deref(),
                                            );
                                            let subagent = notify::is_subagent(
                                                terminal_parent(&terminals, t_addr).as_deref(),
                                            );
                                            if pending_removals.is_awaiting(t_addr) || !in_scope || subagent {
                                                // The user closed this tab, or it lives in a
                                                // space this client does not show: a toast and
                                                // a sound would be noise, not news.
                                                log_debug!("finished for {t_addr} not announced: closing it, or another space");
                                            } else {
                                                let t_name = alert_name(&terminals, t_addr);
                                                let alert = notify_mgr.check_finished(t_addr, &t_name, None, is_active, is_focused);
                                                if alert && !is_active {
                                                    unread_alerts.insert(t_addr.to_string(), true);
                                                }
                                            }
                                            needs_render = true;
                                        }
                                        Some(other) => {
                                            // `turn`, `lost`, `restarted`, ... are not used
                                            // here, but naming them is the only way to tell
                                            // "no event" apart from "event this client
                                            // drops". `size` is one resize per pane and would
                                            // only flood the log.
                                            if other != "size" {
                                                log_debug!("event '{other}' for {t_addr} (not handled)");
                                            }
                                        }
                                        None => {}
                                    }
                                }
                            }
                        }
                    }
                } else if frame.channel != 0 && Some(frame.channel) != events_channel {
                    // Several tabs can have a stream open at once, so a channel is
                    // routed by the binding the pool learned from `AttachResult`.
                    // Nothing is guessed from "the channel that arrived first".
                    if pool.is_closed(frame.channel) {
                        // Trailing frame from a channel this client already closed:
                        // its pane is gone and its replay belongs to nobody.
                    } else {
                        let routed = pool
                            .addr_for_channel(frame.channel)
                            .map(str::to_string);
                        match (routed, frame.kind) {
                            (Some(address), KIND_DATA) => {
                                // Flow control: every channel gets its credit, active or
                                // not, or the core stops sending to a background tab.
                                let _ = writer.write_frame(&Frame::credit(
                                    frame.channel,
                                    frame.payload.len() as u32,
                                ));
                                let is_active =
                                    active_addr(&terminals, active_tab_idx) == Some(address.as_str());

                                if is_active {
                                    if let Some(sync) = scan_sync_output(&frame.payload) {
                                        if let Some(pane) = pool.get_mut(&address) {
                                            pane.sync_output_active = sync;
                                            pane.sync_output_start = if sync {
                                                Some(Instant::now())
                                            } else {
                                                None
                                            };
                                        }
                                    }
                                }

                                #[cfg(feature = "bench")]
                                let bench_parse_start = if benchmark { Some(Instant::now()) } else { None };
                                if let Some(pane) = pool.get_mut(&address) {
                                    pane.apply_output(&frame.payload);
                                    if is_active {
                                        pane.last_pty_time = Some(Instant::now());
                                    }
                                }
                                #[cfg(feature = "bench")]
                                if let Some(start) = bench_parse_start {
                                    bench_parse_us =
                                        bench_parse_us.saturating_add(start.elapsed().as_micros() as u64);
                                }

                                // Diagnostic: how the replay is chunked and spaced.
                                #[cfg(feature = "bench")]
                                if let Some(ref path) = bench_path {
                                    let attach = pool.get(&address).and_then(|pane| pane.last_attach_time);
                                    if let Some(age) = attach.map(|t| t.elapsed()) {
                                        if age < Duration::from_secs(4) {
                                            use std::io::Write as _;
                                            if let Ok(mut file) = std::fs::OpenOptions::new()
                                                .create(true)
                                                .append(true)
                                                .open(format!("{path}.chunks"))
                                            {
                                                let _ = writeln!(
                                                    file,
                                                    "{} {}",
                                                    age.as_micros(),
                                                    frame.payload.len()
                                                );
                                            }
                                        }
                                    }
                                }

                                // Only the pane on screen asks for a frame: a background
                                // tab parses its output and cannot slow the one being
                                // read.
                                if is_active {
                                    needs_render = true;
                                }
                            }
                            (Some(address), KIND_CLOSE) => {
                                log_debug!("stream channel {} closed by core ({address})", frame.channel);
                                let was_active =
                                    active_addr(&terminals, active_tab_idx) == Some(address.as_str());
                                pool.release_channel(frame.channel);
                                pool.mark_closed(frame.channel);
                                if was_active {
                                    needs_render = true;
                                }
                            }
                            (Some(_), _) => {}
                            (None, KIND_DATA) => {
                                // The stream can beat the `AttachResult` that names its
                                // tab. Credit the sender and keep the replay in arrival
                                // order until the binding arrives.
                                let _ = writer.write_frame(&Frame::credit(
                                    frame.channel,
                                    frame.payload.len() as u32,
                                ));
                                pool.buffer_early(frame.channel, &frame.payload);
                            }
                            (None, KIND_CLOSE) => {
                                // Nothing to release: it went away before it was bound.
                                pool.mark_closed(frame.channel);
                            }
                            (None, _) => {}
                        }
                    }
                }
            }

            AppEvent::InputEvent(ev) => match ev {
                // The rename editor owns the keyboard while it is open: a name
                // like "pi" must not be typed into whatever runs in the pane.
                CrosstermEvent::Key(key) if tab_rename.is_some() => {
                    needs_render |= handle_rename_key(
                        &mut tab_rename,
                        key,
                        &mut writer,
                        &mut req_counter,
                        &mut terminals,
                    );
                    if tab_rename.is_none() {
                        spaces_doc_dirty = true;
                    }
                }
                CrosstermEvent::Key(key) => {
                    if sidebar.open && sidebar.focus != FocusTarget::Terminal {
                        // The drawer decides what a key means to it, including
                        // the release events Windows sends after every press:
                        // without that, one arrow moved two rows.
                        let route = sidebar::drawer_route(&key);

                        if route == sidebar::DrawerRoute::Ignore {
                            // A release is not a keystroke.
                        } else if route == sidebar::DrawerRoute::Close {
                            sidebar.set_open(false);
                            sidebar.focus = FocusTarget::Terminal;
                            let new_t_cols = calc_term_cols(sidebar.open, &sidebar, cols);
                            resize_active_pane(
                                &mut pool,
                                &terminals,
                                active_tab_idx,
                                &mut writer,
                                &mut pane_sizes,
                                new_t_cols,
                                term_rows,
                            );
                            needs_render = true;
                        } else if route == sidebar::DrawerRoute::SwitchTabs {
                            if let Some(action) = keymap.handle_key(key) {
                                match action {
                                    Action::NextTab => {
                                        if !terminals.is_empty() {
                                            pending_switch =
                                                Some((active_tab_idx + 1) % terminals.len());
                                            needs_render = true;
                                        }
                                    }
                                    Action::PrevTab => {
                                        if !terminals.is_empty() {
                                            pending_switch = Some(
                                                (active_tab_idx + terminals.len() - 1)
                                                    % terminals.len(),
                                            );
                                            needs_render = true;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        } else {
                            match sidebar.handle_key(key) {
                                SidebarAction::None => {}
                                SidebarAction::NeedsRender => needs_render = true,
                                SidebarAction::Status(msg) => {
                                    sidebar.status_msg = Some(msg);
                                    needs_render = true;
                                }
                                SidebarAction::InsertPath(escaped) => {
                                    if let Some(ch) = active_channel(&pool, &terminals, active_tab_idx) {
                                        let frame = Frame::data(ch, escaped.into_bytes());
                                        let _ = writer.write_frame(&frame);
                                    }
                                    sidebar.focus = FocusTarget::Terminal;
                                    needs_render = true;
                                }
                                SidebarAction::OpenEditor(cmd) => {
                                    if let Some(ch) = active_channel(&pool, &terminals, active_tab_idx) {
                                        let frame = Frame::data(ch, cmd.into_bytes());
                                        let _ = writer.write_frame(&frame);
                                    }
                                    sidebar.focus = FocusTarget::Terminal;
                                    needs_render = true;
                                }
                                SidebarAction::CopyClipboard(path) => {
                                    clipboard::copy_to_clipboard(&path);
                                    sidebar.status_msg = Some(format!("Copied: {}", path));
                                    needs_render = true;
                                }
                            }
                        }
                    } else {
                        let prev_prefix = keymap.is_prefix_active();
                        if let Some(action) = keymap.handle_key(key) {
                            match action {
                                Action::ToggleSidebar => {
                                    let open = !sidebar.open;
                                    sidebar.set_open(open);
                                    sidebar.focus = if sidebar.open {
                                        FocusTarget::Sidebar
                                    } else {
                                        FocusTarget::Terminal
                                    };
                                    let new_t_cols = calc_term_cols(sidebar.open, &sidebar, cols);
                                    resize_active_pane(
                                        &mut pool,
                                        &terminals,
                                        active_tab_idx,
                                        &mut writer,
                                        &mut pane_sizes,
                                        new_t_cols,
                                        term_rows,
                                    );
                                    needs_render = true;
                                }
                                Action::FocusSidebar => {
                                    if !sidebar.open {
                                        sidebar.set_open(true);
                                        let new_t_cols = calc_term_cols(sidebar.open, &sidebar, cols);
                                        resize_active_pane(
                                            &mut pool,
                                            &terminals,
                                            active_tab_idx,
                                            &mut writer,
                                            &mut pane_sizes,
                                            new_t_cols,
                                            term_rows,
                                        );
                                    }
                                    sidebar.focus = FocusTarget::Sidebar;
                                    needs_render = true;
                                }
                                Action::FocusTerminal => {
                                    sidebar.focus = FocusTarget::Terminal;
                                    needs_render = true;
                                }
                                Action::SelectTab(idx) => {
                                    // A digit past the last tab means the last one:
                                    // `Ctrl+A` `9` reaches the end with five tabs.
                                    if let Some(idx) = tabstrip::tab_index_for(idx, terminals.len()) {
                                        pending_switch = Some(idx);
                                        needs_render = true;
                                    }
                                }
                                Action::NextTab => {
                                    if !terminals.is_empty() {
                                        pending_switch =
                                            Some((active_tab_idx + 1) % terminals.len());
                                        needs_render = true;
                                    }
                                }
                                Action::PrevTab => {
                                    if !terminals.is_empty() {
                                        pending_switch = Some(
                                            (active_tab_idx + terminals.len() - 1)
                                                % terminals.len(),
                                        );
                                        needs_render = true;
                                    }
                                }
                                Action::NewTerminal => {
                                    request_new_terminal(
                                        &mut writer,
                                        &terminals,
                                        active_tab_idx,
                                        space.as_deref(),
                                        &sidebar.root_path,
                                        &mut req_counter,
                                        &mut pending_new_term,
                                        &mut select_created_until,
                                    );
                                }
                                Action::AcceptPrompt | Action::RejectPrompt => {
                                    // Only while the agent is waiting on a dialog:
                                    // typing into a working agent is garbage.
                                    let blocked = terminals
                                        .get(active_tab_idx)
                                        .and_then(|term| term.status.as_ref())
                                        .map(|status| status.state == "blocked")
                                        .unwrap_or(false);
                                    if !blocked {
                                        log_debug!("prompt answer ignored: the active tab is not blocked");
                                    } else {
                                        let accept = matches!(action, Action::AcceptPrompt);
                                        let address = active_addr(&terminals, active_tab_idx)
                                            .map(str::to_string);
                                        if let Some(pane) = pool.active_mut(address.as_deref()) {
                                            pane.vt.scroll_to_bottom();
                                            if let Some(ch) = pane.channel {
                                                let payload = if accept {
                                                    b"y\r".to_vec()
                                                } else {
                                                    b"n\r".to_vec()
                                                };
                                                log_debug!(
                                                    "answering the blocked prompt with {}",
                                                    if accept { "y" } else { "n" }
                                                );
                                                let _ = writer.write_frame(&Frame::data(ch, payload));
                                            }
                                        }
                                    }
                                }
                                Action::RenameActiveTab => {
                                    if let Some(state) = begin_rename(&terminals, active_tab_idx) {
                                        tab_rename = Some(state);
                                        needs_render = true;
                                    }
                                }
                                Action::CloseActiveTerminal => {
                                    if !terminals.is_empty() && active_tab_idx < terminals.len() {
                                        let closing = terminals[active_tab_idx].clone();
                                        let closing_addr = closing.address.clone();
                                        // Out of the space first, then end or drop it:
                                        // `terminal.rm` only accepts a finished
                                        // terminal, so sending it next to the kill made
                                        // it fail in silence and the tab came back on
                                        // the next start.
                                        for step in close::close_steps(&closing) {
                                            match step {
                                                close::CloseStep::DetachSpace { terminal } => {
                                                    req_counter += 1;
                                                    let labels = tabstrip::single_label(
                                                        close::SPACE_LABEL,
                                                        "",
                                                    );
                                                    let _ = send_framed_rpc(
                                                        &mut writer,
                                                        req_counter,
                                                        "terminal.label",
                                                        serde_json::json!({
                                                            "terminal": terminal,
                                                            "labels": labels
                                                        }),
                                                    );
                                                }
                                                close::CloseStep::Remove { terminal } => {
                                                    send_remove_terminal(
                                                        &mut writer,
                                                        &mut req_counter,
                                                        &terminal,
                                                    );
                                                }
                                                close::CloseStep::Kill { terminal } => {
                                                    req_counter += 1;
                                                    pending_removals.begin(req_counter, &terminal);
                                                    let _ = send_framed_rpc(
                                                        &mut writer,
                                                        req_counter,
                                                        "terminal.kill",
                                                        serde_json::json!({ "terminal": terminal }),
                                                    );
                                                }
                                            }
                                        }

                                        // The tab is gone from this client: its pane
                                        // and its stream go with it.
                                        pane_sizes.remove(&closing_addr);
                                        if let Some(pane) = pool.remove(&closing_addr) {
                                            if let Some(ch) = pane.channel {
                                                log_debug!("CloseActiveTerminal: closing stream channel {}", ch);
                                                let _ = writer.write_frame(&Frame::close(ch));
                                                pool.mark_closed(ch);
                                            }
                                        }

                                        terminals.remove(active_tab_idx);
                                        unread_alerts.remove(&closing_addr);

                                        if terminals.is_empty() {
                                            active_tab_idx = 0;
                                        } else {
                                            let next = active_tab_idx.min(terminals.len() - 1);
                                            active_tab_idx = next;
                                            pending_switch = Some(next);
                                        }
                                        needs_render = true;
                                    }
                                }
                                Action::DetachClient => {
                                    drain_pending_removals(
                                        &mut writer,
                                        &mut req_counter,
                                        &event_rx,
                                        events_channel,
                                        &mut pending_removals,
                                    );
                                    break 'main_loop;
                                }
                                Action::ForceRedraw => {
                                    if let Some(ch) = active_channel(&pool, &terminals, active_tab_idx) {
                                        let t_cols = calc_term_cols(sidebar.open, &sidebar, cols);
                                        let shrunk_cols = t_cols.saturating_sub(1).max(1);
                                        let _ = writer.write_frame(&Frame::resize(ch, shrunk_cols, term_rows));
                                        let _ = writer.write_frame(&Frame::resize(ch, t_cols, term_rows));
                                    }
                                    // Repaint from the grid instead of rebuilding it.
                                    // An inline TUI (Pi, OpenCode) never redraws its
                                    // history, so wiping the mirror or sending 2J
                                    // destroys text that only a core replay could
                                    // restore. Clearing each viewport row keeps the
                                    // grid intact and never touches history.
                                    // Only the viewport rows: the tab bar row gets
                                    // repainted anyway, and starting at 1 left the
                                    // last viewport row uncleared.
                                    let first_term_row = match tab_position {
                                        TabBarPosition::Top => 2u16,
                                        TabBarPosition::Bottom => 1u16,
                                    };
                                    let mut clear = String::with_capacity(16 * term_rows as usize);
                                    for r in first_term_row..first_term_row + term_rows {
                                        clear.push_str(&format!("\x1b[{};1H\x1b[0m\x1b[K", r));
                                    }
                                    let _ = stdout_lock.write_all(clear.as_bytes());
                                    let _ = stdout_lock.flush();
                                    // The cleared rows are repainted from the pane's own
                                    // grid: the pane does not re-attach, keeps its scroll
                                    // offset, and does not wait for a replay that is not
                                    // coming.
                                    let address = active_addr(&terminals, active_tab_idx).map(str::to_string);
                                    if let Some(pane) = pool.active_mut(address.as_deref()) {
                                        pane.has_rendered_first_paint = false;
                                    }
                                    needs_render = true;
                                }
                                Action::ScrollUp(lines) => {
                                    let address = active_addr(&terminals, active_tab_idx).map(str::to_string);
                                    let term_mode = pool
                                        .active(address.as_deref())
                                        .map(|pane| pane.vt.term.mode())
                                        .copied()
                                        .unwrap_or_default();
                                    if term_mode.contains(alacritty_terminal::term::TermMode::ALT_SCREEN) {
                                        if let Some(ch) = active_channel(&pool, &terminals, active_tab_idx) {
                                            let _ = writer.write_frame(&Frame::data(ch, b"\x1b[5~".to_vec()));
                                        }
                                    } else if let Some(pane) = pool.active_mut(address.as_deref()) {
                                        pane.vt.scroll_up(lines);
                                        needs_render = true;
                                    }
                                }
                                Action::ScrollDown(lines) => {
                                    let address = active_addr(&terminals, active_tab_idx).map(str::to_string);
                                    let term_mode = pool
                                        .active(address.as_deref())
                                        .map(|pane| pane.vt.term.mode())
                                        .copied()
                                        .unwrap_or_default();
                                    if term_mode.contains(alacritty_terminal::term::TermMode::ALT_SCREEN) {
                                        if let Some(ch) = active_channel(&pool, &terminals, active_tab_idx) {
                                            let _ = writer.write_frame(&Frame::data(ch, b"\x1b[6~".to_vec()));
                                        }
                                    } else if let Some(pane) = pool.active_mut(address.as_deref()) {
                                        pane.vt.scroll_down(lines);
                                        needs_render = true;
                                    }
                                }
                                Action::Paste => {
                                    let text = clipboard::get_clipboard_image_path().map(|image_path| {
                                        if image_path.contains(' ') {
                                            format!("\"{}\"", image_path)
                                        } else {
                                            image_path
                                        }
                                    });
                                    let text = text.or_else(|| {
                                        clipboard::get_clipboard_text().filter(|t| !t.is_empty())
                                    });
                                    if let Some(text) = text {
                                        // A space with no tab still has a sidebar prompt
                                        // to paste into, so the empty viewport stands in
                                        // for the pane that does not exist.
                                        let address = active_addr(&terminals, active_tab_idx).map(str::to_string);
                                        let present = address
                                            .as_deref()
                                            .map(|address| pool.contains(address))
                                            .unwrap_or(false);
                                        if present {
                                            let pane = pool.active_mut(address.as_deref()).expect("the pane was just found");
                                            do_paste(&mut sidebar, &mut pane.vt, pane.channel, &mut writer, &text);
                                        } else {
                                            let t_cols = calc_term_cols(sidebar.open, &sidebar, cols);
                                            let pane = pool.scratch(t_cols, term_rows, &vt_tx);
                                            do_paste(&mut sidebar, &mut pane.vt, pane.channel, &mut writer, &text);
                                        }
                                        needs_render = true;
                                    }
                                }
                                Action::PassThrough(bytes) => {
                                    let address = active_addr(&terminals, active_tab_idx).map(str::to_string);
                                    if let Some(pane) = pool.active_mut(address.as_deref()) {
                                        pane.vt.scroll_to_bottom();
                                        if let Some(ch) = pane.channel {
                                            let frame = Frame::data(ch, bytes);
                                            let _ = writer.write_frame(&frame);
                                        }
                                    }
                                }
                            }
                        }
                        if keymap.is_prefix_active() != prev_prefix {
                            needs_render = true;
                        }
                    }
                }
                CrosstermEvent::Mouse(mouse_event) => {
                    let term_row_offset = match tab_position {
                        TabBarPosition::Top => 1,
                        TabBarPosition::Bottom => 0,
                    };

                    let sw = if sidebar.open {
                        sidebar.effective_width(cols)
                    } else {
                        0
                    };

                    let tab_bar_row = tabstrip::tab_bar_row(tab_position, rows);
                    let mut tab_bar_handled = false;

                    // The tab bar owns its whole row, sidebar or not: the cards
                    // are drawn across the screen width, so clicking the first
                    // ones is not a sidebar click.
                    if mouse_event.row == tab_bar_row {
                        let click_col = mouse_event.column as usize;
                        let display_offset = pool
                            .active(active_addr(&terminals, active_tab_idx))
                            .map(|pane| pane.vt.display_offset())
                            .unwrap_or(0);
                        let hit = |col: usize| {
                            tabstrip::hit_test_tab(
                                col,
                                &terminals,
                                active_tab_idx,
                                &unread_alerts,
                                display_offset,
                            )
                        };

                        match mouse_event.kind {
                            MouseEventKind::Down(MouseButton::Left) => {
                                tab_bar_handled = true;
                                match hit(click_col) {
                                    Some(idx) => {
                                        // A second click on the same card inside the
                                        // double-click window renames it.
                                        let double_click = last_tab_click
                                            .map(|(at, last_idx)| {
                                                last_idx == idx
                                                    && at.elapsed() < Duration::from_millis(350)
                                            })
                                            .unwrap_or(false);
                                        last_tab_click = Some((Instant::now(), idx));

                                        if double_click {
                                            if let Some(state) = begin_rename(&terminals, idx) {
                                                tab_rename = Some(state);
                                                tab_drag = None;
                                                needs_render = true;
                                            }
                                        } else {
                                            if idx != active_tab_idx {
                                                pending_switch = Some(idx);
                                                needs_render = true;
                                            }
                                            tab_drag = Some(TabDragState {
                                                current_idx: idx,
                                                start_col: mouse_event.column,
                                                moved: false,
                                            });
                                        }
                                    }
                                    None => {
                                        let tabs_end = tabstrip::tabs_end_col(
                                            &terminals,
                                            active_tab_idx,
                                            &unread_alerts,
                                            display_offset,
                                        );
                                        if click_col >= tabs_end
                                            && click_col < tabs_end + tabstrip::NEW_TAB_BUTTON_WIDTH
                                        {
                                            request_new_terminal(
                                                &mut writer,
                                                &terminals,
                                                active_tab_idx,
                                                space.as_deref(),
                                                &sidebar.root_path,
                                                &mut req_counter,
                                                &mut pending_new_term,
                                                &mut select_created_until,
                                            );
                                        } else {
                                            // The right edge of the bar answers a
                                            // blocked agent: same layout the
                                            // renderer used, so the click lands
                                            // where the button was drawn.
                                            let hint_start = tabstrip::drawn_tabs_end(
                                                &terminals,
                                                active_tab_idx,
                                                &unread_alerts,
                                                display_offset,
                                                cols as usize,
                                            ) + 4;
                                            let hint = approve::hint(
                                                &terminals,
                                                hint_start,
                                                cols as usize,
                                            );
                                            if let Some((idx, hint)) = hint {
                                                if hint.is_button_click(click_col) {
                                                    answer_blocked_terminal(
                                                        &mut writer,
                                                        &terminals,
                                                        idx,
                                                        &mut req_counter,
                                                    );
                                                    needs_render = true;
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            MouseEventKind::Down(MouseButton::Right) => {
                                if let Some(idx) = hit(click_col) {
                                    tab_bar_handled = true;
                                    if let Some(state) = begin_rename(&terminals, idx) {
                                        tab_rename = Some(state);
                                        tab_drag = None;
                                        needs_render = true;
                                    }
                                }
                            }
                            MouseEventKind::Drag(MouseButton::Left) => {
                                if let Some(drag) = tab_drag.as_mut() {
                                    tab_bar_handled = true;
                                    // A click jiggles by a column; only a real drag
                                    // reorders.
                                    let travelled = (click_col as i64 - drag.start_col as i64).abs();
                                    if travelled >= 2 {
                                        if let Some(target) = hit(click_col) {
                                            if let Some(new_idx) = tabstrip::move_tab(
                                                &mut terminals,
                                                drag.current_idx,
                                                target,
                                            ) {
                                                drag.current_idx = new_idx;
                                                drag.moved = true;
                                                active_tab_idx = new_idx;
                                                needs_render = true;
                                            }
                                        }
                                    }
                                }
                            }
                            MouseEventKind::Up(MouseButton::Left) => {
                                if let Some(drag) = tab_drag.take() {
                                    tab_bar_handled = true;
                                    // The dragged tab stays active: the stream never
                                    // moved, only its position in the strip.
                                    if drag.moved {
                                        persist_tab_order(&mut terminals, &mut writer, &mut req_counter);
                                        spaces_doc_dirty = true;
                                    }
                                    needs_render = true;
                                }
                            }
                            _ => {}
                        }
                    }

                    if tab_bar_handled {
                        // The click belonged to the strip, not to a pane.
                    } else if sidebar.open && mouse_event.column < sw {
                        match mouse_event.kind {
                            MouseEventKind::ScrollUp => {
                                if sidebar.selected_idx > 0 {
                                    sidebar.selected_idx = sidebar.selected_idx.saturating_sub(2);
                                }
                                needs_render = true;
                            }
                            MouseEventKind::ScrollDown => {
                                let flat_len = sidebar.flattened().len();
                                if flat_len > 0 {
                                    sidebar.selected_idx = (sidebar.selected_idx + 2).min(flat_len - 1);
                                }
                                needs_render = true;
                            }
                            MouseEventKind::Down(MouseButton::Left) => {
                                sidebar.focus = FocusTarget::Sidebar;
                                let click_row = mouse_event.row.saturating_sub(term_row_offset);
                                if click_row >= 1 {
                                    let clicked_idx = sidebar.scroll_offset + (click_row - 1) as usize;
                                    let flat = sidebar.flattened();
                                    if clicked_idx < flat.len() {
                                        if clicked_idx == sidebar.selected_idx {
                                            if flat[clicked_idx].is_dir {
                                                sidebar.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                                            } else {
                                                sidebar.focus = FocusTarget::SidebarMenu;
                                            }
                                        } else {
                                            sidebar.selected_idx = clicked_idx;
                                        }
                                    }
                                }
                                needs_render = true;
                            }
                            _ => {}
                        }
                    } else {
                        // The pane in front owns the mouse: its emulator answers the
                        // mode questions and its channel takes the reports. Clicks
                        // never reach another tab's stream.
                        let address = active_addr(&terminals, active_tab_idx).map(str::to_string);
                        if let Some(pane) = pool.active_mut(address.as_deref()) {
                            let vt = &mut pane.vt;
                            let active_stream_channel = pane.channel;
                            let in_alt_screen = vt.in_alt_screen();
                            let mouse_mode = vt.mouse_mode();
                            let sgr_mouse = vt.sgr_mouse();
                            let is_shift = mouse_event.modifiers.contains(KeyModifiers::SHIFT);

                            // Wheel reporting inside the pane is 1-based and relative to
                            // the pane, not to the hc-tabs window.
                            let pane_col_offset = if sidebar.open { sw as usize + 1 } else { 0 };
                            let pane_col = (mouse_event.column as usize)
                                .saturating_sub(pane_col_offset)
                                .saturating_add(1) as u16;
                            let pane_row = (mouse_event.row as usize)
                                .saturating_sub(term_row_offset as usize)
                                .saturating_add(1) as u16;

                            match mouse_event.kind {
                                MouseEventKind::ScrollUp => {
                                    wheel(vt, &mut writer, active_stream_channel, &WheelArgs {
                                        up: true,
                                        shift: is_shift,
                                        col: pane_col,
                                        row: pane_row,
                                        mouse_mode,
                                        sgr_mouse,
                                        in_alt_screen,
                                    });
                                    needs_render = true;
                                }
                                MouseEventKind::ScrollDown => {
                                    wheel(vt, &mut writer, active_stream_channel, &WheelArgs {
                                        up: false,
                                        shift: is_shift,
                                        col: pane_col,
                                        row: pane_row,
                                        mouse_mode,
                                        sgr_mouse,
                                        in_alt_screen,
                                    });
                                    needs_render = true;
                                }
                                MouseEventKind::Down(MouseButton::Left) => {
                                    {
                                        if sidebar.open {
                                            sidebar.focus = FocusTarget::Terminal;
                                        }
                                        // A program that reports the mouse owns clicks inside
                                        // its pane (Pi's buttons, OpenCode's own tabs). Hold
                                        // Shift to keep the local text selection instead.
                                        mouse_forwarding = mouse_mode && !is_shift;
                                        if mouse_forwarding {
                                            if let Some(ch) = active_stream_channel {
                                                let payload = sgr_mouse_bytes(pane_col, pane_row, 0, false, is_shift);
                                                let _ = writer.write_frame(&Frame::data(ch, payload));
                                            }
                                        } else {
                                            let term_col_offset = if sidebar.open { sw + 1 } else { 0 };
                                            let line_idx = (mouse_event.row.saturating_sub(term_row_offset)) as i32;
                                            let term_col = (mouse_event.column.saturating_sub(term_col_offset)) as usize;
                                            let display_offset = vt.display_offset() as i32;
                                            let grid_line = line_idx - display_offset;
                                            let point = Point::new(Line(grid_line), Column(term_col));
                                            vt.start_selection(point);
                                        }
                                        needs_render = true;
                                    }
                                }
                                MouseEventKind::Drag(MouseButton::Left) => {
                                    if mouse_forwarding {
                                        if let Some(ch) = active_stream_channel {
                                            // Motion with the left button held is button 32.
                                            let payload = sgr_mouse_bytes(pane_col, pane_row, 32, false, is_shift);
                                            let _ = writer.write_frame(&Frame::data(ch, payload));
                                        }
                                    } else {
                                        let term_col_offset = if sidebar.open { sw + 1 } else { 0 };
                                        let line_idx = (mouse_event.row.saturating_sub(term_row_offset)) as i32;
                                        let term_col = (mouse_event.column.saturating_sub(term_col_offset)) as usize;
                                        let display_offset = vt.display_offset() as i32;
                                        let grid_line = line_idx - display_offset;
                                        let point = Point::new(Line(grid_line), Column(term_col));
                                        vt.update_selection(point);
                                    }
                                    needs_render = true;
                                }
                                MouseEventKind::Up(MouseButton::Left) => {
                                    if mouse_forwarding {
                                        if let Some(ch) = active_stream_channel {
                                            let payload = sgr_mouse_bytes(pane_col, pane_row, 0, true, is_shift);
                                            let _ = writer.write_frame(&Frame::data(ch, payload));
                                        }
                                        mouse_forwarding = false;
                                    } else {
                                        // Dropping the drag near the right edge of a row the
                                        // terminal wrapped: extend to the end of the logical
                                        // line, or the copy holds only what fitted on screen.
                                        let t_cols = calc_term_cols(sidebar.open, &sidebar, cols);
                                        let last_col = t_cols.saturating_sub(1);
                                        let term_col = mouse_event
                                            .column
                                            .saturating_sub(if sidebar.open { sw + 1 } else { 0 }) as u16;
                                        if term_col + 2 >= last_col {
                                            let display_offset = vt.display_offset() as i32;
                                            let mut end_line =
                                                mouse_event.row.saturating_sub(term_row_offset) as i32
                                                    - display_offset;
                                            let mut extended = false;
                                            while end_line >= 0 && vt.row_wraps(end_line) {
                                                end_line += 1;
                                                extended = true;
                                            }
                                            if extended {
                                                vt.update_selection(Point::new(
                                                    Line(end_line),
                                                    Column(last_col as usize),
                                                ));
                                                log_debug!("selection extended past wrapped rows to line {end_line}");
                                            }
                                        }
                                        if let Some(text) = vt.finish_selection() {
                                            if !text.is_empty() {
                                                clipboard::copy_to_clipboard(&text);
                                            }
                                        }
                                    }
                                    needs_render = true;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                CrosstermEvent::Resize(new_cols, new_rows) => {
                    cols = new_cols;
                    rows = new_rows;
                    term_rows = rows.saturating_sub(1).max(1);
                    log_debug!("Resize event: cols={}, rows={}, term_rows={}", cols, rows, term_rows);
                    // Only the pane on screen is resized. A background tab takes the
                    // new geometry when it is switched to, so its program is not made
                    // to reflow for a window it is not filling.
                    let new_t_cols = calc_term_cols(sidebar.open, &sidebar, cols);
                    resize_active_pane(
                        &mut pool,
                        &terminals,
                        active_tab_idx,
                        &mut writer,
                        &mut pane_sizes,
                        new_t_cols,
                        term_rows,
                    );
                    needs_render = true;
                }
                CrosstermEvent::FocusGained => {
                    is_focused = true;
                    if let Some(ch) = active_channel(&pool, &terminals, active_tab_idx) {
                        let _ = writer.write_frame(&Frame::new(ch, KIND_FOCUS, vec![1]));
                    }
                }
                CrosstermEvent::FocusLost => {
                    is_focused = false;
                    if let Some(ch) = active_channel(&pool, &terminals, active_tab_idx) {
                        let _ = writer.write_frame(&Frame::new(ch, KIND_FOCUS, vec![0]));
                    }
                }
                CrosstermEvent::Paste(text) => {
                    let address = active_addr(&terminals, active_tab_idx).map(str::to_string);
                    let present = address
                        .as_deref()
                        .map(|address| pool.contains(address))
                        .unwrap_or(false);
                    if present {
                        let pane = pool.active_mut(address.as_deref()).expect("the pane was just found");
                        do_paste(&mut sidebar, &mut pane.vt, pane.channel, &mut writer, &text);
                    } else {
                        let t_cols = calc_term_cols(sidebar.open, &sidebar, cols);
                        let pane = pool.scratch(t_cols, term_rows, &vt_tx);
                        do_paste(&mut sidebar, &mut pane.vt, pane.channel, &mut writer, &text);
                    }
                    needs_render = true;
                }
            },

            AppEvent::VtEvent(vte) => match vte {
                // The pane that produced the event answers it, not whichever tab
                // happens to be in front: a background program that asks for a reply
                // gets it on its own stream.
                VtEvent::PtyWrite(address, s) => {
                    if let Some(pane) = pool.get(&address) {
                        if let Some(ch) = pane.channel {
                            let kind = if pane.automatic_input {
                                KIND_AUTOMATIC_INPUT
                            } else {
                                KIND_DATA
                            };
                            let frame = Frame::new(ch, kind, s.into_bytes());
                            let _ = writer.write_frame(&frame);
                        }
                    }
                }
                VtEvent::Bell(address) => {
                    let is_active =
                        active_addr(&terminals, active_tab_idx) == Some(address.as_str());
                    let name = alert_name(&terminals, &address);
                    if notify_mgr.check_bell(&name, is_active, is_focused) {
                        let _ = stdout_lock.write_all(b"\x07");
                        let _ = stdout_lock.flush();
                    }
                }
                VtEvent::Title(address, title) => {
                    if let Some(term) = terminals.iter_mut().find(|term| term.address == address) {
                        term.title = title;
                        // The title is what the tab card shows.
                        needs_render = true;
                    }
                }
            },

            AppEvent::ToastAction(action) => {
                // The toast's button: answer the agent through the core. Going
                // through the pane's stream would only work for the tab that
                // happens to be loaded in the view.
                if let Some(address) = action.strip_prefix("accept:") {
                    let blocked = terminals
                        .iter()
                        .find(|term| term.address == address)
                        .and_then(|term| term.status.as_ref())
                        .map(|status| status.state == "blocked")
                        .unwrap_or(false);
                    if !blocked {
                        log_debug!("toast answer for {address} ignored: it is not blocked any more");
                    } else {
                        log_debug!("answering the blocked prompt of {address} from its notification");
                        req_counter += 1;
                        let _ = send_framed_rpc(
                            &mut writer,
                            req_counter,
                            "terminal.keys",
                            serde_json::json!({ "terminal": address, "keys": ["y", "enter"] }),
                        );
                    }
                }
            }

            AppEvent::PipeError(e) => {
                eprintln!("[hc-tabs] Reader thread error: {}", e);
                break 'main_loop;
            }
        }

                // The one tab switch: a resident tab is reused exactly as it was
                // left, anything else attaches. The tab was already mutated by the
                // event that asked for it (a new tab was pushed, a removed one is
                // gone), so the index is the one to bring to the front now.
                if let Some(target) = pending_switch.take() {
                    if target < terminals.len() {
                        let from = terminals
                            .get(active_tab_idx)
                            .map(|term| term.address.clone());
                        let t_cols = calc_term_cols(sidebar.open, &sidebar, cols);
                        activate_tab(
                            TabSwitch {
                                pool: &mut pool,
                                terminals: &terminals,
                                pane_sizes: &mut pane_sizes,
                                vt_tx: &vt_tx,
                                writer: &mut writer,
                                req_counter: &mut req_counter,
                                t_cols,
                                term_rows,
                            },
                            from.as_deref(),
                            target,
                        );
                        active_tab_idx = target;
                        // A different pane owns the screen: nothing on it can be
                        // diffed against what the previous tab left there.
                        renderer.invalidate();
                        unread_alerts.remove(&terminals[target].address);
                        sync_sidebar_root(&mut sidebar, terminals.get(target));
                        needs_render = true;
                    }
                }

        if spaces_doc_dirty
            && doc_list_pending.is_none()
            && doc_get_pending.is_none()
            && doc_set_pending.is_none()
        {
            spaces_doc_dirty = false;
            req_counter += 1;
            doc_list_pending = Some(req_counter);
            let _ = send_framed_rpc(
                &mut writer,
                req_counter,
                "terminal.list",
                serde_json::json!({ "all": false }),
            );
        }

        if needs_render {
            dirty = true;
            if dirty_start.is_none() {
                dirty_start = Some(Instant::now());
            }
        }

        ev_opt = event_rx.try_recv().ok();
    }
}
}

    session_lock::release(&lock_dir, space.as_deref());

    #[cfg(feature = "bench")]
    if let Some(ref path) = bench_path {
        bench_dump(path, &bench_samples);
    }

    Ok(())
}



