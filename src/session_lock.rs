//! One notifier per space.
//!
//! Every hc-tabs process is an independent client: two windows of the same space
//! both receive every `status` event, so a single "agent is blocked" arrives as
//! two toasts and two sounds. The windows are legitimate (one per monitor, for
//! example), so the second one is not refused: it just does not notify.
//!
//! A small file per space records the owning PID. A PID that no longer runs —
//! the process was killed, or the machine lost it — never blocks the next
//! client, so a stale lock cannot mute a real session.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Windows refuses a conflicting exclusive open with ERROR_SHARING_VIOLATION.
const ERROR_SHARING_VIOLATION: i32 = 32;
/// The owner lets others *read* the label; it lets nobody else write it.
const FILE_SHARE_READ: u32 = 0x0000_0001;

/// Who owns the notifications for this space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    /// This process is the one that announces things.
    Acquired,
    /// Another live process already owns them.
    HeldBy(u32),
}

/// Where the lock files live. Kept next to the log, which is already per user.
pub fn lock_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .or_else(|_| std::env::var("TEMP"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base).join("hc-tabs")
}

/// Lock file for one space. `None` (no `--space`) gets its own name, so a client
/// that lists every terminal does not mute the one showing a single space.
pub fn lock_path(dir: &Path, space: Option<&str>) -> PathBuf {
    let raw = space.unwrap_or("all-spaces");
    let slug: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    dir.join(format!("notifier-{slug}.lock"))
}

/// The notifier handles this process owns, keyed by lock path.
///
/// The open handle *is* the lock. The kernel refuses a second writer while this one
/// is open, and it closes every handle a process holds when that process dies: that
/// is ownership and staleness in one primitive. A named Win32 mutex looked like the
/// same thing but is owned by the *thread*, so a thread that exited handed the next
/// one `WAIT_ABANDONED` and two windows both believed they had won.
fn owned() -> &'static Mutex<HashMap<String, File>> {
    static OWNED: OnceLock<Mutex<HashMap<String, File>>> = OnceLock::new();
    OWNED.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Try to become the notifier for `space`.
///
/// The authority is an exclusive write handle on the lock file, held for the life of
/// the process. Opening it without `FILE_SHARE_WRITE` fails for everybody else while
/// we hold it, and a process that dies drops the handle with everything else, so a
/// stale lock cannot outlive its owner. The file also carries the owner's pid, which
/// is only a label for the message: reads are shared, so anyone can say who it is.
pub fn claim(dir: &Path, space: Option<&str>) -> Claim {
    let path = lock_path(dir, space);
    let key = path.to_string_lossy().to_string();

    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    // The registry guard is held for the whole claim: the check, the open and the
    // insert are one step, so two threads cannot both see "not ours" and both win.
    let mut guard = owned().lock().expect("notifier registry");
    if guard.contains_key(&key) {
        return Claim::HeldBy(std::process::id());
    }

    match OpenOptions::new()
        .write(true)
        .create(true)
        .share_mode(FILE_SHARE_READ)
        .open(&path)
    {
        Ok(mut file) => {
            let _ = file.set_len(0);
            let _ = write!(file, "{}", std::process::id());
            let _ = file.flush();
            guard.insert(key, file);
            Claim::Acquired
        }
        Err(err) if err.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => {
            // Someone is notifying for this space. The label is readable because the
            // owner opened the file with shared reads.
            let pid = fs::read_to_string(&path)
                .ok()
                .and_then(|text| text.trim().parse::<u32>().ok())
                .unwrap_or(0);
            Claim::HeldBy(pid)
        }
        // Cannot even create the file (permissions, a read-only profile): notify
        // rather than go silent, as before.
        Err(_) => Claim::Acquired,
    }
}

