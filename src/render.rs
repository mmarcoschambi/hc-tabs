use std::io::Write;

use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, NamedColor};

use crate::approve;
use crate::protocol::types::Terminal;
use crate::sidebar::{FocusTarget, PromptMode, Sidebar};
use crate::vt::VtEmulator;
use crate::width::display_width;

/// Columns the "+ new tab" button occupies once drawn: `" + "` plus the gap after it.
pub const NEW_TAB_WIDTH: usize = 4;

/// Visible columns of the sidebar header: the icon, the directory name, the pin and
/// the focus tag, with the SGR escapes ignored.
///
/// Measuring the rendered string instead counted `\x1b[36m` and `\x1b[0m` as seven
/// glyphs, so focusing the sidebar pulled the right border seven columns to the left.
pub fn sidebar_header_width(root_name: &str, pinned: bool, focused: bool) -> usize {
    display_width("📁 ")
        + display_width(root_name)
        + if pinned { 1 + display_width("📌") } else { 0 }
        + if focused { 1 + display_width("[F]") } else { 0 }
}

/// Whether the "+" button still fits after `used` columns of tabs on a bar of `cols`
/// columns. The check has to reserve exactly what the button writes.
pub fn new_tab_fits(used: usize, cols: usize) -> bool {
    used + NEW_TAB_WIDTH <= cols
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TabBarPosition {
    Top,
    Bottom,
}

/// The SGR state the viewport renderer has already sent to the terminal.
///
/// Emitting `ESC [ 0 m` plus every flag and both colours for every cell made a
/// plain text frame cost ~15 bytes per character, and ConPTY plus Windows
/// Terminal parse each of those escapes in their VT state machine. A run of
/// cells that look the same now costs a single escape block.
#[derive(Clone, Copy, PartialEq, Eq)]
struct CellStyle {
    flags: Flags,
    fg: Color,
    bg: Color,
    selected: bool,
}

impl CellStyle {
    /// The state `ESC [ 0 m` leaves behind: no flags, default colours, no
    /// selection. Escapes that reset only need to record this, and a cell that
    /// wants it needs no escape at all when it is already in effect.
    const PLAIN: Self = Self {
        flags: Flags::empty(),
        fg: Color::Named(NamedColor::Foreground),
        bg: Color::Named(NamedColor::Background),
        selected: false,
    };
}

/// Only these flags ever reach the terminal, so only they can make two cells
/// look different.
const PAINTED_FLAGS: Flags = Flags::BOLD
    .union(Flags::DIM)
    .union(Flags::ITALIC)
    .union(Flags::UNDERLINE)
    .union(Flags::INVERSE);

pub struct TabItem<'a> {
    pub terminal: &'a Terminal,
    pub unread_alert: bool,
    pub is_active: bool,
}

/// The tab being renamed right now.
///
/// The editor lives in the main loop; the renderer only needs to know which card
/// to replace and with what, so an empty buffer is still drawn (the caret has to
/// be visible on a fresh rename).
#[derive(Clone, Copy)]
pub struct TabRenameView<'a> {
    pub tab_idx: usize,
    pub buffer: &'a str,
}

pub fn calc_tab_width(name: &str, is_active: bool, unread_alert: bool, display_offset: usize) -> usize {
    let name_len = display_width(&name);
    let icon_width = if unread_alert { 2 } else { 1 };
    let base = 2 + icon_width + 1 + name_len + 2; // "  " + icon + " " + name + "  "
    if is_active && display_offset > 0 {
        let badge_len = format!(" [+{} lines]", display_offset).len();
        base + badge_len
    } else {
        base
    }
}

pub fn resolve_tab_icon(tab: &TabItem) -> (&'static str, &'static str) {
    if tab.unread_alert {
        return ("💥", "\x1b[38;2;239;68;68m");
    }

    let agent = tab.terminal.labels.get("herdr.agent").map(|s| s.as_str());
    let status_state = tab.terminal.status.as_ref().map(|s| s.state.as_str());

    let (icon, default_color) = match agent {
        Some("agy") => ("✦", "\x1b[38;2;167;139;250m"),      // Violet spark
        Some("opencode") => ("⌥", "\x1b[38;2;96;165;250m"),  // Blue option
        Some("pi") => ("π", "\x1b[38;2;244;114;182m"),       // Pink Pi
        _ => {
            // Only names this client recognises on purpose. The display name is a user
            // label, so sniffing it for personal tab names never belonged here.
            let name_lower = tab.terminal.display_name().to_lowercase();
            if name_lower.contains("agy") {
                ("✦", "\x1b[38;2;167;139;250m")
            } else {
                ("❯", "\x1b[38;2;74;222;128m") // Green prompt
            }
        }
    };

    match status_state {
        Some("working") => (icon, "\x1b[38;2;250;204;21m"), // Yellow
        Some("done") => (icon, "\x1b[38;2;74;222;128m"),    // Green
        Some("error") => ("✖", "\x1b[38;2;239;68;68m"),     // Red
        Some("blocked") => ("?", "\x1b[38;2;232;121;249m"),  // Magenta
        _ => (icon, default_color),
    }
}

/// Write `count` spaces without allocating a fresh `String` per row.
fn write_blanks<W: Write>(writer: &mut W, count: usize) -> std::io::Result<()> {
    const BLANKS: &str = "                                                                ";
    let mut left = count;
    while left > 0 {
        let chunk = left.min(BLANKS.len());
        writer.write_all(&BLANKS.as_bytes()[..chunk])?;
        left -= chunk;
    }
    Ok(())
}

