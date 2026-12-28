//! `Ctrl+A o`: a terminal window that belongs to the desktop, not to a tab.
//!
//! Not every shell is worth a tab. A quick `git status`, a one-off command, a
//! directory listing: keeping it means a terminal in the core, a name that has to
//! be unique across every space, a label on the strip and a `keep` promise that
//! survives a core restart. None of that is wanted for a window that will be closed
//! in a minute, and `Ctrl+A n` asks for all of it.
//!
//! This opens an ordinary terminal emulator on the same directory the next tab
//! would start in, and forgets about it: the core never hears of it, nothing is
//! persisted, and closing hc-tabs does not close it.
//!
//! Windows Terminal comes first because it measured lighter and faster on the same
//! grid and the same payload: 29.9 MB of private memory against Alacritty's 116.8 MB,
//! and 1.76x the throughput on an alt-screen TUI workload (2,197 ms against 3,879 ms
//! for 2,000 frames). It is also the only one of the two that answers `CSI ? 2026 $ p`
//! with `2026;2`, and synchronized output is what hc-tabs already asks its host for.
//! What Alacritty still wins is cold start, 264 ms against 346 ms. It stays as the
//! fallback and a plain console is the last resort, so the keystroke produces a
//! window on a machine that has neither. The choice is a function of "which programs
//! exist", which is why it can be tested without starting one.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The emulator a quick window opens in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launcher {
    /// The fallback: it only wins cold start, and it ignores synchronized output.
    Alacritty,
    /// Measured lighter and faster than Alacritty, and already installed on Windows 11.
    WindowsTerminal,
    /// Nothing installed: the shell gets whatever console Windows makes for it.
    Console,
}

/// Directory to look in besides `PATH`: an install that never touched it still
/// hosts the program.
const INSTALL_DIRS: [&str; 1] = [r"C:\Program Files\Alacritty"];

/// The first program of `candidates` that exists, searched in `dirs`.
///
/// `exists` is injected so the rule can be pinned without a filesystem: a test
/// decides what is installed, and the same code decides what to run.
pub fn find(candidates: &[&str], dirs: &[PathBuf], exists: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    for candidate in candidates {
        for dir in dirs {
            let bare = dir.join(candidate);
            if exists(&bare) {
                return Some(bare);
            }
            let exe = dir.join(format!("{candidate}.exe"));
            if exists(&exe) {
                return Some(exe);
            }
        }
    }
    None
}

/// Directories to search: `PATH` first, then the install locations.
pub fn search_dirs(path: Option<&str>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = path
        .unwrap_or_default()
        .split(';')
        .filter(|dir| !dir.trim().is_empty())
        .map(PathBuf::from)
        .collect();
    dirs.extend(INSTALL_DIRS.iter().map(PathBuf::from));
    dirs
}

/// Which emulator `found` says is installed.
///
/// Windows Terminal first on measured numbers, not on taste: 29.9 MB of private
/// memory against Alacritty's 116.8 MB (3.9x), 1.76x the frame throughput with half
/// the p99, and it is the only one of the two that reports `2026` as supported. The
/// exception is cold start, where Alacritty is 82 ms quicker; that is the one case
/// this order does not optimize for.
pub fn choose(found: &dyn Fn(&str) -> bool) -> Launcher {
    if found("wt") {
        Launcher::WindowsTerminal
    } else if found("alacritty") {
        Launcher::Alacritty
    } else {
        Launcher::Console
    }
}

/// The arguments that open `cwd` in a new window, running `shell`.
///
/// A blank directory is left out instead of being sent empty: `--working-directory ""`
/// is an error, not "the default".
///
/// The console case is the exception: it runs `cmd /c start`, because a shell
/// started here with `CREATE_NEW_CONSOLE` would get this client's redirected
/// handles, read end-of-file on stdin and exit at once. `start` is what gives it a
/// console of its own, which is the whole reason this branch exists.
pub fn argv(launcher: Launcher, shell: &str, cwd: Option<&str>) -> Vec<String> {
    let dir = cwd.filter(|dir| !dir.trim().is_empty());
    if launcher == Launcher::Console {
        // `start` takes the window title first; the empty one is what stops it from
        // treating the shell's own name as the title.
        return vec![
            "/c".to_string(),
            "start".to_string(),
            String::new(),
            shell.to_string(),
            "-NoLogo".to_string(),
        ];
    }
    let mut args: Vec<String> = Vec::new();
    match launcher {
        Launcher::Alacritty => {
            args.push("--working-directory".to_string());
            args.push(dir.unwrap_or(".").to_string());
            args.push("-e".to_string());
        }
        Launcher::WindowsTerminal => {
            if let Some(dir) = dir {
                args.push("-d".to_string());
                args.push(dir.to_string());
            }
        }
        Launcher::Console => unreachable!("handled above"),
    }
    args.push(shell.to_string());
    // No banner: this window is for a command, not for a greeting.
    args.push("-NoLogo".to_string());
    args
}

