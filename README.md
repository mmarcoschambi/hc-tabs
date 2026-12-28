# hc-tabs

A native Windows TUI client for [herdr-core](https://herdr.dev/core/) (`hc`): a tabbed
window over the terminals the core keeps alive, built for people who want the old
herdr TUI workflow without a GUI and without paying for it in latency.

```
┌  ✦ lead  │  π hc-tabs-w  │  ⌥ agent-w  │ + ─────────────────────────┐
│                                                                            │
│  the core owns the terminals; hc-tabs owns what you see and how you        │
│  switch between them                                                       │
└────────────────────────────────────────────────────────────────────────────┘
```

## Why another terminal UI

It talks to the core over its named pipe and draws ANSI directly: no GUI, no
Electron, no async runtime, no `ratatui`.

| what | why it matters |
| --- | --- |
| One `WriteFile` per frame | the frame is built in a 64 KB buffer and leaves between `ESC[?2026h` and `ESC[?2026l`, so nothing half-painted reaches the screen |
| Per-row diffing | a keystroke repaints the row it changed, not the 40 rows around it |
| SGR deduplicated per cell | a plain-text frame costs ~90% fewer bytes than one escape block per cell |
| Cached sidebar tree | 86.6 → 63.8 µs per frame on a 70-entry tree (−26%) |
| VT parsing in place | `alacritty_terminal`'s grid with 500 lines of scrollback, no second emulator |

Measured on this machine, 150x40, plain text: 2,642 bytes per frame against
26,502 before deduplication. The numbers live in `scripts/bench-results/`.

## What it does

- **Tabs** for every terminal of a space: rename (`herdr.tab`), drag to reorder
  (`herdr.order`), and both survive restarts because they live in the core's labels.
- **A tab created with a name is called that in the core too**, so `hc send <tab>`
  reaches it from any console. `hc-tabs new --name demo-w` writes the core name and
  the `herdr.tab` label together; a restored tab takes the name its label shows when
  it never had one. The core has no rename, so a tab renamed later keeps the name it
  was born with and `hc ls --label herdr.tab=<name> --json` is how to find it.
- **New tabs inherit the active one's working directory**, including directories
  the user `cd`'d into after the tab was created.
- **Closing a tab is final**: the tab leaves its space before the kill, so a
  restart cannot bring it back.
- **Restore after a reboot** puts each agent back with the launcher it ran with
  (`gentle-shell` vs a bare `pi`) and the directory it worked in, pinned to its
  session id when the agent recorded one. The id is pinned in the
  `herdr.session` label whenever a source states it plainly: Pi's and AGY's
  hooks write it directly (`scripts/pi/`, `scripts/agy/`), OpenCode's is read
  from the session records the core tracks, Junie's from its per-process
  registry, and a pinned launch flag (`--conversation`, `-s`, `--session`,
  `--session-id`) is captured from the running argv. A session another tab of
  the space already claims is never written down: in a folder several tabs
  share, `-c` lands on whichever session ran last, which is the pinned sibling's.
  Without a known id the resume falls back to `-c`, and a `-c` tab of the same
  agent in a folder whose session another tab pins opens a fresh one instead of
  that same conversation. A command captured with its own arguments keeps them:
  session flags are only read for the agents hc-tabs resumes by convention
  (`pi`, `opencode`, `agy`, `junie`), so `codex -s workspace-write` keeps its
  sandbox mode, and another agent's pinned session never reaches it because each
  agent reads its own session store. The one exception is the very same command
  twice in one folder: the second copy starts fresh, as it always did. The
  launcher itself comes from the running argv, or from the status the agent
  announces when a restored tab still reports the parked shell as its
  foreground. A Pi tab that never recorded one resumes as a bare `pi`; set
  `pi_launcher = "gentle-shell"` under `[restore]` in `%APPDATA%\herdr\config.toml`
  to change that default, which is the only way a tab opened before the launcher
  was captured comes back with the harness. The configured default is the last
  resort: a launcher recorded in `herdr.launcher`, or the harness announced in the
  tab's status, always wins, and only `pi` reads it. A bare program in
  `herdr.restore_cmd` names the agent, not the launcher, so with a default set the
  program comes from the default; pin `herdr.launcher` to keep a bare `pi`.
- **Notifications** for `done`/`blocked`/`error` and finished processes, named
  `space · tab`, with a sound and, for a blocked agent, an **Aceptar** button in
  the toast that answers the dialog without leaving what you are doing.
- **Sidebar** file tree, built-in clipboard (text and screenshots), scrollback,
  and Shift-free mouse selection.

## Requirements

- Windows 10/11
- `herdr-core` (`hc`) running, with the default session or `--session`
- Rust 1.87+ to build

## Build and run

```powershell
cargo build --release
.\target\release\hc-tabs.exe --space work
```

| flag | meaning |
| --- | --- |
| `--space <name>` | show only the tabs labelled with that space |
| `--session <name>` / `--socket <path>` | use another core |
| `--sidebar` | open with the file tree |
| `--bottom` | tab bar at the bottom |
| `--no-restore` | do not resume the agents a restart parked |
| `--notify-sound <system|file.wav>` / `--no-sound` / `--no-notify` | alerts |
| `--no-bell` | ignore the terminal bell |

## Keys

| key | action |
| --- | --- |
| `Ctrl+A n` / `c` | new tab: type its name, Enter on an empty one opens an unnamed shell (in the active tab's directory, selected) |
| `Ctrl+A o` | open a throwaway terminal **window** in the active tab's directory: not a tab, nothing to restore |
| `Ctrl+A ,` / `r` | rename the tab inline |
| `Ctrl+A x` | close the tab |
| `Ctrl+Tab`, `Ctrl+PageDown`, `Ctrl+A →` | next tab |
| `Ctrl+Shift+Tab`, `Ctrl+PageUp`, `Ctrl+A p` / `←` / `BackTab` | previous tab |
| `Ctrl+A y` / `Y` | answer yes/no to a blocked agent |
| `Ctrl+A d` / `q` | detach (leaves the terminals running in the core) |
| `Ctrl+A b` / `e` | toggle the file sidebar (`Ctrl+B` is **forwarded to the pane**) |
| `Shift+Tab` | **forwarded to the pane**: agents like AGY switch their plan mode with it |

Mouse: wheel scrolls, click selects, double click or right click renames, drag
reorders. Hold `Shift` to forward the mouse to a program that reports it.

### A shell without a tab

`Ctrl+A o` opens a terminal window on the same directory the next tab would start in,
in Windows Terminal, then Alacritty, then a plain console with `pwsh` (or `powershell`
when PowerShell 7 is not installed). Windows Terminal comes first because it measured
lighter and faster than Alacritty on the same grid: 29.9 MB of private memory against
116.8 MB, and 1.76x the frame throughput on an alt-screen workload. Alacritty keeps
cold start (264 ms against 346 ms) and stays as the fallback. The window belongs to the
desktop, not to this client: no terminal in the core, no name, no `keep` promise, and
closing `hc-tabs` leaves it running. Use `Ctrl+A n` when the shell is meant to come back
after a restart.

### Tabs that do not fit

The strip draws the tabs that fit and says how many stayed out: `‹3` on the left,
`4›` on the right. The window always contains the active tab, so moving to a hidden
one (`Ctrl+Tab`, `Ctrl+A 9`) brings it into view. The `+` button keeps its columns
whether or not the strip is full, and a tab wider than the whole bar is drawn cut
instead of leaving the strip empty.

## Editing a space

A space is not an object in the core: it is the label `herdr.space` on every terminal
plus one entry in the `herdr-app` document the herdr app reads. Both are edited here,
without opening a window, so a launcher can rename or remove a space while this client
is closed:

```powershell
hc-tabs space rename demo-bloqueo demo
hc-tabs space rm demo-bloqueo
```

A rename rewrites the labels and then carries the document's entry over: it keeps the
id, the folder and the split layouts the app gave that space, instead of deleting it as
gone and rebuilding it from a working directory.

It writes nothing when the new name is empty, is the one it already has, already
belongs to another space, or names a space no terminal carries; if another client
takes the name between the check and the write, the labels are put back. `space rm`
takes every tab of the space out of the space *before* the kill, waits up to three
seconds for the core to report those terminals finished, drops them, and publishes the
document again, so a restart cannot bring the space back.

Exit codes: `2` when the edit was refused and nothing changed, `1` for a missing or
unknown verb, or when the core does not answer.

## Listing a space

`hc-tabs ls` prints the tabs of one space, in the order the strip draws them, without
opening a window:

```powershell
hc-tabs ls                 # the space of the terminal it runs in (HC_TERMINAL_ID)
hc-tabs ls --space demo    # or the one it is asked for
hc-tabs --space demo ls    # the same request, with the space before the verb
```

One line per tab: the address, the name `hc send` accepts, and the program running now.
A `-` in the name column means the tab was born unnamed, so only its address reaches
it. The program column is what runs now, never a `herdr.agent` label an agent that
already ended left behind: a parked shell reads `pwsh`, not the `pi` it used to be. A
space with no tabs prints nothing, and from outside any terminal `ls` lists them all.

## Creating a named tab

A terminal's name is set by the core when it starts and never changes, so a tab that
only carries the `herdr.tab` label cannot be reached with `hc send <tab>`. Creating it
with a name writes both, without opening a window:

```powershell
hc-tabs new --name demo-w --cwd C:\dev\demo-260
hc-tabs --space demo new --name demo-lead --cwd C:\dev\demo-260
```

The name is `1-32` of `a-z 0-9 - _` and must not belong to a live terminal (`hc` keeps
names unique among live ones). It is used exactly as typed: nothing is trimmed or
slugified, and anything else is refused with exit `2` before the core is asked to
create anything, even when the core is not running. A name the core would reject is
never rewritten into a different one, and a name another live tab holds, in this space
or any other, is never borrowed.

The tab is created like the strip's `+`: a shell in `--cwd` (the core's own directory
when it was left out), labelled with the space when one was named, and kept as a live
shell when the core restarts. A space that does not exist yet starts with the first tab
that names it.

The strip asks for the same name: `Ctrl+A n` (or `c`, or the `+`) opens a card where the
new tab will appear, and that field takes only what a name can hold (`a-z 0-9 - _`, up to
32), so what the card shows is exactly what `hc` will answer to. Enter on an empty field
opens an unnamed shell, as before; Esc opens nothing. A name another live terminal holds
is marked `(taken)` and Enter waits, because the core would refuse it and the tab would
never appear. The rename editor refuses the same conflict in reverse: a label that
repeats another live terminal's name would make that one answer for this tab.

A rename in the strip writes the label only. The core has no `terminal.rename`, so the
name a tab was created with stays, and `hc send` answers to it; the label is what to
match when the tab was renamed afterwards:

```powershell
hc ls --label herdr.tab=demo-w --json
```

## Notifications on Windows

Toasts are posted as the app id `hc-tabs`. Register it once per user so Windows
shows the banner and delivers button clicks back to the process:

```powershell
reg add "HKCU\Software\Classes\AppUserModelId\hc-tabs" /v DisplayName /t REG_SZ /d "hc-tabs" /f
```

If the banner does not appear, enable `hc-tabs` under Settings → System →
Notifications.

## Environment

Five knobs, all optional, all read once when a window starts:

| Variable | Default | What it does |
| --- | --- | --- |
| `HC_TABS_HISTORY` | `500` | Scrollback lines each visited tab keeps. It is also the replay length asked of the core on every attach, and the whole pool is `4 × this`. A value outside `0..=20000`, or anything that is not a plain count, is ignored and the default stands. |
| `HC_TABS_SYNC2026` | unset (ask the host) | Force synchronized output on or off and keep it for the session. `0` turns the `CSI ? 2026 h/l` markers off, which is what makes the difference visible. |
| `HC_TABS_NATIVE` | unset (where the host is) | Force the native classic-console skin on or off. On a `conhost.exe` window the client asks for `JetBrainsMono NF` at 17 px, clears `ENABLE_QUICK_EDIT_MODE` and puts its own icon on the title bar (`WM_SETICON`, the icon family embedded in the binary and generated from `scripts/icon/hc-tabs-mark.svg`; the taskbar button is the console host's, and no message from this process changes it). The executable carries the same family as a resource (`assets/hc-tabs.rc`, compiled by `build.rs` through the SDK's `rc.exe`, with the version strings the properties panel shows), so Explorer and the Start menu draw it without running the program; a machine without `rc.exe` still builds and simply has no icon resource, and `python scripts/icon/build_icon.py --install` refreshes the copy the shortcuts point at. under Windows Terminal the window follows the terminal's own settings, so the skin stays off unless this says `1`. A face the machine does not have leaves the current font in place. |
| `HC_TABS_ALPHA` | unset (opaque) | Shade the whole console window to an alpha byte, 1–254, the same scale `SetLayeredWindowAttributes` takes. Off by default: a layered window makes GDI drop ClearType and tints the glyphs along with the background, so the frame reads dim next to a terminal that keeps its text crisp. `0`, `255` and anything that is not a byte leave the window opaque. |
| `HC_TABS_BG` | unset (the host's background) | Paint the cells a program left on the default background with the client's own shade, so the pane area stops sitting on the console's near-black. Rosé Pine's own steps: `dusk` (`#181721`, the deepest the palette goes), `base` (`#191724`), `surface` (`#1F1D2E`) and `overlay` (`#26233A`), the lift that stops the pane reading as black. Four earlier shades still answer: `charcoal` (`#181920`), `graphite` (`#1E2029`), `rose` (`#1F1924`) and `slate` (`#282A36`). Anything else, a hex literal included, leaves the host's background. The chrome is painted from the same palette, one step above the deepest shade: `surface` for the bars, `overlay` for an inactive card and the highlight step (`#403D52`) for the active one. On a classic console the shade is also written to the console's own default background (palette entry 0, restored on exit), because the band `conhost` keeps under the last row is filled from there and no escape reaches it; that window's own scrollbar is hidden and put back on the way out, since the client keeps its own scrollback and the strip only took a column of chrome. |
| `HC_TABS_CURSOR` | unset (`bar`) | The one cursor shape every pane shows. A program's own `DECSCUSR` stops inside its pane — the client is the only writer on the real console — so this is where the shape is chosen: `bar` (thin and blinking), `steady-bar`, `block`, `steady-block`, `underline`, `steady-underline`, or `default` to hand the console's own shape back. An unknown word keeps the bar, because falling back to the console default is the defect this variable exists to fix. The shape is only drawn when the program inside the pane leaves the cursor to the terminal: a program that hides it (`CSI ? 25 l`) and paints its own caret keeps its own, so a pane never shows two carets on one cell. |

On startup the client asks the host whether it implements synchronized output
(`CSI ? 2026 $ p`, DECRQM). Only an explicit "this mode does not exist" answer
(`2026;0` or `2026;4`) turns the markers off; a host that never answers keeps them,
because a host without the mode ignores the markers and a host with it must not lose
them. Windows Terminal answers `2026;2`; `conhost.exe` and a standalone
`OpenConsole.exe` do not answer at all.

## Tests

```powershell
cargo test
```

The core-facing parts are pure by design (`restore`, `tabstrip`, `newterm`,
`close`, `notify`): the RPC and the painting stay in `main.rs`.

## License

MIT — see [LICENSE](LICENSE).