/// Append `text` to `line` until `count` characters are reached and return the
/// new count. Truncation counts columns, not characters: a folder row starts with a
/// two-column icon, and counting it as one pushed every row's border one column right.
pub fn push_truncated(line: &mut String, text: &str, mut count: usize, max: usize) -> usize {
    for ch in text.chars() {
        let step = crate::width::char_width(ch);
        if count + step > max {
            break;
        }
        line.push(ch);
        count += step;
    }
    count
}

/// FNV-1a over the bytes a row (or the tab bar) would write.
///
/// The frame emits only what differs from what the terminal already shows, so
/// this is the comparison key: a keystroke changes one row, the other 33 stay
/// untouched, and ConPTY #2 no longer receives a half-rewritten screen it can
/// flush at any moment.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub struct Renderer {
    pub position: TabBarPosition,
    /// One fingerprint per viewport row of the frame already painted. Empty (or
    /// a different length) means "the terminal is not showing this grid".
    painted_rows: Vec<u64>,
    painted_cols: u16,
    painted_term_rows: u16,
    tab_bar: Option<u64>,
    sidebar: Option<u64>,
    sidebar_width: u16,
    /// True while a context menu or the preview covers the grid: the rows under
    /// it must be repainted when it closes.
    overlays: bool,
    /// Bench only: viewport rows this frame emitted and skipped.
    pub emitted_rows: u32,
    pub skipped_rows: u32,
    /// True until the next frame blanks the viewport first. ConPTY #2 does not
    /// guarantee that a frame is applied atomically, so the leading bytes of the
    /// frame after a switch erase every row: whatever lands late can only leave
    /// blanks on screen, never the previous tab's text.
    clear_first: bool,
}

impl Default for Renderer {
    fn default() -> Self {
        Self {
            position: TabBarPosition::Top,
            painted_rows: Vec::new(),
            painted_cols: 0,
            painted_term_rows: 0,
            tab_bar: None,
            sidebar: None,
            sidebar_width: 0,
            overlays: false,
            emitted_rows: 0,
            skipped_rows: 0,
            clear_first: true,
        }
    }
}

impl Renderer {
    pub fn new(position: TabBarPosition) -> Self {
        Self {
            position,
            ..Default::default()
        }
    }

    /// Forget what the terminal shows so the next frame repaints everything.
    ///
    /// Called when the screen stops belonging to this view (a tab switch empties
    /// the emulator and replays another pane), and by the geometry checks.
    pub fn invalidate(&mut self) {
        self.clear_first = true;
        self.painted_rows.clear();
        self.painted_cols = 0;
        self.painted_term_rows = 0;
        self.tab_bar = None;
        self.sidebar = None;
    }

