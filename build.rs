//! Compile `assets/hc-tabs.rc` so the executable carries its icon and its version.
//!
//! The icon the console window wears at run time lives in `src/icon.rs`; this is the
//! other half — what Explorer, the Start menu and the properties panel read from
//! `hc-tabs.exe` without running it. Without it, every one of those places drew the
//! generic console icon.
//!
//! `rc.exe` is the one tool that can turn a `.rc` into a resource `.res`, and it
//! ships with the Windows SDK rather than with a crate. Rather than pull a
//! dependency tree for one icon, this script finds it and hands the `.res` straight
//! to the linker, which accepts it as an input. A machine without the SDK still
//! builds: the script says so once and the executable simply has no icon resource.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/hc-tabs.rc");
    println!("cargo:rerun-if-changed=assets/hc-tabs.ico");
    println!("cargo:rerun-if-changed=build.rs");

    // Resources are a Windows idea; a cross-check on another host is not a reason to
    // fail the build.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let Some(rc) = find_rc() else {
        println!(
            "cargo:warning=rc.exe was not found (set RC to its path): the executable will carry \
             no icon or version resource"
        );
        return;
    };

    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let res = out.join("hc-tabs.res");
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let status = Command::new(&rc)
        .current_dir(&assets)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg("hc-tabs.rc")
        .status();
    match status {
        Ok(status) if status.success() && res.exists() => {
            // Bins only: embedding it in the 40 test executables would cost a megabyte
            // of target directory for a resource no test reads.
            println!("cargo:rustc-link-arg-bins={}", res.display());
        }
        Ok(status) => panic!("rc.exe failed with {status}"),
        Err(error) => panic!("rc.exe could not run: {error}"),
    }
}

/// The resource compiler, looked for where the SDK and the MSVC tools put it.
///
/// `RC` wins so a machine with an unusual layout can point at it, and the SDK search
/// takes the highest version it finds: the kits install side by side and only the
/// newest one has the headers the current toolchain expects.
fn find_rc() -> Option<PathBuf> {
    if let Some(explicit) = env::var_os("RC") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }

    if let Some(bin) = env::var_os("ProgramFiles(x86)") {
        let kits = PathBuf::from(bin).join("Windows Kits").join("10").join("bin");
        if let Some(found) = newest(&kits, Path::new("x64").join("rc.exe")) {
            return Some(found);
        }
    }

    // Older layouts keep rc.exe beside the compiler instead of in the SDK.
    if let Some(tools) = msvc_tools() {
        if let Some(found) = newest(&tools, Path::new("bin").join("Hostx64").join("x64").join("rc.exe")) {
            return Some(found);
        }
    }
    None
}

/// The highest-numbered subdirectory of `root` that contains `leaf`.
fn newest(root: &Path, leaf: PathBuf) -> Option<PathBuf> {
    let mut versions: Vec<PathBuf> = std::fs::read_dir(root)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    versions.sort();
    versions
        .into_iter()
        .rev()
        .map(|version| version.join(&leaf))
        .find(|candidate| candidate.is_file())
}

/// `VC\Tools\MSVC\<version>` under the Visual Studio that `vswhere` reports.
fn msvc_tools() -> Option<PathBuf> {
    let vswhere = PathBuf::from(env::var_os("ProgramFiles(x86)")?)
        .join("Microsoft Visual Studio")
        .join("Installer")
        .join("vswhere.exe");
    if !vswhere.is_file() {
        return None;
    }
    let output = Command::new(vswhere)
        .args(["-latest", "-products", "*", "-property", "installationPath"])
        .output()
        .ok()?;
    let install = String::from_utf8(output.stdout).ok()?;
    let install = install.trim();
    if install.is_empty() {
        return None;
    }
    let tools = PathBuf::from(install)
        .join("VC")
        .join("Tools")
        .join("MSVC");
    newest(&tools, PathBuf::new())
}
