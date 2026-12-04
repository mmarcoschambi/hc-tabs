// Pi extension: record the session id where hc-tabs can find it after a crash.
//
// hc-tabs restores a finished tab from `src/restore.rs`, which resumes an agent
// with `<launcher> -c` (the most recent session of the working directory) when
// nothing better is known. That guess is wrong as soon as the directory holds
// two sessions, or when the tab was started in one directory and the shell
// moved. Pi is the only side that knows the exact id, so it writes it into the
// terminal's labels, where the core keeps it across restarts of every client:
//
//     hc label t7 herdr.session=01a1a55e-ba30-71db-88c9-3f288239486d
//
// `restore::plan` then resumes with `<launcher> --session <id>` instead of `-c`,
// and the launcher itself (`gentle-shell` or `pi`) comes from the
// `herdr.launcher` label hc-tabs captures while the agent is alive.
//
// Install (user-level, loaded by every Pi session):
//
//     copy this file to %USERPROFILE%\.pi\agent\extensions\hc-session-label.ts
//
// HC_TERMINAL_ID is set by herdr-core inside a terminal and PI_SESSION_ID is set
// by Pi, so nothing here guesses.

import { spawn } from "node:child_process";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

function labelTerminal(terminal: string, session: string): void {
  // No shell: `hc` is an executable in PATH and the arguments are already
  // separate words. A failure must never disturb the session: the label is an
  // optimization for the next restore, not a requirement to work.
  const child = spawn("hc", ["label", terminal, `herdr.session=${session}`], {
    stdio: "ignore",
    windowsHide: true,
    detached: true,
  });
  child.on("error", () => {});
  child.unref();
}

export default function (pi: ExtensionAPI) {
  pi.on("session_start", async () => {
    const terminal = process.env.HC_TERMINAL_ID;
    const session = process.env.PI_SESSION_ID;
    if (!terminal || !session) return;
    labelTerminal(terminal, session);
  });
}