    pub fn render_frame<W: Write>(
        &mut self,
        writer: &mut W,
        vt: &VtEmulator,
        tabs: &[TabItem],
        sidebar: Option<&Sidebar>,
        cols: u16,
        rows: u16,
        is_prefix: bool,
        rename: Option<TabRenameView<'_>>,
    ) -> std::io::Result<()> {
        self.emitted_rows = 0;
        self.skipped_rows = 0;

        // Begin synchronized update (CSI ? 2026 h)
        write!(writer, "\x1b[?2026h\x1b[?25l")?;

        let (tab_row, term_row_offset) = match self.position {
            TabBarPosition::Top => (1, 2),
            TabBarPosition::Bottom => (rows, 1),
        };

        let term_rows = rows.saturating_sub(1).max(1);

        let content = vt.term.renderable_content();
        let display_offset = content.display_offset as i32;

        let overlays_active = sidebar.map_or(false, |sb| {
            sb.open
                && matches!(
                    sb.focus,
                    FocusTarget::SidebarMenu | FocusTarget::Preview
                )
        });
        if overlays_active != self.overlays {
            // The box is gone: whatever it covered has to be painted again.
            self.painted_rows.clear();
            self.overlays = overlays_active;
        }

        // 1. Render Tab Bar. Its bytes carry the active card, the [+N lines]
        //    badge, the prefix pill and every status icon, so comparing them is
        //    enough: no per-field bookkeeping that could go stale.
        let mut buf: Vec<u8> = Vec::with_capacity(cols as usize * 4 + 64);
        write!(buf, "\x1b[{};1H\x1b[48;2;13;14;18m\x1b[2K\x1b[0m", tab_row)?;
        self.render_tab_bar(&mut buf, tabs, cols, content.display_offset, is_prefix, rename)?;
        let tab_hash = fnv1a(&buf);
        if self.tab_bar != Some(tab_hash) {
            writer.write_all(&buf)?;
            self.tab_bar = Some(tab_hash);
        }
        buf.clear();

        // Sidebar geometry
        let (sw, term_col_offset) = if let Some(sb) = sidebar {
            if sb.open {
                let width = sb.effective_width(cols);
                (width, width + 1)
            } else {
                (0, 0)
            }
        } else {
            (0, 0)
        };

        // Opening or closing the sidebar moves the terminal area: every row
        // payload changes columns, so the cache is meaningless.
        if sw != self.sidebar_width {
            self.painted_rows.clear();
            self.sidebar = None;
            self.sidebar_width = sw;
        }

        // 2. Render Sidebar if open, also diffed: it is a whole panel and it
        //    only changes when the tree, the filter or the focus does.
        if sw > 0 {
            if let Some(sb) = sidebar {
                self.render_sidebar(&mut buf, sb, sw, term_row_offset, term_rows)?;
                let hash = fnv1a(&buf);
                if self.sidebar != Some(hash) {
                    writer.write_all(&buf)?;
                    self.sidebar = Some(hash);
                }
                buf.clear();
            }
        }

        // 3. Render Terminal Viewport, row by row, skipping the rows the
        //    terminal already shows. Each row payload is self-contained: it
        //    starts with an absolute cursor move and ends by clearing the tail
        //    of that row, so a skipped row cannot be disturbed by its
        //    neighbours and a row that only lost cells still gets erased.
        if term_col_offset + 1 <= cols && term_rows > 0 {
            let start_row = term_row_offset;
            let end_row = term_row_offset + term_rows;
            let row_count = term_rows as usize;
            if self.painted_cols != cols || self.painted_term_rows != term_rows {
                self.painted_rows.clear();
                self.painted_cols = cols;
                self.painted_term_rows = term_rows;
            }
            if self.painted_rows.len() != row_count {
                // 0 is the "never painted" sentinel: a real payload always has
                // bytes, so its hash is never 0.
                self.painted_rows = vec![0; row_count];
            }

            if self.clear_first {
                // One erase per viewport row, before any content: a frame that is
                // applied in pieces can never leave the old tab's glyphs behind.
                for row in start_row..end_row {
                    write!(writer, "\x1b[{};{}H\x1b[0m\x1b[K", row, term_col_offset + 1)?;
                }
                self.clear_first = false;
            }

            let mut row_buf: Vec<u8> = Vec::with_capacity(cols as usize * 4 + 32);
            let mut current_row: Option<u16> = None;
            let mut current_index: usize = 0;
            let mut cur_col: u16 = term_col_offset;
            let mut cur_style: Option<CellStyle> = None;
            // A row only gets its absolute move when its first painted cell
            // arrives: rows that start with blanks (every indented TUI line)
            // used to skip it, so their text landed wherever the previous row
            // left the cursor.
            let mut row_positioned = false;

            for cell in content.display_iter {
                let screen_line = cell.point.line.0 + display_offset;
                if screen_line < 0 || screen_line >= term_rows as i32 {
                    continue;
                }

                let row = (screen_line as u16) + term_row_offset;
                let col = cell.point.column.0 as u16 + 1 + term_col_offset;

                if col > cols {
                    continue;
                }

                // The second half of a wide glyph is a spacer cell: drawing it
                // would emit an extra space and shift the rest of the row.
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                    || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    continue;
                }
                let is_wide_char = cell.flags.contains(Flags::WIDE_CHAR);

                let is_selected = content
                    .selection
                    .as_ref()
                    .map(|s| s.contains(cell.point))
                    .unwrap_or(false);

                let is_default_bg = matches!(cell.bg, Color::Named(NamedColor::Background));

                let is_plain_space = cell.c == ' '
                    && is_default_bg
                    && !is_selected
                    && !cell.flags.contains(Flags::INVERSE)
                    && !cell.flags.contains(Flags::UNDERLINE);

                if current_row != Some(row) {
                    if let Some(done) = current_row {
                        self.flush_row(writer, done, current_index, term_col_offset + 1, &mut row_buf)?;
                    }
                    current_row = Some(row);
                    current_index = screen_line as usize;
                    cur_col = term_col_offset;
                    cur_style = None;
                    row_positioned = false;
                }

                if is_plain_space {
                    continue;
                }

                if !row_positioned {
                    write!(row_buf, "\x1b[{};{}H", row, term_col_offset + 1)?;
                    row_positioned = true;
                }

                if col != cur_col + 1 {
                    if cur_style != Some(CellStyle::PLAIN) {
                        row_buf.extend_from_slice(b"\x1b[0m");
                        cur_style = Some(CellStyle::PLAIN);
                    }
                    if col > cur_col + 1 && col - cur_col <= 4 {
                        for _ in 0..(col - cur_col - 1) {
                            row_buf.push(b' ');
                        }
                    } else {
                        // A wide blank span (Pi's chat plus its right-hand
                        // panels). Erase to the end of the row first: the cells
                        // skipped by the jump would otherwise keep the previous
                        // frame's text.
                        write!(row_buf, "\x1b[K\x1b[{};{}H", row, col)?;
                    }
                }

                // Apply attributes, but only when they differ from the style
                // already in effect: a run of same-styled cells costs one
                // escape block instead of one per character.
                // The last cell of a row the terminal wrapped: the text goes on
                // in the next row, and a copy pasted here silently loses the
                // rest. A slightly lifted background marks "this line continues"
                // without hiding the character under it.
                let continues = cell.flags.contains(Flags::WRAPLINE) && col == cols;
                let style = CellStyle {
                    flags: cell.flags & PAINTED_FLAGS,
                    fg: cell.fg,
                    bg: if continues {
                        Color::Spec(alacritty_terminal::vte::ansi::Rgb {
                            r: 58,
                            g: 61,
                            b: 76,
                        })
                    } else {
                        cell.bg
                    },
                    selected: is_selected,
                };
                if cur_style != Some(style) {
                    if style == CellStyle::PLAIN {
                        // A reset alone *is* the plain style, so the flags and
                        // the two default colours need no escape of their own.
                        row_buf.extend_from_slice(b"\x1b[0m");
                    } else {
                        row_buf.extend_from_slice(b"\x1b[0m");
                        if style.flags.contains(Flags::BOLD) {
                            row_buf.extend_from_slice(b"\x1b[1m");
                        }
                        if style.flags.contains(Flags::DIM) {
                            row_buf.extend_from_slice(b"\x1b[2m");
                        }
                        if style.flags.contains(Flags::ITALIC) {
                            row_buf.extend_from_slice(b"\x1b[3m");
                        }
                        if style.flags.contains(Flags::UNDERLINE) {
                            row_buf.extend_from_slice(b"\x1b[4m");
                        }
                        if style.flags.contains(Flags::INVERSE) || style.selected {
                            row_buf.extend_from_slice(b"\x1b[7m");
                        }

                        let mut sink = std::mem::take(&mut row_buf);
                        self.write_color(&mut sink, style.fg, true)?;
                        self.write_color(&mut sink, style.bg, false)?;
                        row_buf = sink;
                    }
                    cur_style = Some(style);
                }

                let mut encoded = [0u8; 4];
                row_buf.extend_from_slice(cell.c.encode_utf8(&mut encoded).as_bytes());
                // A wide glyph advances two columns, so the next grid cell is at
                // col + 2 and must be treated as contiguous instead of a gap.
                cur_col = if is_wide_char { col + 1 } else { col };
            }

            if let Some(done) = current_row {
                self.flush_row(writer, done, current_index, term_col_offset + 1, &mut row_buf)?;
            }
        }

