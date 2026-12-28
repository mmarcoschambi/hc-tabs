//! Command line: the flags this client accepts, and the help it prints.
//!
//! Parsing lived inside `main`, 60 lines below the help text it has to agree with.
//! It is a pure function of the arguments now, so every flag can be checked without
//! a core, a terminal or a window.

use std::path::PathBuf;

use crate::new_cmd::{self, NewTab};
use crate::notify::SoundMode;
use crate::render::TabBarPosition;
use crate::space_cmd::{self, Command};

pub const USAGE: &str = "Usage: hc-tabs [--space <name>] [--session <name>] [--socket <path>] [--sidebar] [--notify] [--no-bell] [--bottom] [--restore | --no-restore]
       hc-tabs space rename <from> <to> | hc-tabs space rm <name>
       hc-tabs ls [--space <name>]
       hc-tabs new --name <slug> [--space <name>] [--cwd <dir>]";

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const HELP: &str = "\
Restoring is on by default: the agents a space had before the core restarted are started again.
--no-restore opens the space without starting anything.
Tabs: Ctrl+A n (or c) asks for the name of a tab and opens it in the active tab's
directory, selected. The name takes 1-32 of a-z 0-9 - _ (the core has no rename, so
this is the only moment a tab can get one); Enter on an empty name opens an unnamed
shell, Esc opens nothing, and a name another live terminal holds shows (taken) and
Enter waits. Ctrl+A x closes, Ctrl+A p / Left / Ctrl+Shift+Tab go back,
Right or Ctrl+Tab go forward, and Shift+Tab is left to the program in the pane.
Ctrl+A , (or r) renames, and dragging a tab in the bar reorders it; a label that
repeats another live terminal's name is refused the same way.
Sounds: --notify-sound <system|file.wav> (default system), --no-sound to silence;
the sound plays even when the finished tab is the one in front.
A second window of the same space opens without notifications or sound
(only one client announces; --notify forces it in that window too).
Mouse: the wheel and clicks go to panes that report the mouse; hold Shift to select text instead.
Prompt: Ctrl+A y answers yes to an agent waiting on a dialog, Ctrl+A Y answers no;
both only act while that tab reports blocked.
Tab bar: double click or right click a tab to rename it, drag it to move it.
Spaces: hc-tabs space rename <from> <to> renames a space and hc-tabs space rm <name>
removes it, both without opening a window (the flags before \"space\" still apply).
A rename keeps the id, the folder and the layouts the app gave the space; it is
refused, writing nothing, when the new name is empty, is the one it has, already
belongs to another space, or names a space no terminal carries; the labels are put
back if the name is taken while it runs. space rm waits up to three seconds for the killed tabs, then drops them.
A refusal exits 2 and changes nothing; a bad verb or a silent core exits 1.
List: hc-tabs ls [--space <name>] prints the tabs of one space in strip order, without
opening a window, a line each: the address, the name hc send accepts (- when the tab was
born unnamed) and the program running now, so a herdr.agent label an ended agent left
behind never passes for a live one. Without --space it lists the space of the terminal it
runs in (HC_TERMINAL_ID), and from outside any terminal it lists them all; a space given
before the verb is the same request.
Tabs: hc-tabs new --name <slug> [--space <name>] [--cwd <dir>] creates one without
opening a window, and names it in the core as well as in the strip, so hc send <slug>
reaches it. The name is 1-32 of a-z 0-9 - _ and must not belong to a live terminal:
a refusal exits 2 and creates nothing, and without a name nothing is created at all.
The core has no rename, so a tab renamed later keeps the name it was born with:
hc ls --label herdr.tab=<name> --json still finds it by what the strip shows.";

/// What the flags asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    pub session: Option<String>,
    pub space: Option<String>,
    pub socket: Option<String>,
    pub notify: bool,
    /// `--notify` was passed: it overrides the "another window owns the alerts" rule.
    pub notify_forced: bool,
    pub bell: bool,
    pub sound: SoundMode,
    pub sidebar: bool,
    /// Restoring is the default: the picker and the taskbar shortcut launch this with
    /// nothing but `--space`, and a space that comes back without its agents is what
    /// this app exists to avoid. `--no-restore` opens the space as it is.
    pub restore: bool,
    pub tab_position: TabBarPosition,
    /// A `space rename | rm` or an `ls` asked for instead of a window.
    pub command: Option<Command>,
    /// A `new --name` asked for instead of a window: a tab created with the name
    /// the core keeps and the strip shows. Boxed to keep the parsed flags small.
    pub new_tab: Option<Box<NewTab>>,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            session: None,
            space: None,
            socket: None,
            notify: true,
            notify_forced: false,
            bell: true,
            sound: SoundMode::System,
            sidebar: false,
            restore: true,
            tab_position: TabBarPosition::Top,
            command: None,
            new_tab: None,
        }
    }
}

