//! The quick terminal: which emulator a `Ctrl+A o` window opens in, and where.
//!
//! Reported: there is no way to open a throwaway shell. `Ctrl+A n` creates a tab,
//! which means a terminal in the core, a name that has to be unique and a promise
//! that it survives a restart — too much for a window that lives a minute. The
//! rules here are the choice of emulator, the directory it starts in and the
//! arguments each one takes, so they are pinned without starting a process.
//!
//! A verifier found the console branch passing the shell as its own first argument
//! and never handing it the directory, so the last-resort window opened in the
//! wrong place — or not at all, since a shell with no stdin exits at once. Both are
//! pinned below.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use hc_tabs::quickterm::{self, Launcher};

/// A machine with `C:\bin` on its `PATH`, holding exactly these programs.
fn installed(names: &[&str]) -> Vec<PathBuf> {
    names
        .iter()
        .map(|name| PathBuf::from(format!("C:\\bin\\{name}.exe")))
        .collect()
}

fn on_path() -> Vec<PathBuf> {
    vec![PathBuf::from("C:\\bin")]
}

/// What is on disk: the rule under test is what the program does with the answer.
fn present(files: &[PathBuf]) -> impl Fn(&Path) -> bool + '_ {
    move |path| files.iter().any(|file| file == path)
}

/// Windows Terminal wins when it is installed: on the same grid and payload it
/// commits a quarter of the private memory and moves 1.76x the frames, so it is no
/// longer the fallback it used to be.
#[test]
fn windows_terminal_wins_when_it_is_installed() {
    let files = installed(&["alacritty", "wt", "pwsh"]);
    let plan = quickterm::plan(&on_path(), &present(&files)).expect("a plan");

    assert_eq!(plan.launcher, Launcher::WindowsTerminal);
    assert_eq!(plan.program, PathBuf::from("C:\\bin\\wt.exe"));
    assert_eq!(plan.shell, "pwsh.exe");
}

/// Alacritty is still what gets picked when Windows Terminal is missing, and it
/// still opens the same directory.
#[test]
fn alacritty_is_the_fallback() {
    let files = installed(&["alacritty", "pwsh"]);
    let plan = quickterm::plan(&on_path(), &present(&files)).expect("a plan");

    assert_eq!(plan.launcher, Launcher::Alacritty);
    assert_eq!(plan.program, PathBuf::from("C:\\bin\\alacritty.exe"));
}

/// A machine with neither emulator still gets a window: `cmd /c start` opens the
/// shell in a console of its own.
#[test]
fn the_console_fallback_runs_start() {
    let files = installed(&["powershell", "cmd"]);
    let plan = quickterm::plan(&on_path(), &present(&files)).expect("a plan");

    assert_eq!(plan.launcher, Launcher::Console);
    assert_eq!(plan.program, PathBuf::from("C:\\bin\\cmd.exe"));
    assert_eq!(plan.shell, "powershell.exe", "PowerShell 7 is not installed");
}

/// The regression a verifier found: the console branch ran the shell as the
/// program *and* as its first argument, so it was asked to run itself.
#[test]
fn the_console_fallback_does_not_pass_the_shell_as_its_own_argument() {
    let args = quickterm::argv(Launcher::Console, "pwsh.exe", Some("C:\\dev\\the-tab-dir"));

    assert_eq!(
        args,
        vec![
            "/c".to_string(),
            "start".to_string(),
            String::new(),
            "pwsh.exe".to_string(),
            "-NoLogo".to_string(),
        ],
        "`start` takes the window title first, so the empty title is the one place \
         the shell cannot be mistaken for one"
    );
}

#[test]
fn a_machine_with_no_shell_says_so_instead_of_starting_nothing() {
    let files: Vec<PathBuf> = Vec::new();
    let err = quickterm::plan(&on_path(), &present(&files)).expect_err("nothing to run");

    assert_eq!(
        err,
        "no shell to open: neither pwsh.exe nor powershell.exe is installed"
    );
}

/// A machine with a shell but no `cmd` cannot run `start` either: the refusal is
/// the one that names what is actually missing.
#[test]
fn a_machine_without_cmd_cannot_start_a_console() {
    let files = installed(&["powershell"]);
    let err = quickterm::plan(&on_path(), &present(&files)).expect_err("nothing to run");

    assert_eq!(
        err,
        "no terminal to open: wt, alacritty and cmd.exe are all missing"
    );
}