        // 4. Overlays (Context Menu, Preview)
        if let Some(sb) = sidebar {
            if sb.open {
                if sb.focus == FocusTarget::SidebarMenu {
                    self.render_context_menu(writer, sb, sw, term_row_offset, cols)?;
                } else if sb.focus == FocusTarget::Preview {
                    if let Some(ref lines) = sb.preview_content {
                        self.render_preview(writer, lines, sw, term_row_offset, cols, rows)?;
                    }
                }
            }
        }

        // 5. Position Cursor
        if let Some(sb) = sidebar {
            if sb.open && sb.focus != FocusTarget::Terminal {
                if let FocusTarget::Prompt(_) = sb.focus {
                    let bottom_row = term_row_offset + term_rows - 1;
                    let cursor_col = (sb.prompt_input.len() + 12).min(sw as usize) as u16;
                    write!(writer, "\x1b[{};{}H\x1b[?25h", bottom_row, cursor_col)?;
                } else {
                    write!(writer, "\x1b[?25l")?;
                }
            } else if content.display_offset > 0 {
                write!(writer, "\x1b[?25l")?;
            } else {
                let cursor_row = content.cursor.point.line.0 as u16 + term_row_offset;
                let cursor_col = content.cursor.point.column.0 as u16 + 1 + term_col_offset;
                if cursor_col <= cols && cursor_row <= rows {
                    write!(writer, "\x1b[{};{}H\x1b[?25h", cursor_row, cursor_col)?;
                }
            }
        } else if content.display_offset > 0 {
            write!(writer, "\x1b[?25l")?;
        } else {
            let cursor_row = content.cursor.point.line.0 as u16 + term_row_offset;
            let cursor_col = content.cursor.point.column.0 as u16 + 1 + term_col_offset;
            if cursor_col <= cols && cursor_row <= rows {
                write!(writer, "\x1b[{};{}H\x1b[?25h", cursor_row, cursor_col)?;
            }
        }

        // End synchronized update (CSI ? 2026 l)
        write!(writer, "\x1b[?2026l")?;
        writer.flush()?;