/// What the arguments mean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Args(Args),
    /// `-h` / `--help`: print [`USAGE`] and [`HELP`] and stop.
    Help,
    /// `--version`: print [`VERSION`] and stop.
    Version,
    /// A flag this client does not know: report it and exit non-zero instead of
    /// starting with half of what the user asked for.
    Invalid(String),
}

pub fn parse<I: IntoIterator<Item = String>>(argv: I) -> Parsed {
    let mut args = Args::default();
    let mut argv = argv.into_iter();

    while let Some(arg) = argv.next() {
        // Everything after `space` belongs to that subcommand, so the flags that came
        // before it (--socket, --session) are the core it talks to.
        if arg == "space" {
            let rest: Vec<String> = argv.collect();
            return match space_cmd::parse(&rest) {
                Ok(command) => Parsed::Args(Args {
                    command: Some(command),
                    ..args
                }),
                Err(message) => Parsed::Invalid(message),
            };
        }

        // Same for `new`: the rest of the line belongs to the tab, and the flags
        // before it still choose the core it is created in.
        if arg == "new" {
            let rest: Vec<String> = argv.collect();
            return match new_cmd::parse(&rest) {
                Ok(mut new_tab) => {
                    // A space named before the verb is the space the tab belongs
                    // to: `hc-tabs --space demo new ...` is how a launcher asks.
                    if new_tab.space.is_none() {
                        new_tab.space = args.space.clone();
                    }
                    Parsed::Args(Args {
                        new_tab: Some(Box::new(new_tab)),
                        ..args
                    })
                }
                Err(message) => Parsed::Invalid(message),
            };
        }

        // `ls` lists one space and leaves without a window. A space named before
        // the verb is the one it lists, so a launcher can ask for its own, and
        // without either the core answers with the space this process runs in.
        if arg == "ls" {
            let rest: Vec<String> = argv.collect();
            return match space_cmd::parse_list(&rest) {
                Ok(space) => Parsed::Args(Args {
                    command: Some(Command::List {
                        space: space.or_else(|| args.space.clone()),
                    }),
                    ..args
                }),
                Err(message) => Parsed::Invalid(message),
            };
        }

        match arg.as_str() {
            "--session" => {
                let value = argv.next();
                // A session names a space too: a client started against another core
                // shows that core's space, not this one's.
                if args.space.is_none() {
                    args.space = value.clone();
                }
                args.session = value;
            }
            "--space" => args.space = argv.next(),
            "--socket" => args.socket = argv.next(),
            "--notify" => {
                args.notify = true;
                args.notify_forced = true;
            }
            "--no-notify" => args.notify = false,
            "--no-bell" => args.bell = false,
            "--no-sound" => args.sound = SoundMode::Off,
            "--notify-sound" => {
                let value = argv.next().unwrap_or_default();
                args.sound = if value.eq_ignore_ascii_case("off") {
                    SoundMode::Off
                } else if value.eq_ignore_ascii_case("system") || value.is_empty() {
                    SoundMode::System
                } else {
                    SoundMode::File(PathBuf::from(value))
                };
            }
            "--sidebar" => args.sidebar = true,
            "--restore" => args.restore = true,
            "--no-restore" => args.restore = false,
            "--bottom" => args.tab_position = TabBarPosition::Bottom,
            "-h" | "--help" => return Parsed::Help,
            "-V" | "--version" => return Parsed::Version,
            other => return Parsed::Invalid(format!("unknown argument: {other}")),
        }
    }

    Parsed::Args(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(argv: &[&str]) -> Args {
        match parse(argv.iter().map(|arg| arg.to_string())) {
            Parsed::Args(args) => args,
            other => panic!("expected flags, got {other:?}"),
        }
    }

    #[test]
    fn the_defaults_are_the_ones_this_app_needs() {
        let args = parsed(&[]);
        assert!(args.restore, "restoring is on by default");
        assert!(args.notify);
        assert!(!args.notify_forced);
        assert!(args.bell);
        assert_eq!(args.sound, SoundMode::System);
        assert!(!args.sidebar);
        assert_eq!(args.tab_position, TabBarPosition::Top);
    }

    #[test]
    fn a_session_names_the_space_it_belongs_to() {
        let args = parsed(&["--session", "other"]);
        assert_eq!(args.session.as_deref(), Some("other"));
        assert_eq!(args.space.as_deref(), Some("other"));

        // An explicit --space wins, whichever way round the flags come.
        let args = parsed(&["--space", "work", "--session", "other"]);
        assert_eq!(args.space.as_deref(), Some("work"));
        assert_eq!(args.session.as_deref(), Some("other"));
    }

    #[test]
    fn every_flag_lands_where_it_should() {
        let args = parsed(&[
            "--space", "work", "--socket", r"\\.\pipe\x", "--sidebar", "--bottom", "--no-restore",
            "--no-bell", "--notify",
        ]);
        assert_eq!(args.space.as_deref(), Some("work"));
        assert_eq!(args.socket.as_deref(), Some(r"\\.\pipe\x"));
        assert!(args.sidebar);
        assert_eq!(args.tab_position, TabBarPosition::Bottom);
        assert!(!args.restore);
        assert!(!args.bell);
        assert!(args.notify && args.notify_forced);
    }

    #[test]
    fn the_sound_flag_takes_a_mode_or_a_file() {
        assert_eq!(parsed(&["--no-sound"]).sound, SoundMode::Off);
        assert_eq!(
            parsed(&["--notify-sound", "off"]).sound,
            SoundMode::Off
        );
        assert_eq!(
            parsed(&["--notify-sound", "system"]).sound,
            SoundMode::System
        );
        assert_eq!(
            parsed(&["--notify-sound", "bells.wav"]).sound,
            SoundMode::File(PathBuf::from("bells.wav"))
        );
    }

    /// `space` is a subcommand, not a flag: the rest of the line is its own, and the
    /// flags before it still choose the core it talks to.
    #[test]
    fn a_space_command_is_parsed_instead_of_a_window() {
        let args = parsed(&["space", "rename", "demo-bloqueo", "demo"]);
        assert_eq!(
            args.command,
            Some(Command::Rename {
                from: "demo-bloqueo".to_string(),
                to: "demo".to_string()
            })
        );

        let args = parsed(&["--socket", r"\\.\pipe\x", "space", "rm", "demo"]);
        assert_eq!(args.socket.as_deref(), Some(r"\\.\pipe\x"));
        assert_eq!(
            args.command,
            Some(Command::Remove {
                name: "demo".to_string()
            })
        );

        // A window is still what happens without one.
        assert_eq!(parsed(&[]).command, None);
        assert_eq!(parsed(&["--space", "work"]).command, None);
    }

    /// `new` is a subcommand too: the flags before it still choose the core it
    /// creates the tab in, and the rest of the line belongs to the tab.
    #[test]
    fn a_new_command_is_parsed_instead_of_a_window() {
        let args = parsed(&[
            "--space",
            "demo",
            "new",
            "--name",
            "demo-w",
            "--cwd",
            r"C:\dev\demo",
        ]);

        assert_eq!(args.space.as_deref(), Some("demo"));
        assert_eq!(
            args.new_tab,
            Some(Box::new(NewTab {
                name: "demo-w".to_string(),
                space: Some("demo".to_string()),
                cwd: Some(r"C:\dev\demo".to_string()),
            })),
            "the space named before the verb is the space the tab joins"
        );
        assert_eq!(parsed(&[]).new_tab, None);

        // An explicit `--space` after the verb is the one that counts.
        let args = parsed(&["--space", "work", "new", "--name", "demo-w", "--space", "demo"]);
        assert_eq!(
            args.new_tab.and_then(|tab| tab.space),
            Some("demo".to_string())
        );
    }

    #[test]
    fn a_new_command_without_a_name_is_an_invalid_argument() {
        assert!(matches!(
            parse(["new".to_string(), "--cwd".to_string(), r"C:\dev".to_string()]),
            Parsed::Invalid(message) if message.contains("new needs a name")
        ));
    }

    #[test]
    fn a_space_command_that_makes_no_sense_is_an_invalid_argument() {
        // A `--socket` value that looks like the verb is still a value, not one.
        let socket = r"\\.\pipe\x".to_string();
        assert!(matches!(
            parse(["--socket".to_string(), socket, "space".to_string(), "borrar".to_string()]),
            Parsed::Invalid(message) if message.contains("unknown space command")
        ));
        assert!(matches!(
            parse(["space".to_string()]),
            Parsed::Invalid(message) if message.contains("rename <from> <to>")
        ));
    }

    #[test]
    fn help_version_and_typos_are_reported_as_such() {        assert_eq!(parse(["-h".to_string()]), Parsed::Help);
        assert_eq!(parse(["--help".to_string()]), Parsed::Help);
        assert_eq!(parse(["--version".to_string()]), Parsed::Version);
        assert!(matches!(
            parse(["--nope".to_string()]),
            Parsed::Invalid(message) if message.contains("--nope")
        ));
    }

    #[test]
    fn ls_lists_a_space_without_opening_a_window() {
        assert_eq!(parsed(&["ls"]).command, Some(Command::List { space: None }));
        assert_eq!(
            parsed(&["--space", "demo", "ls"]).command,
            Some(Command::List {
                space: Some("demo".to_string())
            }),
            "a space named before the verb is the one it lists"
        );
        assert_eq!(
            parsed(&["ls", "--space", "demo"]).command,
            Some(Command::List {
                space: Some("demo".to_string())
            })
        );
        assert!(
            matches!(
                parse(["ls", "demo"].map(str::to_string)),
                Parsed::Invalid(message) if message.contains("--space")
            ),
            "a bare name is refused instead of being read as a space"
        );
    }
}
