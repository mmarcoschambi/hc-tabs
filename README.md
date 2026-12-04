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
| One `WriteFile` per frame | the frame is built in a 512 KB buffer and leaves between `ESC[?2026h` and `ESC[?2026l`, so nothing half-painted reaches the screen |
| Per-row diffing | a keystroke repaints the row it changed, not the 40 rows around it |
| SGR deduplicated per cell | a plain-text frame costs ~90% fewer bytes than one escape block per cell |
| Cached sidebar tree | 86.6 → 63.8 µs per frame on a 70-entry tree (−26%) |
| VT parsing in place | `alacritty_terminal`'s grid with 2,000 lines of scrollback, no second emulator |

Measured on this machine, 150x40, plain text: 2,642 bytes per frame against
26,502 before deduplication. The numbers live in `scripts/bench-results/`.

## What it does

- **Tabs** for every terminal of a space: rename (`herdr.tab`), drag to reorder
  (`herdr.order`), and both survive restarts because they live in the core's labels.
- **New tabs inherit the active one's working directory**, including directories
  the user `cd`'d into after the tab was created.
- **Closing a tab is final**: the tab leaves its space before the kill, so a
  restart cannot bring it back.
- **Restore after a reboot** puts each agent back with the launcher it ran with
  (`gentle-shell` vs a bare `pi`) and the directory it worked in, pinned to its
  session id when the agent recorded one.
- **Notifications** for `done`/`blocked`/`error` and finished processes, named
  `space · tab`, with a sound and, for a blocked agent, an **Aceptar** button in
  the toast that answers the dialog without leaving what you are doing.
- **Sidebar** file tree, built-in clipboard (text and screenshots), scrollback,
  and Shift-free mouse selection.

## Requirements

- Windows 10/11
- `herdr-core` (`hc`) running, with the default session or `--session`
- Rust 1.80+ to build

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
| `Ctrl+A n` / `c` | new tab (in the active tab's directory, selected) |
| `Ctrl+A ,` / `r` | rename the tab inline |
| `Ctrl+A x` | close the tab |
| `Ctrl+Tab`, `Ctrl+PageDown`, `Ctrl+A →` | next tab |
| `Ctrl+Shift+Tab`, `Ctrl+PageUp`, `Ctrl+A p` / `←` / `BackTab` | previous tab |
| `Ctrl+A y` / `Y` | answer yes/no to a blocked agent |
| `Ctrl+A d` / `q` | detach (leaves the terminals running in the core) |
| `Shift+Tab` | **forwarded to the pane**: agents like AGY switch their plan mode with it |

Mouse: wheel scrolls, click selects, double click or right click renames, drag
reorders. Hold `Shift` to forward the mouse to a program that reports it.

## Notifications on Windows

Toasts are posted as the app id `hc-tabs`. Register it once per user so Windows
shows the banner and delivers button clicks back to the process:

```powershell
reg add "HKCU\Software\Classes\AppUserModelId\hc-tabs" /v DisplayName /t REG_SZ /d "hc-tabs" /f
```

If the banner does not appear, enable `hc-tabs` under Settings → System →
Notifications.

## Tests

```powershell
cargo test
```

The core-facing parts are pure by design (`restore`, `tabstrip`, `newterm`,
`close`, `notify`): the RPC and the painting stay in `main.rs`.

## License

MIT — see [LICENSE](LICENSE).
