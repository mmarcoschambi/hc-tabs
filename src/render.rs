use std::io::Write;

use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

use crate::approve;
use crate::glyphs;
use crate::protocol::types::Terminal;
use crate::sidebar::{FocusTarget, PromptMode, Sidebar};
use crate::tabstrip;
use crate::vt::VtEmulator;
use crate::width::display_width;

/// Columns the "+ new tab" button occupies once drawn: `" + "` plus the gap after it.
///
/// Owned by `tabstrip` because the layout reserves it before any card is measured.
pub use crate::tabstrip::NEW_TAB_WIDTH;

/// Visible columns of the sidebar header: the icon, the directory name, the pin and
/// the focus tag, with the SGR escapes ignored.
///
/// Measuring the rendered string instead counted `\x1b[36m` and `\x1b[0m` as seven
/// glyphs, so focusing the sidebar pulled the right border seven columns to the left.
pub fn sidebar_header_width(root_name: &str, pinned: bool, focused: bool) -> usize {
    sidebar_header_width_with(glyphs::current(), root_name, pinned, focused)
}

/// The same measurement against a given table.
///
/// Split out so a test can hold both tables at once: the header is drawn from the
/// table, so it has to be measured from the same one, or the right border lands a
/// column off wherever the icon is one column narrower.
pub fn sidebar_header_width_with(
    g: &glyphs::Glyphs,
    root_name: &str,
    pinned: bool,
    focused: bool,
) -> usize {
    display_width(g.folder_closed)
        + 1
        + display_width(root_name)
        + if pinned { 1 + display_width(g.pin) } else { 0 }
        + if focused { 1 + display_width("[F]") } else { 0 }
}

/// Columns the icon on a tab card occupies.
///
/// Measured from the table rather than assumed: the alert glyph is two columns of
/// emoji and one column of ASCII, and the card is laid out from this number.
pub fn icon_columns(g: &glyphs::Glyphs, unread_alert: bool) -> usize {
    if unread_alert {
        display_width(g.crash)
    } else {
        1
    }
}

/// Whether the "+" button still fits after `used` columns of tabs on a bar of `cols`
/// columns. The check has to reserve exactly what the button writes.
pub fn new_tab_fits(used: usize, cols: usize) -> bool {
    used + NEW_TAB_WIDTH <= cols
}

/// Columns the bar's own notice may take: it is a line, not a sentence, and a long one
/// would otherwise push every tab off the row to repeat what the log already says.
pub const NOTICE_MAX: usize = 40;