/// Give the notifications back, but only if this process still holds the handle.
pub fn release(dir: &Path, space: Option<&str>) {
    let path = lock_path(dir, space);
    let key = path.to_string_lossy().to_string();
    let file = owned().lock().expect("notifier registry").remove(&key);
    if let Some(file) = file {
        // Drop the handle before touching the file: a new owner opens without
        // `FILE_SHARE_DELETE`, so a late removal cannot delete a live lock of its.
        drop(file);
        let _ = fs::remove_file(&path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hc-lock-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn windows_starting_at_the_same_moment_do_not_all_take_the_notifications() {
        use std::sync::{Arc, Barrier};
        use std::thread;

        // The old read-then-write claim let every racer see "no owner" and win. One
        // barrier round is usually enough, but the window is a race, so repeat it.
        for round in 0..20 {
            let dir = temp_dir(&format!("race{round}"));
            let barrier = Arc::new(Barrier::new(8));
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    let dir = dir.clone();
                    let barrier = Arc::clone(&barrier);
                    thread::spawn(move || {
                        barrier.wait();
                        claim(&dir, Some("work")) == Claim::Acquired
                    })
                })
                .collect();

            let acquired = handles
                .into_iter()
                .map(|handle| handle.join().expect("thread"))
                .filter(|acquired| *acquired)
                .count();
            assert_eq!(acquired, 1, "exactly one window owns the notifier");
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn the_open_handle_is_the_lock() {
        let dir = temp_dir("exclusive");
        assert_eq!(claim(&dir, Some("work")), Claim::Acquired);
        let path = lock_path(&dir, Some("work"));

        // Ask the kernel directly, the way another process would, without going
        // through the registry this test's own process keeps.
        let denied = OpenOptions::new()
            .write(true)
            .create(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .expect_err("a second writer must be refused while the first holds it");
        assert_eq!(denied.raw_os_error(), Some(ERROR_SHARING_VIOLATION));

        // The label is readable because the owner shared reads.
        assert_eq!(
            fs::read_to_string(&path).ok().map(|text| text.trim().to_string()),
            Some(std::process::id().to_string()),
            "the file says who to show in the message"
        );

        release(&dir, Some("work"));
        assert!(
            OpenOptions::new()
                .write(true)
                .create(true)
                .share_mode(FILE_SHARE_READ)
                .open(&path)
                .is_ok(),
            "after the release the lock is free"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_first_client_takes_the_notifications() {
        let dir = temp_dir("first");
        assert_eq!(claim(&dir, Some("work")), Claim::Acquired);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_client_of_the_same_space_sees_the_first() {
        let dir = temp_dir("second");
        assert_eq!(claim(&dir, Some("work")), Claim::Acquired);

        // The file now holds this live process: another client must not claim it.
        assert_eq!(
            claim(&dir, Some("work")),
            Claim::HeldBy(std::process::id())
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lock_file_left_behind_does_not_mute_the_next_client() {
        let dir = temp_dir("stale");
        fs::create_dir_all(&dir).expect("dir");
        // A process that was killed left its label behind. No kernel object is held,
        // so the label has no say: it is not authority any more.
        fs::write(lock_path(&dir, Some("work")), "999999").expect("stale label");
        assert_eq!(claim(&dir, Some("work")), Claim::Acquired);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_lock_file_is_not_a_permanent_lockout() {
        let dir = temp_dir("empty");
        fs::create_dir_all(&dir).expect("dir");
        // A process that died between creating the file and writing its pid left this.
        // The old claim treated it as held forever: three retries, then `HeldBy(0)`
        // until somebody deleted the file by hand.
        fs::write(lock_path(&dir, Some("work")), "").expect("empty label");
        assert_eq!(claim(&dir, Some("work")), Claim::Acquired);
        assert_eq!(claim(&dir, Some("work")), Claim::HeldBy(std::process::id()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn different_spaces_do_not_mute_each_other() {
        let dir = temp_dir("spaces");
        assert_eq!(claim(&dir, Some("work")), Claim::Acquired);
        assert_eq!(claim(&dir, Some("WORK-CLUSTER")), Claim::Acquired);
        assert_eq!(claim(&dir, None), Claim::Acquired);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn releasing_hands_the_notifications_to_the_next_client() {
        let dir = temp_dir("release");
        assert_eq!(claim(&dir, Some("work")), Claim::Acquired);
        release(&dir, Some("work"));
        assert_eq!(claim(&dir, Some("work")), Claim::Acquired);
        let _ = fs::remove_dir_all(&dir);
    }
}