        Ok(())
    }

    /// Emit one viewport row unless the terminal is already showing it.
    fn flush_row<W: Write>(
        &mut self,
        writer: &mut W,
        row: u16,
        index: usize,
        col0: u16,
        buf: &mut Vec<u8>,
    ) -> std::io::Result<()> {
        if buf.is_empty() {
            write!(buf, "\x1b[{};{}H\x1b[0m\x1b[K", row, col0)?;
        } else {
            buf.extend_from_slice(b"\x1b[0m\x1b[K");
        }

        let hash = fnv1a(buf);
        let changed = self.overlays
            || match self.painted_rows.get(index) {
                Some(painted) => *painted != hash,
                None => true,
            };
        if changed {
            self.emitted_rows += 1;
            writer.write_all(buf)?;
            if index >= self.painted_rows.len() {
                self.painted_rows.resize(index + 1, 0);
            }
            self.painted_rows[index] = hash;
        } else {
            self.skipped_rows += 1;
        }

        buf.clear();
        Ok(())
    }

    fn render_sidebar<W: Write>(
        &self,
        writer: &mut W,
        sidebar: &Sidebar,
        sw: u16,
        term_row_offset: u16,
        term_rows: u16,
    ) -> std::io::Result<()> {
        let flattened = sidebar.flattened();
        let is_focused = sidebar.focus != FocusTarget::Terminal;

        let root_name = sidebar
            .root_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| sidebar.root_path.to_string_lossy().to_string());

        let pin_char = if sidebar.is_pinned { " 📌" } else { "" };
        let focus_tag = if is_focused { " \x1b[36m[F]\x1b[0m" } else { "" };

        // Row 0: Root directory title
        write!(writer, "\x1b[{};1H\x1b[0m", term_row_offset)?;
        let header = format!("📁 {}{}{}", root_name, pin_char, focus_tag);
        let header_visible_len = sidebar_header_width(&root_name, sidebar.is_pinned, is_focused);
        write!(writer, "\x1b[1;34m{}\x1b[0m", header)?;
        if header_visible_len < sw as usize {
            write_blanks(writer, sw as usize - header_visible_len)?;
        }
        write!(writer, "\x1b[90m│\x1b[0m")?;

        // Rows 1..term_rows - 1: Files and directories
        let content_rows = (term_rows as usize).saturating_sub(2);
        let visible_items = &flattened;

        // Auto adjust scroll offset to keep selected_idx visible
        let scroll_offset = if sidebar.selected_idx < sidebar.scroll_offset {
            sidebar.selected_idx
        } else if sidebar.selected_idx >= sidebar.scroll_offset + content_rows && content_rows > 0 {
            sidebar.selected_idx - content_rows + 1
        } else {
            sidebar.scroll_offset
        };

        // One reused buffer for the whole frame: every row used to allocate an
        // indent, a formatted string, a truncated copy and a pad.
        let mut line = String::with_capacity(sw as usize + 8);
        for r in 0..content_rows {
            let row_idx = scroll_offset + r;
            let current_row = term_row_offset + 1 + r as u16;
            write!(writer, "\x1b[{};1H\x1b[0m", current_row)?;

            if let Some(item) = visible_items.get(row_idx) {
                let is_selected = row_idx == sidebar.selected_idx && is_focused;
                let icon = if item.is_dir {
                    if item.is_expanded { "📂 " } else { "📁 " }
                } else {
                    "   "
                };

                line.clear();
                let mut written = 0;
                for _ in 0..item.depth.min(6) {
                    written = push_truncated(&mut line, "  ", written, sw as usize);
                }
                written = push_truncated(&mut line, icon, written, sw as usize);
                written = push_truncated(&mut line, &item.name, written, sw as usize);

                if is_selected {
                    write!(writer, "\x1b[7m{}", line)?;
                } else if item.is_dir {
                    write!(writer, "\x1b[1;36m{}", line)?;
                } else {
                    write!(writer, "{}", line)?;
                }
                write_blanks(writer, (sw as usize).saturating_sub(written))?;
                if is_selected || item.is_dir {
                    write!(writer, "\x1b[0m")?;
                }
            } else {
                write_blanks(writer, sw as usize)?;
            }

            write!(writer, "\x1b[90m│\x1b[0m")?;
        }

        // Bottom row: Prompt, filter, or status
        let bottom_row = term_row_offset + term_rows - 1;
        write!(writer, "\x1b[{};1H\x1b[0m", bottom_row)?;
        line.clear();
        let sgr = match sidebar.focus {
            FocusTarget::Prompt(PromptMode::Filter) => {
                let written = push_truncated(&mut line, "/", 0, sw as usize);
                push_truncated(&mut line, &sidebar.prompt_input, written, sw as usize);
                "\x1b[7;33m"
            }
            FocusTarget::Prompt(PromptMode::NewFile) => {
                let written = push_truncated(&mut line, "New file: ", 0, sw as usize);
                push_truncated(&mut line, &sidebar.prompt_input, written, sw as usize);
                "\x1b[7;32m"
            }
            FocusTarget::Prompt(PromptMode::NewFolder) => {
                let written = push_truncated(&mut line, "New dir: ", 0, sw as usize);
                push_truncated(&mut line, &sidebar.prompt_input, written, sw as usize);
                "\x1b[7;32m"
            }
            FocusTarget::Prompt(PromptMode::Rename) => {
                let written = push_truncated(&mut line, "Rename: ", 0, sw as usize);
                push_truncated(&mut line, &sidebar.prompt_input, written, sw as usize);
                "\x1b[7;33m"
            }
            FocusTarget::Prompt(PromptMode::ConfirmDelete) => {
                push_truncated(&mut line, "Delete? [y/N]", 0, sw as usize);
                "\x1b[7;31m"
            }
            _ => {
                if let Some(ref st) = sidebar.status_msg {
                    push_truncated(&mut line, st, 0, sw as usize);
                    "\x1b[33m"
                } else if !sidebar.filter().is_empty() {
                    let written = push_truncated(&mut line, "[🔍 ", 0, sw as usize);
                    let written = push_truncated(&mut line, sidebar.filter(), written, sw as usize);
                    push_truncated(&mut line, "]", written, sw as usize);
                    "\x1b[36m"
                } else {
                    ""
                }
            }
        };
        if sgr.is_empty() {
            write_blanks(writer, sw as usize)?;
        } else {
            write!(writer, "{}{}", sgr, line)?;
            write_blanks(writer, (sw as usize).saturating_sub(display_width(&line)))?;
            write!(writer, "\x1b[0m")?;
        }
        write!(writer, "\x1b[90m│\x1b[0m")?;

        Ok(())
    }

    fn render_context_menu<W: Write>(
        &self,
        writer: &mut W,
        sidebar: &Sidebar,
        sw: u16,
        term_row_offset: u16,
        _cols: u16,
    ) -> std::io::Result<()> {
        let menu_items = [
            "1. Insert path in terminal",
            "2. Open in nvim",
            "3. New file...",
            "4. New folder...",
            "5. Rename...",
            "6. Delete (with confirm)",
            "7. Copy path to clipboard",
            "8. Quick preview (p)",
        ];

        let menu_w = 30.min(sw + 10);
        let start_row = term_row_offset + 2;
        let start_col = 3;

        write!(writer, "\x1b[{};{}H\x1b[1;37;44m┌{:─<width$}┐\x1b[0m", start_row, start_col, "", width = (menu_w as usize).saturating_sub(2))?;
        for (i, opt) in menu_items.iter().enumerate() {
            let row = start_row + 1 + i as u16;
            write!(writer, "\x1b[{};{}H", row, start_col)?;
            let text_pad = (menu_w as usize).saturating_sub(opt.len() + 3);
            if i == sidebar.menu_selected_idx {
                write!(writer, "\x1b[1;30;47m│ > {}{}\x1b[0m", opt, " ".repeat(text_pad))?;
            } else {
                write!(writer, "\x1b[37;40m│   {}{}\x1b[0m", opt, " ".repeat(text_pad))?;
            }
            write!(writer, "\x1b[37;40m│\x1b[0m")?;
        }
        write!(writer, "\x1b[{};{}H\x1b[1;37;44m└{:─<width$}┘\x1b[0m", start_row + 1 + menu_items.len() as u16, start_col, "", width = (menu_w as usize).saturating_sub(2))?;

        Ok(())
    }

    fn render_preview<W: Write>(
        &self,
        writer: &mut W,
        lines: &[String],
        sw: u16,
        term_row_offset: u16,
        cols: u16,
        rows: u16,
    ) -> std::io::Result<()> {
        let box_left = sw + 2;
        let box_w = cols.saturating_sub(box_left + 2).max(20);
        let box_top = term_row_offset + 1;
        let box_h = rows.saturating_sub(term_row_offset + 3).min(35);

        write!(writer, "\x1b[{};{}H\x1b[1;37;44m┌── File Preview (Esc or 'p' to close) {:─<width$}┐\x1b[0m", box_top, box_left, "", width = (box_w as usize).saturating_sub(41))?;

        for r in 0..box_h {
            let row = box_top + 1 + r;
            write!(writer, "\x1b[{};{}H\x1b[37;40m│ \x1b[0m", row, box_left)?;
            if let Some(line) = lines.get(r as usize) {
                let visible: String = crate::width::truncate(line, box_w as usize - 4);
                let pad = (box_w as usize - 4).saturating_sub(display_width(&visible));
                write!(writer, "{}{}", visible, " ".repeat(pad))?;
            } else {
                write!(writer, "{}", " ".repeat(box_w as usize - 4))?;
            }
            write!(writer, "\x1b[37;40m │\x1b[0m")?;
        }

        write!(writer, "\x1b[{};{}H\x1b[1;37;44m└{:─<width$}┘\x1b[0m", box_top + 1 + box_h, box_left, "", width = (box_w as usize).saturating_sub(2))?;

        Ok(())
    }

    fn render_tab_bar<W: Write>(
        &self,
        writer: &mut W,
        tabs: &[TabItem],
        cols: u16,
        display_offset: usize,
        is_prefix: bool,
        rename: Option<TabRenameView<'_>>,
    ) -> std::io::Result<()> {
        let mut current_width = 0;

        for (idx, tab) in tabs.iter().enumerate() {
            // While a rename is open its card shows the buffer and a caret: the
            // real cursor stays hidden, so the block character is the caret.
            let rename_text = rename
                .as_ref()
                .filter(|view| view.tab_idx == idx)
                .map(|view| format!("✎ {}█", view.buffer));
            let name = rename_text
                .as_deref()
                .unwrap_or_else(|| tab.terminal.display_name());
            let tab_w = calc_tab_width(name, tab.is_active, tab.unread_alert, display_offset);

            if current_width + tab_w > cols as usize {
                break;
            }

            let (icon, icon_color) = resolve_tab_icon(tab);

            if tab.is_active {
                let scroll_badge = if display_offset > 0 {
                    format!(" \x1b[48;2;220;38;38m\x1b[38;2;255;255;255m\x1b[1m[+{} lines]\x1b[0m\x1b[48;2;40;42;54m", display_offset)
                } else {
                    String::new()
                };

                // Active tab card (#282a36) with bold white text
                write!(
                    writer,
                    "\x1b[48;2;40;42;54m  {}{}\x1b[0m\x1b[48;2;40;42;54m \x1b[38;2;255;255;255m\x1b[1m{}{}\x1b[0m\x1b[48;2;40;42;54m  \x1b[0m",
                    icon_color, icon, name, scroll_badge
                )?;
            } else {
                // Inactive tab card (#181920) with muted text
                write!(
                    writer,
                    "\x1b[48;2;24;25;32m  {}{}\x1b[0m\x1b[48;2;24;25;32m \x1b[38;2;161;161;170m{}  \x1b[0m",
                    icon_color, icon, name
                )?;
            }

            // Gap between tabs in dark bar background (#0d0e12)
            write!(writer, "\x1b[48;2;13;14;18m ")?;
            current_width += tab_w + 1;
        }

        // Render '+' new tab button if space permits
        if new_tab_fits(current_width, cols as usize) {
            write!(
                writer,
                "\x1b[48;2;24;25;32m\x1b[38;2;140;140;150m + \x1b[0m\x1b[48;2;13;14;18m "
            )?;
            // The button is four columns wide, and the hint that follows starts
            // after them: not accounting for it put the two on top of each other.
            current_width += NEW_TAB_WIDTH;
        }

        if is_prefix {
            write!(writer, "\x1b[48;2;234;179;8m\x1b[38;2;0;0;0m\x1b[1m ^A \x1b[0m")?;
        } else if let Some((_, hint)) = approve::hint(
            tabs.iter().map(|tab| tab.terminal),
            current_width,
            cols as usize,
        ) {
            // A blocked agent is answered from here: the question it asked and
            // the button that presses Enter for the user, in the free columns at
            // the right of the bar. The same layout decides where a click lands,
            // so drawing and hit-testing cannot drift apart.
            let cursor = current_width;
            if hint.first_col > cursor {
                write_blanks(writer, hint.first_col - cursor)?;
            }
            write!(
                writer,
                "\x1b[38;2;212;212;216m{}\x1b[0m\x1b[48;2;232;121;249m\x1b[38;2;13;14;18m\x1b[1m{}\x1b[0m",
                hint.text, approve::BUTTON_LABEL
            )?;
        }

        Ok(())
    }

    fn write_color<W: Write>(&self, writer: &mut W, color: Color, is_fg: bool) -> std::io::Result<()> {
        let prefix = if is_fg { "38" } else { "48" };
        match color {
            Color::Named(named) => {
                let code = match named {
                    NamedColor::Black => if is_fg { 30 } else { 40 },
                    NamedColor::Red => if is_fg { 31 } else { 41 },
                    NamedColor::Green => if is_fg { 32 } else { 42 },
                    NamedColor::Yellow => if is_fg { 33 } else { 43 },
                    NamedColor::Blue => if is_fg { 34 } else { 44 },
                    NamedColor::Magenta => if is_fg { 35 } else { 45 },
                    NamedColor::Cyan => if is_fg { 36 } else { 46 },
                    NamedColor::White => if is_fg { 37 } else { 47 },
                    NamedColor::BrightBlack => if is_fg { 90 } else { 100 },
                    NamedColor::BrightRed => if is_fg { 91 } else { 101 },
                    NamedColor::BrightGreen => if is_fg { 92 } else { 102 },
                    NamedColor::BrightYellow => if is_fg { 93 } else { 103 },
                    NamedColor::BrightBlue => if is_fg { 94 } else { 104 },
                    NamedColor::BrightMagenta => if is_fg { 95 } else { 105 },
                    NamedColor::BrightCyan => if is_fg { 96 } else { 106 },
                    NamedColor::BrightWhite => if is_fg { 97 } else { 107 },
                    NamedColor::Foreground => if is_fg { 39 } else { 49 },
                    NamedColor::Background => if is_fg { 39 } else { 49 },
                    _ => if is_fg { 39 } else { 49 },
                };
                write!(writer, "\x1b[{}m", code)
            }
            Color::Indexed(idx) => write!(writer, "\x1b[{};5;{}m", prefix, idx),
            Color::Spec(rgb) => write!(writer, "\x1b[{};2;{};{};{}m", prefix, rgb.r, rgb.g, rgb.b),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn emulator(cols: u16, rows: u16) -> VtEmulator {
        let (tx, rx) = mpsc::channel();
        // Keep the receiving end alive: the emulator pushes events into it.
        std::mem::forget(rx);
        VtEmulator::new("pane", cols, rows, tx)
    }

    fn frame(renderer: &mut Renderer, vt: &VtEmulator, cols: u16, rows: u16) -> String {
        let mut out: Vec<u8> = Vec::new();
        renderer
            .render_frame(&mut out, vt, &[], None, cols, rows, false, None)
            .expect("render_frame");
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn a_single_change_repaints_only_its_own_row() {
        let mut vt = emulator(40, 6);
        vt.advance(b"row-one\r\nrow-two\r\nrow-three");
        let mut renderer = Renderer::new(TabBarPosition::Top);

        let first = frame(&mut renderer, &vt, 40, 6);
        assert!(first.contains("row-one"), "first frame must paint: {first:?}");
        assert!(first.contains("row-three"), "first frame must paint: {first:?}");

        let idle = frame(&mut renderer, &vt, 40, 6);
        assert!(!idle.contains("row-one"), "idle frame repainted a row: {idle:?}");
        assert!(!idle.contains("row-three"), "idle frame repainted a row: {idle:?}");
        assert!(idle.len() < 200, "idle frame should be tiny, was {} bytes", idle.len());

        // One character typed at the start of the third line.
        vt.advance(b"\x1b[3;1HZ");
        let typed = frame(&mut renderer, &vt, 40, 6);
        assert!(typed.contains("Zow-three"), "changed row must repaint: {typed:?}");
        assert!(!typed.contains("row-one"), "unchanged row was repainted: {typed:?}");
        assert!(!typed.contains("row-two"), "unchanged row was repainted: {typed:?}");
    }

    /// Feed the bytes the client would write into a second emulator: that is
    /// what the terminal (Alacritty, behind ConPTY) actually shows.
    fn painted_screen(
        renderer: &mut Renderer,
        source: &VtEmulator,
        cols: u16,
        rows: u16,
    ) -> Vec<String> {
        let mut out: Vec<u8> = Vec::new();
        renderer
            .render_frame(&mut out, source, &[], None, cols, rows, false, None)
            .expect("render_frame");
        let mut screen = emulator(cols, rows);
        screen.advance(&out);
        let content = screen.term.renderable_content();
        let mut text = vec![String::new(); rows as usize];
        for cell in content.display_iter {
            let line = cell.point.line.0;
            if line >= 0 && (line as usize) < text.len() {
                text[line as usize].push(cell.c);
            }
        }
        text
    }

    #[test]
    fn a_row_that_starts_with_blanks_is_positioned_absolutely() {
        // pi and opencode draw every line indented, so the first painted cell of
        // a row is rarely in the first column: the row still has to move there.
        // 5 terminal rows: the client reserves screen row 1 for the tab bar, so
        // terminal row 2 lands on screen row 3.
        let mut source = emulator(40, 5);
        source.advance(b"\x1b[2;10Hhello");
        let mut renderer = Renderer::new(TabBarPosition::Top);

        let screen = painted_screen(&mut renderer, &source, 40, 6);
        assert_eq!(
            screen[2].trim_end(),
            "         hello",
            "row painted at the wrong column: {:?}",
            screen[2]
        );
        assert_eq!(screen[1].trim_end(), "", "the first terminal row must stay empty");
    }

    fn esc(seq: &str) -> Vec<u8> {
        let mut out = vec![27u8];
        out.extend_from_slice(seq.as_bytes());
        out
    }

    #[test]
    fn switching_to_a_pane_with_fewer_rows_leaves_no_leftovers() {
        // Pane A fills the whole viewport.
        let (cols, rows) = (40u16, 7u16); // 6 terminal rows + the tab bar
        let mut a = emulator(cols, 6);
        for i in 1..=6 {
            a.advance(&esc(&format!("[{};1Hold-pane row {i}", i)));
        }
        let mut renderer = Renderer::new(TabBarPosition::Top);
        let first = painted_screen(&mut renderer, &a, cols, rows);
        assert!(first[1].contains("old-pane"), "pane A must be on screen: {first:?}");
        assert!(first[6].contains("old-pane"), "pane A must be on screen: {first:?}");

        // A tab switch: main.rs empties the emulator and resizes it to the new
        // viewport when AttachResult arrives, then the replay starts arriving.
        // Here only four rows of it landed, so rows 5 and 6 of pane A are gone
        // from the new grid and must be erased on screen.
        a.reset_state();
        a.resize(cols, 6);
        for i in 1..=4 {
            a.advance(&esc(&format!("[{};1Hnew row {i}", i)));
        }
        renderer.invalidate();

        let after = painted_screen(&mut renderer, &a, cols, rows);
        assert!(after[1].contains("new row 1"), "new pane must paint: {after:?}");
        assert!(after[4].contains("new row 4"), "new pane must paint: {after:?}");
        for row in after.iter().skip(5) {
            assert_eq!(
                row.trim_end(),
                "",
                "a row of the previous tab survived the switch: {after:?}"
            );
        }
    }

    fn top_line_number(screen: &[String]) -> i32 {
        let row = screen[1].trim_end();
        row.get(5..)
            .and_then(|suffix| suffix.trim().parse::<i32>().ok())
            .unwrap_or_else(|| panic!("row 1 is not a line label: {screen:?}"))
    }

    #[test]
    fn a_scrolled_view_paints_the_scrolled_rows_in_place() {
        // Ten lines written into a six row terminal: the first ones live in history.
        let (cols, rows) = (40u16, 7u16);
        let mut vt = emulator(cols, 6);
        for i in 1..=10 {
            vt.advance(format!("line {i:02}").as_bytes());
            vt.advance(&[13, 10]);
        }

        let mut renderer = Renderer::new(TabBarPosition::Top);
        let live = painted_screen(&mut renderer, &vt, cols, rows);
        let live_top = top_line_number(&live);

        // Two lines back in history, repainted from scratch: the top row must show
        // the line two earlier, not the live one.
        vt.scroll_up(2);
        renderer.invalidate();
        let scrolled = painted_screen(&mut renderer, &vt, cols, rows);
        assert_eq!(
            top_line_number(&scrolled),
            live_top - 2,
            "scrolled view painted the wrong rows: {scrolled:?}"
        );
    }

    #[test]
    fn invalidate_forces_a_full_repaint() {
        let mut vt = emulator(40, 6);
        vt.advance(b"row-one\r\nrow-two");
        let mut renderer = Renderer::new(TabBarPosition::Top);
        let _ = frame(&mut renderer, &vt, 40, 6);
        let idle = frame(&mut renderer, &vt, 40, 6);
        assert!(!idle.contains("row-one"), "idle frame repainted a row: {idle:?}");

        // A tab switch empties the emulator and replays another pane: the new
        // view must not be diffed against the old one.
        renderer.invalidate();
        let repainted = frame(&mut renderer, &vt, 40, 6);
        assert!(repainted.contains("row-one"), "invalidate must repaint: {repainted:?}");
        assert!(repainted.contains("row-two"), "invalidate must repaint: {repainted:?}");
    }

    #[test]
    fn the_card_being_renamed_shows_the_buffer_and_a_caret() {
        let vt = emulator(80, 24);
        let term: Terminal = serde_json::from_value(serde_json::json!({
            "address": "t1", "name": "shell", "title": "", "state": "live", "labels": {},
        }))
        .expect("terminal json");
        let tabs = [TabItem {
            terminal: &term,
            unread_alert: false,
            is_active: true,
        }];

        let mut out: Vec<u8> = Vec::new();
        let mut renderer = Renderer::new(TabBarPosition::Top);
        renderer
            .render_frame(
                &mut out,
                &vt,
                &tabs,
                None,
                80,
                24,
                false,
                Some(TabRenameView {
                    tab_idx: 0,
                    buffer: "bui",
                }),
            )
            .expect("render_frame");

        let text = String::from_utf8_lossy(&out);
        assert!(
            text.contains("✎ bui█"),
            "the card shows the buffer and a caret while editing: {text:?}"
        );
        assert!(
            !text.contains("shell"),
            "the committed name is replaced while the editor is open: {text:?}"
        );
    }

    #[test]
    fn a_resize_forces_a_full_repaint() {
        let mut vt = emulator(40, 6);
        vt.advance(b"row-one\r\nrow-two");
        let mut renderer = Renderer::new(TabBarPosition::Top);
        let _ = frame(&mut renderer, &vt, 40, 6);

        vt.resize(30, 8);
        let resized = frame(&mut renderer, &vt, 30, 8);
        assert!(resized.contains("row-one"), "resize must repaint: {resized:?}");
    }
}