/// Write the bar's own last word — why a tab could not be created — in the columns
/// left after the tabs, cut to fit.
///
/// The reserved slice is why this can be drawn at all: the tabs gave way for it. A
/// message longer than the slice is truncated rather than dropped, because half of
/// "the core refused a new tab" still says the keystroke did nothing.
fn draw_notice<W: Write>(
    writer: &mut W,
    notice: Option<&str>,
    used: usize,
    cols: u16,
) -> std::io::Result<()> {
    let Some(notice) = notice else {
        return Ok(());
    };
    // One column of bar between the last tab and the text.
    let room = (cols as usize).saturating_sub(used + 1);
    if room == 0 {
        return Ok(());
    }
    let text = crate::width::truncate(notice, room.min(NOTICE_MAX));
    write!(
        writer,
        "\x1b[48;2;31;29;46m \x1b[38;2;239;68;68m{}\x1b[0m",
        text
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// Environment variable that paints the default background with our own shade.
pub const PANE_BG_ENV: &str = "HC_TABS_BG";

/// Rosé Pine's own steps, spelled once.
///
/// The chrome and the pane shade have to come out of one palette: a bar drawn in a
/// made-up grey next to a pane drawn in the theme's surface reads as two windows
/// stacked. These are the values the theme ships, in the order it layers them, and
/// every chrome escape below quotes one of them.
pub mod rosepine {
    use super::Rgb;

    /// `#191724`, the base: the bars sit here so the content can start above them.
    pub const BASE: Rgb = Rgb { r: 0x19, g: 0x17, b: 0x24 };
    /// `#1F1D2E`, the surface: one step up, for a pane that sat too dark.
    pub const SURFACE: Rgb = Rgb { r: 0x1F, g: 0x1D, b: 0x2E };
    /// `#26233A`, the overlay: two steps up, the lift this client offers.
    pub const OVERLAY: Rgb = Rgb { r: 0x26, g: 0x23, b: 0x3A };
    /// `#403D52`, the highlight step: the active card, so the tab you are in reads
    /// as raised instead of merely outlined.
    pub const HIGHLIGHT_MED: Rgb = Rgb { r: 0x40, g: 0x3D, b: 0x52 };
    /// `#181721`, the shade asked for by name: Rosé Pine's base with the blue pulled
    /// off, dark enough that the bars can sit a step above it.
    pub const DUSK: Rgb = Rgb { r: 0x18, g: 0x17, b: 0x21 };
    /// `#908CAA`, secondary text: markers, hints and the label of a card you are not in.
    pub const SUBTLE: Rgb = Rgb { r: 0x90, g: 0x8C, b: 0xAA };
    /// `#E0DEF4`, primary text.
    pub const TEXT: Rgb = Rgb { r: 0xE0, g: 0xDE, b: 0xF4 };
}

/// The shade a preset names, or `None` for the terminal's own background.
///
/// A cell a program left on the default background is the only surface this client
/// may colour without fighting the host: the console's default is a near-black that
/// reads heavier than the chrome around it, but a terminal that already carries the
/// user's theme must be left alone. So this is a name, not a colour: Rosé Pine's
/// three steps plus the four shades that came before, and anything else — an
/// unknown word, an rgb literal, an empty placeholder —
/// keeps the host's background instead of guessing at a hex string.
pub fn pane_bg_from(raw: Option<&str>) -> Option<Rgb> {
    let name = raw?.trim();
    if name.eq_ignore_ascii_case("charcoal") {
        Some(Rgb { r: 24, g: 25, b: 32 })
    } else if name.eq_ignore_ascii_case("graphite") {
        Some(Rgb { r: 30, g: 32, b: 41 })
    } else if name.eq_ignore_ascii_case("slate") {
        Some(Rgb { r: 40, g: 42, b: 54 })
    } else if name.eq_ignore_ascii_case("rose") {
        // Rosé Pine's base pulled towards violet: red leans towards the rose and
        // blue sits only just above it, which puts the hue near 273 degrees instead
        // of the 246 that a bluer base has. Same weight, less blue.
        Some(Rgb { r: 31, g: 25, b: 36 })
    } else if name.eq_ignore_ascii_case("dusk") {
        Some(rosepine::DUSK)
    } else if name.eq_ignore_ascii_case("base") {
        Some(rosepine::BASE)
    } else if name.eq_ignore_ascii_case("surface") {
        Some(rosepine::SURFACE)
    } else if name.eq_ignore_ascii_case("overlay") {
        Some(rosepine::OVERLAY)
    } else {
        None
    }
}

/// The background a cell on the default shade takes, when a preset asked for one.
///
/// One place decides it, because three of them have to agree: the cells, the fill
/// between two painted runs, and the erase that closes a row.
fn pane_shade(pane_bg: Option<Rgb>) -> Color {
    match pane_bg {
        Some(rgb) => Color::Spec(rgb),
        None => Color::Named(NamedColor::Background),
    }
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabRenameView<'a> {
    pub tab_idx: usize,
    pub buffer: &'a str,
    /// Another live terminal already answers to `buffer`: the commit is refused.
    pub taken: bool,
}

/// The open editor, if any: the label of an existing tab, or the name a tab
/// about to be created will have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorView<'a> {
    Rename(TabRenameView<'a>),
    Create {
        buffer: &'a str,
        /// A live terminal already answers to `buffer`: the commit is refused.
        taken: bool,
    },
}

/// Columns a card spends on everything that is not the editor's text: the two
/// leading blanks, the `+ ` marker, and the two trailing blanks.
const CARD_CHROME: usize = 6;

/// What an open editor shows on its card: the buffer, a caret, and why it cannot
/// be committed when it cannot.
///
/// `taken` is another live terminal's name: the core keeps names unique, so a
/// commit would be refused there and the tab would never appear. It follows the
/// caret, not the other way round: the caret marks where the next character is
/// typed, and a caret after `(taken)` would sit where typing never lands.
fn editor_text(buffer: &str, taken: bool) -> String {
    let pencil = glyphs::current().pencil;
    match taken {
        true => format!("{pencil} {buffer}█ (taken)"),
        false => format!("{pencil} {buffer}█"),
    }
}

pub fn calc_tab_width(name: &str, is_active: bool, unread_alert: bool, display_offset: usize) -> usize {
    let name_len = display_width(name);
    let icon_width = icon_columns(glyphs::current(), unread_alert);
    let base = 2 + icon_width + 1 + name_len + 2; // "  " + icon + " " + name + "  "
    if is_active && display_offset > 0 {
        let badge_len = format!(" [+{} lines]", display_offset).len();
        base + badge_len
    } else {
        base
    }
}

pub fn resolve_tab_icon(tab: &TabItem) -> (&'static str, &'static str) {
    let g = glyphs::current();
    if tab.unread_alert {
        return (g.crash, "\x1b[38;2;239;68;68m");
    }

    let agent = tab.terminal.labels.get("herdr.agent").map(|s| s.as_str());
    let status_state = tab.terminal.status.as_ref().map(|s| s.state.as_str());

    let (icon, default_color) = match agent {
        Some("agy") => (g.spark, "\x1b[38;2;167;139;250m"),      // Violet spark
        Some("opencode") => (g.option, "\x1b[38;2;96;165;250m"), // Blue option
        Some("pi") => (g.pi, "\x1b[38;2;244;114;182m"),          // Pink Pi
        _ => {
            // Only names this client recognises on purpose. The display name is a user
            // label, so sniffing it for personal tab names never belonged here.
            let name_lower = tab.terminal.display_name().to_lowercase();
            if name_lower.contains("agy") {
                (g.spark, "\x1b[38;2;167;139;250m")
            } else {
                (g.prompt, "\x1b[38;2;74;222;128m") // Green prompt
            }
        }
    };

    match status_state {
        Some("working") => (icon, "\x1b[38;2;250;204;21m"), // Yellow
        Some("done") => (icon, "\x1b[38;2;74;222;128m"),    // Green
        Some("error") => (g.error, "\x1b[38;2;239;68;68m"), // Red
        Some("blocked") => ("?", "\x1b[38;2;232;121;249m"), // Magenta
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
    /// The scroll position the painted rows belong to. A different one means the
    /// whole view moved.
    painted_offset: Option<usize>,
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
    /// Whether the host implements synchronized output (`CSI ? 2026 h/l`).
    ///
    /// Starts true, and the only thing that turns it off is a host that answers it does
    /// not implement the mode (or `HC_TABS_SYNC2026`, which forces either value): a host
    /// without the mode ignores the markers, so emitting them costs twelve bytes and
    /// nothing else, while assuming it absent on a host that has it would give away the
    /// atomic frame.
    pub sync_output: bool,
    /// The shade a cell on the default background is painted with, when a preset
    /// asked for one. `None` leaves the terminal's own background showing.
    pub pane_bg: Option<Rgb>,
    /// Scratch buffers the frame reuses: the tab bar's bytes and the row being
    /// painted. They were two `Vec` allocations per frame.
    tab_buf: Vec<u8>,
    row_buf: Vec<u8>,
    /// Columns each card of the strip costs this frame. Reused for the same
    /// reason as the two buffers: the bar is redrawn on every keystroke.
    widths: Vec<usize>,
    /// The strip this renderer last drew, which is what the click test reads.
    strip: tabstrip::StripLayout,
    /// The last word this window has to say — why a tab it asked for was refused —
    /// drawn in the columns the bar has left. The sidebar shows the same line while
    /// it is open; this is what carries it when it is not.
    notice: Option<String>,
}

impl Default for Renderer {
    fn default() -> Self {
        Self {
            position: TabBarPosition::Top,
            painted_rows: Vec::new(),
            painted_cols: 0,
            painted_term_rows: 0,
            painted_offset: None,
            tab_bar: None,
            sidebar: None,
            sidebar_width: 0,
            overlays: false,
            emitted_rows: 0,
            skipped_rows: 0,
            clear_first: true,
            sync_output: true,
            pane_bg: None,
            tab_buf: Vec::new(),
            row_buf: Vec::new(),
            widths: Vec::new(),
            strip: tabstrip::NOTHING_DRAWN,
            notice: None,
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

    /// The strip as the last frame drew it.
    ///
    /// The click test takes this instead of working the layout out again: the bar
    /// gives up columns for the create card and for its own notice, and a handler
    /// that only knows `cols` puts clicks on tabs that were never drawn.
    pub fn strip(&self) -> tabstrip::StripFrame<'_> {
        tabstrip::StripFrame::new(&self.widths, self.strip)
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

    /// Say, on the tab bar itself, why a tab could not be created.
    ///
    /// The sidebar carries the same line while it is open, but it can be closed, and a
    /// keystroke that produced nothing at all has to leave a mark somewhere the user is
    /// already looking. The bar's own bytes are part of its fingerprint, so setting or
    /// clearing this repaints the row on the next frame.
    pub fn set_notice(&mut self, notice: Option<&str>) {
        self.notice = notice.map(str::to_string);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_frame<W: Write>(
        &mut self,
        writer: &mut W,
        vt: &VtEmulator,
        tabs: &[TabItem],
        sidebar: Option<&Sidebar>,
        cols: u16,
        rows: u16,
        is_prefix: bool,
        editor: Option<EditorView<'_>>,
    ) -> std::io::Result<()> {
        self.emitted_rows = 0;
        self.skipped_rows = 0;

        // Begin synchronized update (CSI ? 2026 h). A host without the mode ignores the
        // marker, so what this branch protects is the dependency, not the twelve bytes;
        // skipping them there is the side effect, not the reason.
        if self.sync_output {
            write!(writer, "\x1b[?2026h\x1b[?25l")?;
        } else {
            write!(writer, "\x1b[?25l")?;
        }

        let (tab_row, term_row_offset) = match self.position {
            TabBarPosition::Top => (1, 2),
            TabBarPosition::Bottom => (rows, 1),
        };

        let term_rows = rows.saturating_sub(1).max(1);

        let content = vt.term.renderable_content();
        let display_offset = content.display_offset as i32;

        let overlays_active = sidebar.is_some_and(|sb| {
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

        // A view that moved is repainted whole, and blanked first. The wheel moves
        // the whole viewport at once — every row changes — so the erase costs one
        // escape per row on a frame that repaints nearly all of them anyway.
        //
        // The terminal behind ConPTY #2 re-renders the viewport from its own copy
        // of the screen and only touches the rows a frame dirties, so a screen
        // that drifted from that copy stays wrong for as long as the frames keep
        // arriving partial: the wheel-up ghost outlived every scroll and only a tab
        // switch (which dirties every row) put the view right.
        if self.painted_offset != Some(content.display_offset) {
            self.painted_offset = Some(content.display_offset);
            self.painted_rows.clear();
            self.clear_first = true;
        }

        // 1. Render Tab Bar. Its bytes carry the active card, the [+N lines]
        //    badge, the prefix pill and every status icon, so comparing them is
        //    enough: no per-field bookkeeping that could go stale.
        let mut buf = std::mem::take(&mut self.tab_buf);
        buf.clear();
        buf.reserve(cols as usize * 4 + 64);
        write!(buf, "\x1b[{};1H\x1b[48;2;31;29;46m\x1b[2K\x1b[0m", tab_row)?;
        self.render_tab_bar(&mut buf, tabs, cols, content.display_offset, is_prefix, editor)?;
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

        // The scratch buffer goes back to the renderer for the next frame.
        buf.clear();
        self.tab_buf = buf;

        // 3. Render Terminal Viewport, row by row, skipping the rows the
        //    terminal already shows. Each row payload is self-contained: it
        //    starts with an absolute cursor move and ends by clearing the tail
        //    of that row, so a skipped row cannot be disturbed by its
        //    neighbours and a row that only lost cells still gets erased.
        if term_col_offset < cols && term_rows > 0 {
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
                    write!(writer, "\x1b[{};{}H\x1b[0m", row, term_col_offset + 1)?;
                    self.push_pane_bg(writer)?;
                    writer.write_all(b"\x1b[K")?;
                }
                self.clear_first = false;
            }

            let mut row_buf = std::mem::take(&mut self.row_buf);
            row_buf.clear();
            row_buf.reserve(cols as usize * 4 + 32);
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
                        self.flush_row(
                            writer,
                            done,
                            current_index,
                            term_col_offset + 1,
                            cur_col >= cols,
                            &mut row_buf,
                        )?;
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

                // The first painted cell of a row is also the one that moves the
                // cursor there, so the columns it skips are still unwritten.
                let opens_row = !row_positioned;
                if opens_row {
                    write!(row_buf, "\x1b[{};{}H", row, term_col_offset + 1)?;
                    row_positioned = true;
                }

                if col != cur_col + 1 {
                    // The fill that follows runs on whatever background is in
                    // effect, so the reset that starts it has to leave the shade
                    // behind. Without one this is `PLAIN` and nothing is emitted.
                    let rest = self.resting();
                    if cur_style != Some(rest) {
                        row_buf.extend_from_slice(b"\x1b[0m");
                        self.push_pane_bg(&mut row_buf)?;
                        cur_style = Some(rest);
                    }
                    if col > cur_col + 1 && (opens_row || col - cur_col <= 4) {
                        // The cells before this one are written, never erased. The
                        // row would otherwise ask the terminal to blank a span it
                        // never draws, and a terminal that re-renders the frame from
                        // its own copy of the screen (ConPTY) answers with what that
                        // copy says — the previous view's glyphs, still wearing the
                        // columns of the un-indented row that used to sit there.
                        row_buf.extend(std::iter::repeat_n(b' ', (col - cur_col - 1) as usize));
                    } else {
                        // A wide blank span inside the row (Pi's chat plus its
                        // right-hand panels). Erase to the end of the row first:
                        // the cells skipped by the jump would otherwise keep the
                        // previous frame's text.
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
                        Color::Spec(Rgb {
                            r: 58,
                            g: 61,
                            b: 76,
                        })
                    } else if matches!(cell.bg, Color::Named(NamedColor::Background)) {
                        // The cell was left on the default background, which is the
                        // one surface the client may colour: the chrome and the pane
                        // then agree instead of the pane sitting on the console's
                        // own near-black.
                        pane_shade(self.pane_bg)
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
                        // One escape for the whole style. A reset plus a code per flag
                        // and per colour cost up to six escapes for a single cell, and
                        // the terminal parses every one of them.
                        row_buf.extend_from_slice(b"\x1b[0");
                        if style.flags.contains(Flags::BOLD) {
                            row_buf.extend_from_slice(b";1");
                        }
                        if style.flags.contains(Flags::DIM) {
                            row_buf.extend_from_slice(b";2");
                        }
                        if style.flags.contains(Flags::ITALIC) {
                            row_buf.extend_from_slice(b";3");
                        }
                        if style.flags.contains(Flags::UNDERLINE) {
                            row_buf.extend_from_slice(b";4");
                        }
                        if style.flags.contains(Flags::INVERSE) || style.selected {
                            row_buf.extend_from_slice(b";7");
                        }
                        push_color(&mut row_buf, style.fg, true);
                        push_color(&mut row_buf, style.bg, false);
                        row_buf.push(b'm');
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
                self.flush_row(
                    writer,
                    done,
                    current_index,
                    term_col_offset + 1,
                    cur_col >= cols,
                    &mut row_buf,
                )?;
            }

            self.row_buf = row_buf;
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

        // 5. Position Cursor: the sidebar prompt wins, then a scrolled view hides it,
        // then a program that hid the cursor gets none at all, and otherwise it sits
        // where the pane put it. The sidebar branch duplicated the whole tail of this.
        let prompt = sidebar.filter(|sb| sb.open && matches!(sb.focus, FocusTarget::Prompt(_)));
        if let Some(sb) = prompt {
            let bottom_row = term_row_offset + term_rows - 1;
            let cursor_col = (sb.prompt_input.len() + 12).min(sw as usize) as u16;
            write!(writer, "\x1b[{};{}H\x1b[?25h", bottom_row, cursor_col)?;
        } else if content.display_offset > 0
            || sidebar.is_some_and(|sb| sb.open && sb.focus != FocusTarget::Terminal)
        {
            write!(writer, "\x1b[?25l")?;
        } else if vt.shows_cursor() {
            let cursor_row = content.cursor.point.line.0 as u16 + term_row_offset;
            let cursor_col = content.cursor.point.column.0 as u16 + 1 + term_col_offset;
            if cursor_col <= cols && cursor_row <= rows {
                write!(writer, "\x1b[{};{}H\x1b[?25h", cursor_row, cursor_col)?;
            }
        }

        // End synchronized update (CSI ? 2026 l): without it the terminal keeps the
        // whole frame buffered and the screen never changes.
        if self.sync_output {
            write!(writer, "\x1b[?2026l")?;
        }
        writer.flush()?;

        Ok(())
    }

    /// Emit one viewport row unless the terminal is already showing it.
    ///
    /// `at_right_edge` says the row's last painted cell is the last column, where
    /// printing leaves the cursor waiting to wrap: `CSI K` from there erases the
    /// cell the cursor stands on, so a full-width row lost its last character.
    fn flush_row<W: Write>(
        &mut self,
        writer: &mut W,
        row: u16,
        index: usize,
        col0: u16,
        at_right_edge: bool,
        buf: &mut Vec<u8>,
    ) -> std::io::Result<()> {
        if buf.is_empty() {
            write!(buf, "\x1b[{};{}H\x1b[0m", row, col0)?;
            self.push_pane_bg(buf)?;
            buf.extend_from_slice(b"\x1b[K");
        } else if at_right_edge {
            buf.extend_from_slice(b"\x1b[0m");
        } else {
            buf.extend_from_slice(b"\x1b[0m");
            self.push_pane_bg(buf)?;
            buf.extend_from_slice(b"\x1b[K");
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

    /// The style a row rests in: no flags, default foreground, and the background
    /// that survives a reset.
    ///
    /// Without a preset this is exactly [`CellStyle::PLAIN`], so every byte stays
    /// the one a host with its own theme has always received. With one, the fill
    /// between two painted runs, the erase before a wide jump and the clear of a
    /// first frame all land on the same background instead of the host's.
    fn resting(&self) -> CellStyle {
        CellStyle {
            bg: pane_shade(self.pane_bg),
            ..CellStyle::PLAIN
        }
    }

    /// The background those resets have to restore, written as its own SGR.
    ///
    /// `ESC [ K` fills with whatever background is in effect, and the reset that
    /// precedes it puts the terminal's own there — so without this the shade stops
    /// at the last painted cell and every gap in the row comes out black.
    fn push_pane_bg<W: Write>(&self, out: &mut W) -> std::io::Result<()> {
        if let Some(rgb) = self.pane_bg {
            write!(out, "\x1b[48;2;{};{};{}m", rgb.r, rgb.g, rgb.b)?;
        }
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
        let g = glyphs::current();

        let root_name = sidebar
            .root_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| sidebar.root_path.to_string_lossy().to_string());

        let pin_char = if sidebar.is_pinned {
            format!(" {}", g.pin)
        } else {
            String::new()
        };
        let focus_tag = if is_focused { " \x1b[36m[F]\x1b[0m" } else { "" };

        // Row 0: Root directory title
        write!(writer, "\x1b[{};1H\x1b[0m", term_row_offset)?;
        // A long directory name must not push the right border out: the icon, the pin
        // and the focus tag are fixed, so the name takes what is left of the row.
        let fixed = sidebar_header_width("", sidebar.is_pinned, is_focused);
        let root_name = crate::width::truncate(&root_name, (sw as usize).saturating_sub(fixed));
        let header = format!("{} {}{}{}", g.folder_closed, root_name, pin_char, focus_tag);
        let header_visible_len =
            sidebar_header_width(&root_name, sidebar.is_pinned, is_focused).min(sw as usize);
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
                    let dir = if item.is_expanded { g.folder_open } else { g.folder_closed };
                    format!("{dir} ")
                } else {
                    // Files indent by the icon column, whatever width it is.
                    " ".repeat(display_width(g.folder_closed) + 1)
                };

                line.clear();
                let mut written = 0;
                for _ in 0..item.depth.min(6) {
                    written = push_truncated(&mut line, "  ", written, sw as usize);
                }
                written = push_truncated(&mut line, &icon, written, sw as usize);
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
                    let written = push_truncated(&mut line, &format!("[{} ", g.search), 0, sw as usize);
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
        &mut self,
        writer: &mut W,
        tabs: &[TabItem],
        cols: u16,
        display_offset: usize,
        is_prefix: bool,
        editor: Option<EditorView<'_>>,
    ) -> std::io::Result<()> {
        // The open editor, split by what the buffer means: a label on a card, or
        // the name of a tab that does not exist yet.
        let (rename, create) = match editor {
            Some(EditorView::Rename(view)) => (Some(view), None),
            Some(EditorView::Create { buffer, .. }) => (None, Some(buffer)),
            None => (None, None),
        };
        let taken_create = match editor {
            Some(EditorView::Create { taken, .. }) => taken,
            _ => false,
        };
        // The card the keyboard is typing into, and the columns it may take.
        let create_text = create.map(|buffer| editor_text(buffer, taken_create));
        let create_w = create_text
            .as_deref()
            .map(|text| calc_tab_width(text, true, false, 0));
        // The bar's last word reserves a slice of its own, for the reason the card
        // does: a line nobody can fit is a line nobody reads. The tabs give way until
        // it is gone again.
        // The notice gives up its slice only when it is the thing that will be
        // drawn: an agent waiting for an answer takes the free columns instead, and
        // reserving for both cost the strip forty-one columns for a line that never
        // appeared.
        let hint_expected =
            editor.is_none() && tabs.iter().any(|tab| approve::is_blocked(tab.terminal));
        let notice_w = match hint_expected {
            true => None,
            false => self
                .notice
                .as_deref()
                .map(|notice| display_width(notice).min(NOTICE_MAX) + 1),
        };
        // The `+` button is reserved before any tab is laid out: a strip that filled
        // the bar used to eat it, and the button is the one thing on the row that
        // says a tab can still be opened. While the create card is open it takes the
        // button's place, so only one of the two is reserved.
        let button = match create_text {
            Some(_) => 0,
            None => NEW_TAB_WIDTH,
        };
        let tab_budget = (cols as usize)
            .saturating_sub(create_w.map(|card_w| card_w + 1).unwrap_or(0))
            .saturating_sub(notice_w.unwrap_or(0))
            .saturating_sub(button);

        // Which tabs are drawn, and what each one costs. The open rename card
        // stands in for its tab's label, so it is measured in its place: the window
        // has to know about the buffer being typed into.
        let active_tab_idx = tabs.iter().position(|tab| tab.is_active).unwrap_or(0);
        let mut widths = std::mem::take(&mut self.widths);
        widths.clear();
        widths.extend(tabs.iter().enumerate().map(|(idx, tab)| {
            let editing = rename
                .as_ref()
                .filter(|view| view.tab_idx == idx)
                .map(|view| editor_text(view.buffer, view.taken));
            match editing.as_deref() {
                Some(text) => calc_tab_width(text, tab.is_active, tab.unread_alert, display_offset),
                None => calc_tab_width(
                    tab.terminal.display_name(),
                    tab.is_active,
                    tab.unread_alert,
                    display_offset,
                ),
            }
        }));
        self.widths = widths;
        self.strip = tabstrip::layout(&self.widths, active_tab_idx, tab_budget);
        let strip = self.strip();

        if strip.left() > 0 {
            write!(writer, "\x1b[48;2;31;29;46m\x1b[38;2;144;140;170m")?;
            tabstrip::write_left_marker(writer, strip.hidden_left())?;
            write!(writer, "\x1b[0m")?;
        }

        for (idx, tab) in tabs
            .iter()
            .enumerate()
            .take(strip.end())
            .skip(strip.first())
        {
            // The columns the card took on screen, after the cut a card wider than
            // the strip gets. The click test reads the same number.
            let tab_w = strip.width(idx);
            // While a rename is open its card shows the buffer and a caret: the
            // real cursor stays hidden, so the block character is the caret.
            let editing = rename
                .as_ref()
                .filter(|view| view.tab_idx == idx)
                .map(|view| editor_text(view.buffer, view.taken));
            let shown = editing
                .clone()
                .unwrap_or_else(|| tab.terminal.display_name().to_string());
            // Only a card wider than the whole strip reaches the cut, and it is cut
            // rather than dropped: an empty strip says nothing about where the other
            // tabs went. The chrome is what the card spends besides its name.
            let chrome = calc_tab_width(&shown, tab.is_active, tab.unread_alert, display_offset)
                - display_width(&shown);
            let name = match display_width(&shown) > tab_w.saturating_sub(chrome) {
                true => crate::width::truncate(&shown, tab_w.saturating_sub(chrome)),
                false => shown,
            };

            let (icon, icon_color) = resolve_tab_icon(tab);

            // A card narrower than its own furniture cannot show any of it. What is
            // drawn is still exactly the columns the layout gave the card, or the
            // bar would run past its width and wrap: the row's arithmetic is the
            // layout's, and the layout has to be the truth.
            if tab_w < chrome {
                let mut lead = String::with_capacity(8);
                let mut used = push_truncated(&mut lead, "  ", 0, tab_w);
                used = push_truncated(&mut lead, icon, used, tab_w);
                push_truncated(&mut lead, " ", used, tab_w);
                write!(writer, "\x1b[0m{lead}")?;
                // The card owns exactly the columns the layout gave it, padding
                // included: a short card here is a `+` drawn left of where the click
                // test looks for it.
                write_blanks(writer, tab_w.saturating_sub(display_width(&lead)))?;
                write!(writer, "\x1b[48;2;31;29;46m ")?;
                continue;
            }

            if tab.is_active {
                let scroll_badge = if display_offset > 0 {
                    format!(" \x1b[48;2;220;38;38m\x1b[38;2;224;222;244m\x1b[1m[+{} lines]\x1b[0m\x1b[48;2;64;61;82m", display_offset)
                } else {
                    String::new()
                };

                // Active tab card (#282a36) with bold white text
                write!(
                    writer,
                    "\x1b[48;2;64;61;82m  {}{}\x1b[0m\x1b[48;2;64;61;82m \x1b[38;2;224;222;244m\x1b[1m{}{}\x1b[0m\x1b[48;2;64;61;82m  \x1b[0m",
                    icon_color, icon, name, scroll_badge
                )?;
            } else {
                // Inactive tab card (#181920) with muted text
                write!(
                    writer,
                    "\x1b[48;2;38;35;58m  {}{}\x1b[0m\x1b[48;2;38;35;58m \x1b[38;2;144;140;170m{}  \x1b[0m",
                    icon_color, icon, name
                )?;
            }

            // `truncate` never splits a wide glyph, so a name cut at a boundary comes
            // back one column short. The card still takes the columns the layout gave
            // it, or everything after it — the marker, the `+`, the notice — is drawn
            // one column left of where the click test looks.
            let drawn = chrome + display_width(&name);
            if drawn < tab_w {
                let background = match tab.is_active {
                    true => "\x1b[48;2;64;61;82m",
                    false => "\x1b[48;2;38;35;58m",
                };
                write!(writer, "{background}")?;
                write_blanks(writer, tab_w - drawn)?;
                write!(writer, "\x1b[0m")?;
            }

            // Gap between tabs in dark bar background (#0d0e12)
            write!(writer, "\x1b[48;2;31;29;46m ")?;
        }

        if strip.right() > 0 {
            write!(writer, "\x1b[48;2;31;29;46m\x1b[38;2;144;140;170m")?;
            tabstrip::write_right_marker(writer, strip.hidden_right())?;
            write!(writer, "\x1b[0m")?;
        }
        // The row's own arithmetic is not accumulated card by card: it is the
        // layout's, so the `+`, the hint and the notice are placed where the click
        // test looks for them.
        let mut current_width = strip.total_col();

        // The name of a new tab is typed right where the tab appears: while the
        // create editor is open its card takes the `+` button's place. Its columns
        // were reserved above, so it is always drawn; only a card wider than the
        // whole bar is cut, and then it is cut, never dropped.
        if let Some(text) = create_text.as_deref() {
            // The card plus the gap after it is what it costs, so the gap is reserved
            // here too: clipping to the card alone ended it one column past the bar
            // and wrapped the row.
            let room = (cols as usize).saturating_sub(current_width);
            if room > CARD_CHROME {
                // `room` is the card plus the gap after it, so the text has to leave
                // that column free: the comparison is strict.
                let text = match display_width(text) + CARD_CHROME < room {
                    true => text.to_string(),
                    false => crate::width::truncate(text, room - CARD_CHROME - 1),
                };
                write!(
                    writer,
                    "\x1b[48;2;64;61;82m  \x1b[38;2;144;140;170m+ \x1b[38;2;224;222;244m\x1b[1m{}\x1b[0m\x1b[48;2;64;61;82m  \x1b[0m",
                    text
                )?;
                write!(writer, "\x1b[48;2;31;29;46m ")?;
                current_width += calc_tab_width(&text, true, false, 0) + 1;
            }
        } else if new_tab_fits(current_width, cols as usize) {
            write!(
                writer,
                "\x1b[48;2;38;35;58m\x1b[38;2;144;140;170m + \x1b[0m\x1b[48;2;31;29;46m "
            )?;
            // The button is four columns wide, and the hint that follows starts
            // after them: not accounting for it put the two on top of each other.
            current_width += NEW_TAB_WIDTH;
        }

        if is_prefix {
            write!(writer, "\x1b[48;2;234;179;8m\x1b[38;2;0;0;0m\x1b[1m ^A \x1b[0m")?;
        } else {
            // The free columns at the right of the bar are asked for in one order: a
            // blocked agent's button first, because it is actionable, and this
            // window's own last word otherwise — a keystroke that produced no tab has
            // to land somewhere the user is already looking, sidebar open or not.
            //
            // While the create card is open the bar takes no clicks, so the hint
            // stays away; the notice does not, and it is drawn next to the card.
            let hint = match editor.is_none() {
                true => approve::hint(
                    tabs.iter().map(|tab| tab.terminal),
                    current_width,
                    cols as usize,
                ),
                false => None,
            };
            // A blocked agent is answered from here: the question it asked and the
            // button that presses Enter for the user. The same layout decides where a
            // click lands, so drawing and hit-testing cannot drift apart.
            if let Some((_, hint)) = hint {
                let cursor = current_width;
                if hint.first_col > cursor {
                    write_blanks(writer, hint.first_col - cursor)?;
                }
                write!(
                    writer,
                    "\x1b[38;2;212;212;216m{}\x1b[0m\x1b[48;2;232;121;249m\x1b[38;2;13;14;18m\x1b[1m{}\x1b[0m",
                    hint.text, approve::BUTTON_LABEL
                )?;
            } else {
                // Nothing is asking to be answered, so the columns say what this
                // window last failed to do: a refusal the user caused with a keystroke
                // has to leave a mark on the row they are looking at.
                draw_notice(writer, self.notice.as_deref(), current_width, cols)?;
            }
        }
        Ok(())
    }


}

/// The SGR code for a named colour, or `None` when it means "the default".
///
/// The reset that starts the escape already set the default, so `39`/`49` after it
/// were two escapes per style change that changed nothing.
fn named_code(named: NamedColor, is_fg: bool) -> Option<u16> {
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
        _ => return None,
    };
    Some(code)
}

/// Append the colour part of an SGR escape, and nothing for the default colours.
fn push_color(buf: &mut Vec<u8>, color: Color, is_fg: bool) {
    let lead = if is_fg { ";38" } else { ";48" };
    match color {
        Color::Named(named) => {
            if let Some(code) = named_code(named, is_fg) {
                let _ = write!(buf, ";{code}");
            }
        }
        Color::Indexed(idx) => {
            let _ = write!(buf, "{lead};5;{idx}");
        }
        Color::Spec(rgb) => {
            let _ = write!(buf, "{lead};2;{};{};{}", rgb.r, rgb.g, rgb.b);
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
    fn the_synchronized_update_markers_follow_the_host_capability() {
        let mut vt = emulator(40, 6);
        vt.advance(b"hello");

        // Default: a frame is wrapped, which is what Windows Terminal consumes.
        let mut renderer = Renderer::new(TabBarPosition::Top);
        let wrapped = frame(&mut renderer, &vt, 40, 6);
        assert!(wrapped.starts_with("\x1b[?2026h"), "frame must open with 2026h: {wrapped:?}");
        assert!(wrapped.ends_with("\x1b[?2026l"), "frame must close with 2026l: {wrapped:?}");

        // A host that said it does not implement the mode gets the same frame
        // without the two markers, and with the cursor still hidden.
        let mut renderer = Renderer::new(TabBarPosition::Top);
        renderer.sync_output = false;
        let plain = frame(&mut renderer, &vt, 40, 6);
        assert!(!plain.contains("2026"), "no marker may survive: {plain:?}");
        assert!(plain.contains("hello"), "the content still has to be painted: {plain:?}");
        assert!(plain.starts_with("\x1b[?25l"), "cursor hiding is not part of 2026: {plain:?}");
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
        let mut screen = emulator(cols, rows);
        paint_into(&mut screen, renderer, source, cols, rows);
        screen_text(&screen, rows)
    }

    /// Paint one frame into a screen emulator that keeps what the previous frames
    /// left on it: the terminal the user reads is one screen across many frames.
    fn paint_into(
        screen: &mut VtEmulator,
        renderer: &mut Renderer,
        source: &VtEmulator,
        cols: u16,
        rows: u16,
    ) {
        let mut out: Vec<u8> = Vec::new();
        renderer
            .render_frame(&mut out, source, &[], None, cols, rows, false, None)
            .expect("render_frame");
        screen.advance(&out);
    }

    /// What a screen emulator shows, one string per row.
    fn screen_text(screen: &VtEmulator, rows: u16) -> Vec<String> {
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
                Some(EditorView::Rename(TabRenameView {
                    tab_idx: 0,
                    buffer: "bui",
                    taken: false,
                })),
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

    fn blocked(address: &str, name: &str, msg: &str) -> Terminal {
        serde_json::from_value(serde_json::json!({
            "address": address,
            "name": name,
            "title": "",
            "state": "live",
            "labels": {},
            "status": { "state": "blocked", "msg": msg },
        }))
        .expect("terminal json")
    }

    fn live(address: &str, name: &str) -> Terminal {
        serde_json::from_value(serde_json::json!({
            "address": address,
            "name": name,
            "title": "",
            "state": "live",
            "labels": {},
        }))
        .expect("terminal json")
    }

    fn tab_bar_frame(terminals: &[Terminal], editor: Option<EditorView<'_>>) -> String {
        tab_bar_frame_with(terminals, editor, 80, None)
    }

    /// The same, on a bar of `cols` columns, and with the bar's own notice set.
    fn tab_bar_frame_with(
        terminals: &[Terminal],
        editor: Option<EditorView<'_>>,
        cols: u16,
        notice: Option<&str>,
    ) -> String {
        let vt = emulator(cols, 24);
        let tabs: Vec<TabItem> = terminals
            .iter()
            .enumerate()
            .map(|(idx, terminal)| TabItem {
                terminal,
                unread_alert: false,
                is_active: idx == 0,
            })
            .collect();
        let mut out: Vec<u8> = Vec::new();
        let mut renderer = Renderer::new(TabBarPosition::Top);
        renderer.set_notice(notice);
        renderer
            .render_frame(&mut out, &vt, &tabs, None, cols, 24, false, editor)
            .expect("render_frame");
        String::from_utf8_lossy(&out).into_owned()
    }

    /// The name of a new tab is typed on the bar, where the tab will appear.
    #[test]
    fn the_card_of_a_new_tab_shows_the_name_being_typed() {
        let terminals = [live("t1", "shell")];

        let text = tab_bar_frame(
            &terminals,
            Some(EditorView::Create {
                buffer: "demo-w",
                taken: false,
            }),
        );

        assert!(
            text.contains("\u{270e} demo-w\u{2588}"),
            "the create card shows the name and a caret: {text:?}"
        );
        assert!(
            !text.contains(" + "),
            "the `+` button gives its place to the card: {text:?}"
        );
    }

    /// A bar of `cols` columns with `active` selected, which is what a click or a
    /// `Ctrl+A n` leaves behind.
    fn tab_bar_frame_active(terminals: &[Terminal], active: usize, cols: u16) -> String {
        let vt = emulator(cols, 24);
        let tabs: Vec<TabItem> = terminals
            .iter()
            .enumerate()
            .map(|(idx, terminal)| TabItem {
                terminal,
                unread_alert: false,
                is_active: idx == active,
            })
            .collect();
        let mut out: Vec<u8> = Vec::new();
        let mut renderer = Renderer::new(TabBarPosition::Top);
        renderer
            .render_frame(&mut out, &vt, &tabs, None, cols, 24, false, None)
            .expect("render_frame");
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Reported: with more tabs than the window is wide, the newer ones were never
    /// drawn and nothing on the row said so. The strip ends on a count now, and the
    /// `+` button keeps the columns it needs.
    #[test]
    fn a_strip_wider_than_the_bar_says_how_many_tabs_stay_out() {
        let terminals: Vec<Terminal> = (0..8)
            .map(|idx| live(&format!("t{idx}"), &format!("tab-{idx}")))
            .collect();

        let text = tab_bar_frame_with(&terminals, None, 60, None);

        assert!(
            text.contains("4›"),
            "the bar says four tabs stay out on the right: {text:?}"
        );
        assert!(!text.contains("tab-7"), "the last tab does not fit: {text:?}");
        assert!(text.contains(" + "), "the `+` button keeps its columns: {text:?}");
    }

    /// The tab the user is typing in is never one of the ones that stays out.
    #[test]
    fn the_strip_slides_to_show_the_active_tab_and_says_what_is_left() {
        let terminals: Vec<Terminal> = (0..8)
            .map(|idx| live(&format!("t{idx}"), &format!("tab-{idx}")))
            .collect();

        let text = tab_bar_frame_active(&terminals, 7, 60);

        assert!(text.contains("tab-7"), "the active tab is drawn: {text:?}");
        assert!(!text.contains("tab-0"), "the first card gave way: {text:?}");
        assert!(
            text.contains("‹"),
            "the bar says how many tabs are to the left: {text:?}"
        );
    }

    /// The create card owns the keyboard, so it is the tabs that leave when the
    /// bar is full, never the card: an editor pushed off the row kept taking
    /// keystrokes into something the user could not see.
    #[test]
    fn the_create_card_is_drawn_even_when_the_strip_already_filled_the_bar() {
        let terminals: Vec<Terminal> = (0..12)
            .map(|idx| live(&format!("t{idx}"), "a-long-tab-name"))
            .collect();

        let text = tab_bar_frame(
            &terminals,
            Some(EditorView::Create {
                buffer: "demo-w",
                taken: false,
            }),
        );

        assert!(
            text.contains("\u{270e} demo-w\u{2588}"),
            "the create card is on the bar even when the tabs filled it: {text:?}"
        );
    }

    /// The gap after the last tab is part of what drawing that tab costs. Checking only
    /// its own width let a tab of exactly the reserved budget be drawn, its gap take
    /// the column the card had reserved, and the card be cut down to its chrome: the
    /// caret disappeared from a card that still owned every keystroke.
    #[test]
    fn a_tab_whose_gap_would_eat_the_card_is_the_one_that_leaves() {
        // 40 columns: the create card is 15 wide and its gap 1, which leaves the tabs
        // 24 — and the tab alone is exactly those 24 columns.
        let terminals = [live("t1", "abcdefghijklmnopqr")];

        let text = tab_bar_frame_with(
            &terminals,
            Some(EditorView::Create {
                buffer: "demo-w",
                taken: false,
            }),
            40,
            None,
        );

        assert!(
            text.contains("\u{270e} demo-w\u{2588}"),
            "the card keeps the caret that marks where typing lands: {text:?}"
        );
        assert!(
            !text.contains("abcdefghijklmnopqr"),
            "the tab whose gap would cut the card is the one that leaves: {text:?}"
        );
    }

    /// A tab the core refused is said on the bar itself: the sidebar can be closed, and
    /// a keystroke that produced nothing has to leave a mark somewhere in sight.
    #[test]
    fn the_bar_says_why_a_tab_was_refused_when_the_sidebar_cannot() {
        let terminals = [live("t1", "shell")];

        let text = tab_bar_frame_with(
            &terminals,
            None,
            80,
            Some("the core refused a new tab: name_taken"),
        );

        assert!(
            text.contains("the core refused a new tab"),
            "the bar carries the refusal: {text:?}"
        );

        let quiet = tab_bar_frame_with(&terminals, None, 80, None);
        assert!(
            !quiet.contains("refused"),
            "with nothing to say the row stays quiet: {quiet:?}"
        );
    }

    /// The notice and the create card share the row: the refusal that closes the card
    /// arrives while the next name is already being typed.
    #[test]
    fn the_notice_is_drawn_next_to_the_create_card() {
        let terminals = [live("t1", "shell")];

        let text = tab_bar_frame_with(
            &terminals,
            Some(EditorView::Create {
                buffer: "demo-w",
                taken: false,
            }),
            80,
            Some("the core refused a new tab"),
        );

        assert!(text.contains("\u{270e} demo-w\u{2588}"), "{text:?}");
        assert!(text.contains("the core refused a new tab"), "{text:?}");
    }

    /// A blocked agent is answered from the bar, so its button outranks the notice: the
    /// actionable thing keeps the columns, and the line is still in the sidebar.
    #[test]
    fn a_blocked_agents_button_outranks_the_notice() {
        let terminals = [blocked("t1", "shell", "Allow guarded git push?")];

        let text = tab_bar_frame_with(&terminals, None, 80, Some("the core refused a new tab"));

        assert!(
            text.contains(approve::BUTTON_LABEL),
            "the button is still there: {text:?}"
        );
        assert!(
            !text.contains("the core refused"),
            "the notice gives way to it: {text:?}"
        );
    }

    /// A name the core already holds would be refused there, so the card says so
    /// before Enter. The rule itself lives in `tabstrip::name_is_taken`; here it is
    /// only drawn.
    #[test]
    fn a_create_card_that_was_told_the_name_is_taken_says_so() {
        let terminals = [live("t1", "demo-w"), live("t2", "shell")];

        let text = tab_bar_frame(
            &terminals,
            Some(EditorView::Create {
                buffer: "demo-w",
                taken: true,
            }),
        );

        assert!(
            text.contains("\u{270e} demo-w\u{2588} (taken)"),
            "the card says the name is taken: {text:?}"
        );
    }

    /// A label that repeats another tab's name would make that tab answer for
    /// this one: the rename card says so too.
    #[test]
    fn a_rename_card_that_was_told_the_label_is_taken_says_so() {
        let terminals = [live("t1", "demo-w"), live("t2", "other")];

        let text = tab_bar_frame(
            &terminals,
            Some(EditorView::Rename(TabRenameView {
                tab_idx: 1,
                buffer: "demo-w",
                taken: true,
            })),
        );

        assert!(
            text.contains("\u{270e} demo-w\u{2588} (taken)"),
            "the rename card names the conflict: {text:?}"
        );
    }

    #[test]
    fn a_free_label_is_not_marked() {
        let terminals = [live("t1", "demo-w"), live("t2", "other")];

        let text = tab_bar_frame(
            &terminals,
            Some(EditorView::Rename(TabRenameView {
                tab_idx: 1,
                buffer: "obra-2",
                taken: false,
            })),
        );

        assert!(text.contains("\u{270e} obra-2\u{2588}"), "{text:?}");
        assert!(!text.contains("(taken)"), "no conflict to name: {text:?}");
    }

    /// An open editor owns the bar: the approve button is not drawn while it is,
    /// because the click that would press it is swallowed by the editor.
    #[test]
    fn the_approve_hint_is_not_drawn_while_an_editor_owns_the_bar() {
        let terminals = [blocked("t1", "shell", "Allow guarded git push?")];

        let idle = tab_bar_frame(&terminals, None);
        assert!(
            idle.contains(approve::BUTTON_LABEL),
            "the hint has its place when no editor is open: {idle:?}"
        );

        // The rename editor, not the create one: the create card replaces the `+`
        // in the same columns the hint starts after, while the rename card leaves
        // the bar otherwise untouched, which is the case that has to be pinned.
        let editing = tab_bar_frame(
            &terminals,
            Some(EditorView::Rename(TabRenameView {
                tab_idx: 0,
                buffer: "shell2",
                taken: false,
            })),
        );
        assert!(
            !editing.contains(approve::BUTTON_LABEL),
            "the editor owns the bar: {editing:?}"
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

    /// A row painted up to the last column keeps its last character.
    ///
    /// The status line right-aligned to the edge (`auto · Gemini 4 Neon · high`)
    /// ended in `... · hig`. Printing in the last column leaves the cursor *on*
    /// that column waiting to wrap, and `CSI K` from there erases the cell it is
    /// standing on. The emulator these tests run on (alacritty) ignores `CSI K`
    /// while the cursor waits to wrap, so the screen alone cannot show the bug:
    /// the bytes right after the last character are what pin the rule, and the
    /// screen proves the row reaches the edge whole.
    #[test]
    fn a_row_that_reaches_the_last_column_keeps_its_last_character() {
        let (cols, rows) = (32u16, 3u16); // the tab bar takes the first row
        let status = "auto · Gemini 4 Neon · high";
        // Right-aligned: painted from column `start`, and its last character in
        // the last column of the screen.
        let start = cols - display_width(status) as u16 + 1;
        let full = "0123456789abcdef".repeat(2);

        let mut source = emulator(cols, 2);
        source.advance(format!("\x1b[1;{start}H{status}").as_bytes());
        let mut renderer = Renderer::new(TabBarPosition::Top);
        let painted = frame(&mut renderer, &source, cols, rows);
        assert!(
            !painted.contains(&format!("{status}\x1b[0m\x1b[K")),
            "the row ends in the last column, so nothing may be erased there: {painted:?}"
        );
        let mut screen = emulator(cols, rows);
        screen.advance(painted.as_bytes());
        let shown = screen_text(&screen, rows);
        assert_eq!(
            shown[1].trim_end(),
            format!("{}{}", " ".repeat(start.saturating_sub(1) as usize), status),
            "the right-aligned row lost its last character: {:?}",
            shown[1]
        );

        // Full width: every column painted, the last one included.
        let mut source = emulator(cols, 2);
        source.advance(full.as_bytes());
        let mut renderer = Renderer::new(TabBarPosition::Top);
        let painted = frame(&mut renderer, &source, cols, rows);
        assert!(
            !painted.contains(&format!("{full}\x1b[0m\x1b[K")),
            "a full-width row must not erase its own last cell: {painted:?}"
        );
        let mut screen = emulator(cols, rows);
        screen.advance(painted.as_bytes());
        let shown = screen_text(&screen, rows);
        assert_eq!(
            shown[1].trim_end(),
            full,
            "the full-width row lost its last character: {:?}",
            shown[1]
        );
    }

    /// The other half of the same decision: a row that no longer reaches the edge
    /// still erases what the previous frame left after it.
    #[test]
    fn a_shorter_row_erases_the_cells_the_previous_frame_left_after_it() {
        let (cols, rows) = (32u16, 3u16);
        let long = "0123456789abcdef".repeat(2);
        let short = "auto · Gemini 4 Neon";

        let mut source = emulator(cols, 2);
        source.advance(long.as_bytes());
        let mut renderer = Renderer::new(TabBarPosition::Top);
        let mut screen = emulator(cols, rows);
        paint_into(&mut screen, &mut renderer, &source, cols, rows);

        let first = screen_text(&screen, rows);
        assert_eq!(
            first[1].trim_end(),
            long,
            "the full-width row must be intact: {first:?}"
        );

        // The same row, next frame, shorter: its tail has to go.
        source.advance(b"\x1b[1;1H");
        source.advance(short.as_bytes());
        source.advance(b"\x1b[K");
        let mut out: Vec<u8> = Vec::new();
        renderer
            .render_frame(&mut out, &source, &[], None, cols, rows, false, None)
            .expect("render_frame");
        let painted = String::from_utf8_lossy(&out).into_owned();
        assert!(
            painted.contains(&format!("{short}\x1b[0m\x1b[K")),
            "a row that stops short of the edge still has to erase the rest: {painted:?}"
        );

        screen.advance(&out);
        let after = screen_text(&screen, rows);
        assert_eq!(
            after[1].trim_end(),
            short,
            "the cells of the old row survived the shorter one: {:?}",
            after[1]
        );
    }

    /// A double-width glyph in the last two columns is two cells and one
    /// character: erasing from the last column would cut it in half.
    #[test]
    fn a_wide_character_in_the_last_two_columns_survives() {
        let (cols, rows) = (32u16, 3u16);
        let mut source = emulator(cols, 2);
        // `世` is two columns wide: written in column 31 it fills 31 and 32.
        source.advance("\x1b[1;31H世".as_bytes());
        let mut renderer = Renderer::new(TabBarPosition::Top);

        let painted = frame(&mut renderer, &source, cols, rows);
        assert!(
            !painted.contains("世\x1b[0m\x1b[K"),
            "the wide character ends in the last column: {painted:?}"
        );
        let mut screen = emulator(cols, rows);
        screen.advance(painted.as_bytes());
        let shown = screen_text(&screen, rows);
        assert_eq!(
            shown[1].trim_end(),
            format!("{}世", " ".repeat(30)),
            "the wide character at the edge was erased: {:?}",
            shown[1]
        );
    }
}
