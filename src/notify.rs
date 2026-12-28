use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;

/// Application id the toasts are posted as.
///
/// This used to be `POWERSHELL_APP_ID`, and Windows 11 silently drops the banner
/// of an AUMID it has no entry for: there was no PowerShell entry in the
/// notification settings on this machine, while the previous herdr TUI left
/// `Herdr.Desktop` registered there. Posting as that id keeps the name, grouping
/// and sound the user already saw from the old client, but it also carries a
/// `CustomActivator` for that client's COM server, which no longer runs: a
/// button click went there instead of to this process. `hc-tabs` is
/// registered under `HKCU` AppUserModelId with only a DisplayName, so a
/// click returns to the process that showed the toast.
pub const TOAST_APP_ID: &str = "hc-tabs";

/// What a notification calls a terminal: its tab name, with the space in front
/// when it belongs to one.
///
/// Several spaces can hold a tab with the same name ("agent", "shell"), and a
/// toast that does not say which space it came from is ambiguous when two of them
/// want attention at once.
pub fn notify_title(space: Option<&str>, tab_name: &str) -> String {
    match space.map(str::trim).filter(|s| !s.is_empty()) {
        Some(space) => format!("{space} · {tab_name}"),
        None => tab_name.to_string(),
    }
}

/// Whether a terminal is a subagent of another one.
///
/// A delegated terminal is part of its parent's work, not an event of its own:
/// announcing "subagent finished" says nothing the user can act on, so those stay
/// quiet here and only mark the parent's tab as needing attention.
pub fn is_subagent(parent: Option<&str>) -> bool {
    parent.map(str::trim).is_some_and(|parent| !parent.is_empty())
}

/// Whether an alert is about something this client is showing.
///
/// A client started with `--space` only notifies that space: a tab that finishes
/// in another space has no context here, and it arrived as a bare `t62` with the
/// same message as the tab the user was actually watching. A client without
/// `--space` lists everything, so it notifies everything.
pub fn in_scope(client_space: Option<&str>, terminal_space: Option<&str>) -> bool {
    match client_space.map(str::trim).filter(|s| !s.is_empty()) {
        None => true,
        Some(space) => terminal_space == Some(space),
    }
}

/// Body of a toast: the state plus the useful first line of what the agent said.
///
/// The message arrives as the agent wrote it — markdown, code fences, several
/// paragraphs — and Windows shows the first line of the banner and nothing else,
/// so the old `done: Pre-flight de `#318` listo` was the best case. A pasted
/// image path is reported by its file name instead of a 70-character `%TEMP%`
/// path, and the rest is cut where a banner stops being readable.
pub fn alert_body(state: &str, msg: Option<&str>) -> String {
    const MAX: usize = 90;
    let Some(raw) = msg.map(str::trim).filter(|m| !m.is_empty()) else {
        return state.to_string();
    };

    let first_line = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("```"))
        .unwrap_or(raw);

    // A pasted screenshot arrives as an absolute path: the name is the news.
    let text = match first_line.rsplit(['\\', '/']).next() {
        Some(name)
            if name.len() < first_line.len()
                && (name.to_ascii_lowercase().ends_with(".png")
                    || name.to_ascii_lowercase().ends_with(".jpg")) =>
        {
            format!("image {name}")
        }
        _ => first_line.to_string(),
    };

    // Markdown emphasis and code ticks are noise in a one-line banner.
    let cleaned = text.replace("**", "").replace('`', "");
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");

    let mut body = String::with_capacity(collapsed.len() + state.len() + 2);
    body.push_str(state);
    body.push_str(": ");
    if collapsed.chars().count() > MAX {
        body.extend(collapsed.chars().take(MAX));
        body.push('…');
    } else {
        body.push_str(&collapsed);
    }
    body
}

/// What to play when an agent needs attention.
///
/// Separate from the toast on purpose: the toast is suppressed while the user
/// watches that tab, the sound is not — the request was that finishing a turn in
/// the tab you are looking at still makes a sound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoundMode {
    Off,
    /// The sound Windows is configured to use for notifications.
    System,
    /// A `.wav` played asynchronously, so the UI never waits for the audio.
    File(PathBuf),
}