/// The creation flags the window is started with.
///
/// A GUI emulator is detached, so the shell it opens never inherits this client's
/// console. The console case is `cmd /c start`, which inherits for the instant it
/// runs and hands the shell a console of its own; it takes no `CREATE_NEW_CONSOLE`
/// of its own, or the window the user sees would be the empty one `cmd` leaves
/// behind. Every launcher also gets a new process group, so `Ctrl+C` in this client
/// is not delivered to a window the user is still using.
pub fn creation_flags(launcher: Launcher) -> u32 {
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    match launcher {
        Launcher::Console => CREATE_NEW_PROCESS_GROUP,
        _ => CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS,
    }
}

/// The command that opens the window, ready to be started.
pub fn command(launcher: Launcher, program: &Path, shell: &str, cwd: Option<&str>) -> Command {
    let mut command = Command::new(program);
    // The emulators take the directory as a flag; `cmd` in the console branch has
    // no such flag, so its own working directory is the only way to pass it on to
    // the shell `start` launches.
    if let Some(dir) = cwd.filter(|dir| !dir.trim().is_empty()) {
        command.current_dir(dir);
    }
    command
        .args(argv(launcher, shell, cwd))
        // The window owns its own streams: a child holding this client's console
        // would keep it open after the TUI is gone.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(creation_flags(launcher));
    }
    command
}

/// Where the window opens, and with which emulator.
///
/// Split from [`spawn`] so the decision can be checked without starting a process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub launcher: Launcher,
    pub program: PathBuf,
    pub shell: &'static str,
}

/// Decide what to run, or say why nothing can be.
pub fn plan(dirs: &[PathBuf], exists: &dyn Fn(&Path) -> bool) -> Result<Plan, String> {
    let found = |name: &str| find(&[name], dirs, exists).is_some();
    let shell = match found("pwsh") {
        true => "pwsh.exe",
        false => "powershell.exe",
    };
    let launcher = choose(&found);
    let program = match launcher {
        Launcher::Alacritty => find(&["alacritty"], dirs, exists),
        Launcher::WindowsTerminal => find(&["wt"], dirs, exists),
        // `start` is a `cmd` builtin, so the last resort runs `cmd` and hands it the
        // shell. Running the shell here directly would give it this client's
        // redirected handles and a window that closes before it can be typed into.
        Launcher::Console => {
            if !found(shell.trim_end_matches(".exe")) {
                return Err(
                    "no shell to open: neither pwsh.exe nor powershell.exe is installed"
                        .to_string(),
                );
            }
            find(&["cmd"], dirs, exists)
        }
    }
    .ok_or_else(|| "no terminal to open: wt, alacritty and cmd.exe are all missing".to_string())?;
    Ok(Plan {
        launcher,
        program,
        shell,
    })
}

/// Open a window on `cwd`, or say why nothing opened.
///
/// The answer names the emulator and the directory, so a window that appears
/// somewhere unexpected can be traced back to the choice that was made.
pub fn spawn(cwd: Option<&str>) -> Result<String, String> {
    let dirs = search_dirs(std::env::var("PATH").ok().as_deref());
    let plan = plan(&dirs, &|path| path.is_file())?;
    command(plan.launcher, &plan.program, plan.shell, cwd)
        .spawn()
        .map_err(|err| format!("could not open a terminal: {err}"))?;
    let where_ = cwd.unwrap_or("the default directory");
    Ok(format!(
        "opened {} in {where_}",
        plan.program.file_name().unwrap_or_default().to_string_lossy()
    ))
}
