//! One rule for reading a program name.
//!
//! The same program arrives spelled many ways: `pi`, `pi.exe`, `C:\tools\Pi.EXE`.
//! Every comparison in this crate — is this tab running an agent, which launcher
//! resumes it, what does `space ls` print — has to see the same key, or one spelling
//! makes a feature that works for the others quietly miss.
//!
//! Nothing else in the crate takes a path apart for this: two spellings of the rule
//! were how `agy.EXE` stayed unrecognised while `agy.exe` resumed.

/// The file name of a program, lowercased: `C:\tools\Pi.EXE` -> `pi.exe`.
///
/// A path arrives with either separator, and a bare name arrives with neither.
pub fn file_name(name: &str) -> String {
    name.rsplit(['\\', '/'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase()
}

/// The same, without a Windows `.exe`: the key a program is compared by.
///
/// The lowercasing comes first and the suffix second, and the order is the whole
/// rule: `trim_end_matches(".exe")` is case-sensitive, so taking the suffix off
/// before lowercasing left it on `agy.EXE`, and that tab was not recognised as an
/// agent while `agy.exe` was. Lowercasing first makes every spelling one key.
pub fn key(name: &str) -> String {
    let lower = file_name(name);
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_key_is_the_file_name_lowercased_without_its_exe() {
        for name in [
            "agy.exe",
            "AGY.EXE",
            "AgY.Exe",
            r"C:\tools\agy.EXE",
            "C:/tools/AGY.exe",
        ] {
            assert_eq!(key(name), "agy", "{name}");
        }
        assert_eq!(key(r"C:\Program Files\PowerShell\7\pwsh.EXE"), "pwsh");
        assert_eq!(key("node"), "node", "a name without a suffix is its own key");
        assert_eq!(
            key("node.cmd"),
            "node.cmd",
            "`.exe` is the only suffix this rule takes off"
        );
    }

    #[test]
    fn a_file_name_keeps_the_suffix_it_was_given() {
        assert_eq!(file_name(r"C:\tools\Pi.EXE"), "pi.exe");
        assert_eq!(
            file_name("gentle-shell.mjs"),
            "gentle-shell.mjs",
            "a launcher script is compared with its suffix"
        );
        assert_eq!(file_name(""), "");
    }
}