/// One toast to show, plus the terminal it can be answered for.
struct ToastRequest {
    title: String,
    body: String,
    /// Set for a tab waiting on a dialog: the toast then offers buttons.
    answerable: Option<String>,
}

pub struct NotificationManager {
    last_status: HashMap<String, String>,
    tx_toast: Option<Sender<ToastRequest>>,
    sound: SoundMode,
    pub bell_enabled: bool,
}

impl NotificationManager {
    /// `on_action` runs when a button in a toast is pressed; it must wake the
    /// main loop, which is otherwise blocked waiting for events.
    pub fn new(
        enable_toasts: bool,
        bell_enabled: bool,
        sound: SoundMode,
        on_action: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Self {
        let (tx_toast, rx_toast) = mpsc::channel::<ToastRequest>();

        let tx_toast = if enable_toasts {
            thread::spawn(move || {
                for request in rx_toast {
                    let ToastRequest {
                        title,
                        body,
                        answerable,
                    } = request;
                    let mut toast = tauri_winrt_notification::Toast::new(TOAST_APP_ID)
                        .title(&title)
                        .text1(&body)
                        .sound(Some(tauri_winrt_notification::Sound::Default));
                    if let Some(address) = answerable.as_deref() {
                        // A blocked agent is waiting on a dialog: answer it from
                        // the toast, without switching back to the TUI. The toast
                        // stays on screen until it is dismissed or answered, so it
                        // cannot scroll away while the agent waits.
                        toast = toast
                            .scenario(tauri_winrt_notification::Scenario::Reminder)
                            .add_button("Aceptar", &format!("accept:{address}"));
                    }
                    let pressed = Arc::clone(&on_action);
                    toast = toast.on_activated(move |action| {
                        if let Some(action) = action {
                            pressed(action);
                        }
                        Ok(())
                    });

                    // A toast that Windows refuses is invisible otherwise: this is
                    // the only place that knows whether it was accepted.
                    match toast.show() {
                        Ok(()) => crate::log_debug!("toast shown: '{title}' / '{body}'"),
                        Err(error) => crate::log_debug!("toast FAILED: '{title}' / '{body}': {error:?}"),
                    }
                }
            });
            Some(tx_toast)
        } else {
            None
        };

        Self {
            last_status: HashMap::new(),
            tx_toast,
            sound,
            bell_enabled,
        }
    }

    pub fn check_status_transition(
        &mut self,
        term_addr: &str,
        term_name: &str,
        new_state: &str,
        msg: Option<&str>,
        is_active_tab: bool,
        is_focused: bool,
    ) -> bool {
        let prev_state = self.last_status.insert(term_addr.to_string(), new_state.to_string());

        // A transition into a state that wants attention is worth a toast, no
        // matter what the previous state was: requiring the previous state to be
        // exactly "working" missed the common idle -> done and skipped-event
        // cases, which is why only a finished process ever notified.
        //
        // Agents finish a turn in two cycles: working -> done -> idle (AGY,
        // Pi) alerts on "done", and working -> idle (OpenCode's Herdr
        // integration, which never emits "done") alerts on the drop to
        // "idle". Only a working -> idle drop alerts, so done -> idle,
        // blocked -> idle and error -> idle never double-notify.
        //
        // A first observation is not a transition, so a launch that finds agents
        // already done does not fire a burst of toasts.
        let actionable = match prev_state.as_deref() {
            None => false,
            Some(prev) => {
                (matches!(new_state, "done" | "blocked" | "error") && prev != new_state)
                    || (prev == "working" && new_state == "idle")
            }
        };

        crate::log_debug!(
            "status {term_addr}: {prev_state:?} -> {new_state} actionable={actionable} active={is_active_tab} focused={is_focused}"
        );

        if actionable {
            self.ring(term_name, new_state);
            self.dispatch_alert(term_addr, term_name, new_state, msg, is_active_tab, is_focused);
            true
        } else {
            false
        }
    }

    pub fn check_finished(
        &mut self,
        term_addr: &str,
        term_name: &str,
        exit_code: Option<i32>,
        is_active_tab: bool,
        is_focused: bool,
    ) -> bool {
        self.last_status.remove(term_addr);
        let msg = format!("Process exited with code {:?}", exit_code);
        self.ring(term_name, "finished");
        self.dispatch_alert(term_addr, term_name, "finished", Some(&msg), is_active_tab, is_focused);
        true
    }

    pub fn check_bell(&self, term_name: &str, is_active_tab: bool, is_focused: bool) -> bool {
        if !self.bell_enabled || (is_active_tab && is_focused) {
            crate::log_debug!(
                "bell from '{term_name}' ignored: enabled={} active={is_active_tab} focused={is_focused}",
                self.bell_enabled
            );
            return false;
        }
        if let Some(ref tx) = self.tx_toast {
            let _ = tx.send(ToastRequest {
                title: term_name.to_string(),
                body: "Bell alert".to_string(),
                answerable: None,
            });
        }
        true
    }

    /// Play the configured sound, whatever the toast decides: this is the part
    /// that has to reach the user while the tab is in front of them.
    fn ring(&self, term_name: &str, state: &str) {
        if self.sound == SoundMode::Off {
            return;
        }
        crate::log_debug!("sound for '{term_name}' ({state})");
        play_sound(&self.sound);
    }

    fn dispatch_alert(
        &self,
        term_addr: &str,
        term_name: &str,
        state: &str,
        msg: Option<&str>,
        is_active_tab: bool,
        is_focused: bool,
    ) {
        // Noise suppression: if active tab AND window is focused, do not toast or bell
        if is_active_tab && is_focused {
            crate::log_debug!("alert '{term_name}' ({state}) suppressed: active tab with a focused window");
            return;
        }

        if self.tx_toast.is_none() {
            crate::log_debug!("alert '{term_name}' ({state}) dropped: toasts are disabled");
            return;
        }

        if let Some(ref tx) = self.tx_toast {
            let body = alert_body(state, msg);
            crate::log_debug!("alert queued for '{term_name}': {body}");
            let _ = tx.send(ToastRequest {
                title: term_name.to_string(),
                body,
                // Only a dialog can be answered; `finished` has nothing to press.
                answerable: (state == "blocked").then(|| term_addr.to_string()),
            });
        }
    }
}

fn play_sound(mode: &SoundMode) {
    use std::os::windows::ffi::OsStrExt;

    match mode {
        SoundMode::Off => {}
        SoundMode::System => unsafe {
            windows_sys::Win32::System::Diagnostics::Debug::MessageBeep(
                windows_sys::Win32::UI::WindowsAndMessaging::MB_ICONASTERISK,
            );
        },
        SoundMode::File(path) => {
            let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
            wide.push(0);
            unsafe {
                windows_sys::Win32::Media::Audio::PlaySoundW(
                    wide.as_ptr(),
                    std::ptr::null_mut(),
                    windows_sys::Win32::Media::Audio::SND_FILENAME
                        | windows_sys::Win32::Media::Audio::SND_ASYNC
                        | windows_sys::Win32::Media::Audio::SND_NODEFAULT,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{NotificationManager, SoundMode};
    use std::sync::Arc;

    /// Alerts are decided from the transition, not from the toast backend, so a
    /// manager without toasts still reports what it would have dispatched.
    fn manager() -> NotificationManager {
        NotificationManager::new(false, false, SoundMode::Off, Arc::new(|_| {}))
    }

    fn sees(mgr: &mut NotificationManager, states: &[&str]) -> Vec<bool> {
        states
            .iter()
            .map(|state| mgr.check_status_transition("t1", "pane", state, None, false, true))
            .collect()
    }

    /// The sound hangs off this return value, and it has to fire while the user
    /// is looking at the tab: the toast is suppressed there, the alert is not.
    #[test]
    fn an_alert_is_reported_even_for_the_tab_in_front() {
        let mut mgr = manager();
        mgr.check_status_transition("t1", "pane", "working", None, true, true);

        assert!(
            mgr.check_status_transition("t1", "pane", "done", None, true, true),
            "the tab in front still alerts: the sound depends on it"
        );
    }

    #[test]
    fn a_delegated_terminal_is_a_subagent() {
        assert!(super::is_subagent(Some("t2v")));
        assert!(!super::is_subagent(None));
        assert!(!super::is_subagent(Some("  ")));
    }

    #[test]
    fn only_the_space_this_client_shows_raises_alerts() {
        assert!(super::in_scope(Some("work"), Some("work")));
        assert!(!super::in_scope(Some("work"), Some("WORK-CLUSTER")));
        // A terminal whose space this client cannot see is not its business.
        assert!(!super::in_scope(Some("work"), None));
        // Without `--space` the client lists every space, so it notifies all.
        assert!(super::in_scope(None, Some("WORK-CLUSTER")));
        assert!(super::in_scope(None, None));
    }

    #[test]
    fn a_notification_names_the_space_and_the_tab() {
        assert_eq!(
            super::notify_title(Some("work"), "issue-phys229-terra"),
            "work · issue-phys229-terra"
        );
    }

    #[test]
    fn a_tab_without_a_space_keeps_its_own_name() {
        assert_eq!(super::notify_title(None, "t2v"), "t2v");
        assert_eq!(super::notify_title(Some("   "), "t2v"), "t2v");
    }

    #[test]
    fn first_observation_is_not_a_transition() {
        assert_eq!(sees(&mut manager(), &["done"]), vec![false]);
        assert_eq!(sees(&mut manager(), &["blocked"]), vec![false]);
        assert_eq!(sees(&mut manager(), &["error"]), vec![false]);
    }

    #[test]
    fn working_to_actionable_states_alerts() {
        let mut mgr = manager();
        assert_eq!(
            sees(&mut mgr, &["working", "done"]),
            vec![false, true],
            "finishing work must alert"
        );
        let mut mgr = manager();
        assert_eq!(sees(&mut mgr, &["working", "blocked"]), vec![false, true]);
        let mut mgr = manager();
        assert_eq!(sees(&mut mgr, &["working", "error"]), vec![false, true]);
    }

    /// Regression: an agent that went idle and only then finished reported
    /// nothing, because the previous state was not exactly "working".
    #[test]
    fn idle_to_done_alerts() {
        let mut mgr = manager();
        assert_eq!(sees(&mut mgr, &["idle", "done"]), vec![false, true]);
    }

    #[test]
    fn repeated_and_non_actionable_states_stay_quiet() {
        let mut mgr = manager();
        assert_eq!(sees(&mut mgr, &["done", "done"]), vec![false, false]);
        let mut mgr = manager();
        assert_eq!(sees(&mut mgr, &["working", "working"]), vec![false, false]);
        let mut mgr = manager();
        assert_eq!(sees(&mut mgr, &["idle"]), vec![false]);
        let mut mgr = manager();
        assert_eq!(sees(&mut mgr, &["idle", "idle"]), vec![false, false]);
    }

    /// OpenCode's Herdr integration only emits "working", "idle" and
    /// "blocked" — it never emits "done" — so a turn completing is a
    /// working -> idle transition and must alert.
    #[test]
    fn working_to_idle_alerts() {
        let mut mgr = manager();
        assert_eq!(
            sees(&mut mgr, &["idle", "working", "idle"]),
            vec![false, false, true],
            "OpenCode turn completion (working -> idle) must alert"
        );
    }

    /// Agents that emit working -> done -> idle already alerted on "done";
    /// the trailing "idle" must not alert again.
    #[test]
    fn done_to_idle_does_not_double_alert() {
        let mut mgr = manager();
        assert_eq!(
            sees(&mut mgr, &["idle", "working", "done", "idle"]),
            vec![false, false, true, false]
        );
    }

    /// Leaving "blocked" for "idle" must not alert again: the blocked
    /// transition already alerted.
    #[test]
    fn blocked_to_idle_does_not_double_alert() {
        let mut mgr = manager();
        assert_eq!(
            sees(&mut mgr, &["working", "blocked", "idle"]),
            vec![false, true, false]
        );
    }
}