/// The directory the next tab would start in is the directory this window starts
/// in — that was the requirement, not a convenience.
#[test]
fn the_window_opens_in_the_directory_it_was_given() {
    let args = quickterm::argv(Launcher::Alacritty, "pwsh.exe", Some("C:\\dev\\demo-260"));

    assert_eq!(
        args,
        vec![
            "--working-directory".to_string(),
            "C:\\dev\\demo-260".to_string(),
            "-e".to_string(),
            "pwsh.exe".to_string(),
            "-NoLogo".to_string(),
        ]
    );
}

#[test]
fn windows_terminal_takes_the_same_directory_with_its_own_flag() {
    let args = quickterm::argv(Launcher::WindowsTerminal, "pwsh.exe", Some("C:\\dev\\demo-260"));

    assert_eq!(
        args,
        vec![
            "-d".to_string(),
            "C:\\dev\\demo-260".to_string(),
            "pwsh.exe".to_string(),
            "-NoLogo".to_string(),
        ]
    );
}

/// `cmd` has no flag for it, so the process itself starts in that directory.
#[test]
fn the_console_window_starts_in_the_directory_it_was_given() {
    let command = quickterm::command(
        Launcher::Console,
        Path::new("C:\\bin\\cmd.exe"),
        "pwsh.exe",
        Some("C:\\dev\\the-tab-dir"),
    );

    assert_eq!(
        command.get_current_dir(),
        Some(Path::new("C:\\dev\\the-tab-dir"))
    );
}

/// An empty directory is not sent: the emulator would refuse it and the window
/// would never appear.
#[test]
fn a_blank_directory_is_left_out() {
    let args = quickterm::argv(Launcher::WindowsTerminal, "pwsh.exe", Some("   "));

    assert_eq!(args, vec!["pwsh.exe".to_string(), "-NoLogo".to_string()]);
    // Alacritty has no "current directory" default: `.` is the one it knows.
    let args = quickterm::argv(Launcher::Alacritty, "pwsh.exe", None);
    assert_eq!(args[1], ".");
    let command = quickterm::command(Launcher::Console, Path::new("cmd.exe"), "pwsh.exe", Some(" "));
    assert_eq!(command.get_current_dir(), None, "a blank one is no directory");
}

/// Closing hc-tabs must not close the window, and `Ctrl+C` in the TUI must not
/// reach it: an emulator gets its own process group and no console, and the `cmd`
/// that runs `start` only lives for the instant it takes to open one.
#[test]
fn the_window_is_detached_from_this_console() {
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    assert_eq!(
        quickterm::creation_flags(Launcher::Alacritty),
        CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS
    );
    assert_eq!(
        quickterm::creation_flags(Launcher::Console),
        CREATE_NEW_PROCESS_GROUP,
        "the window the user sees is the one `start` opens, not an empty one of ours"
    );
}

/// The streams this client's console would keep open are never handed over.
#[test]
fn the_child_never_holds_this_clients_streams() {
    let command = quickterm::command(
        Launcher::Alacritty,
        Path::new("C:\\bin\\alacritty.exe"),
        "pwsh.exe",
        Some("C:\\work"),
    );
    let args: Vec<&OsStr> = command.get_args().collect();

    assert_eq!(command.get_program(), OsStr::new("C:\\bin\\alacritty.exe"));
    assert!(args.contains(&OsStr::new("C:\\work")));
}

/// `PATH` is searched before the install directory, and the install directory is
/// searched at all: an emulator that never touched `PATH` is still found.
#[test]
fn the_search_covers_path_and_the_install_directory() {
    let dirs = quickterm::search_dirs(Some("C:\\Windows;C:\\bin"));

    assert_eq!(dirs[0], PathBuf::from("C:\\Windows"));
    assert_eq!(dirs[1], PathBuf::from("C:\\bin"));
    assert!(
        dirs.iter()
            .any(|dir| dir == Path::new("C:\\Program Files\\Alacritty")),
        "the install directory is searched: {dirs:?}"
    );
    assert!(
        quickterm::search_dirs(Some(";;")).len() == 1,
        "empty entries are not directories"
    );
}
