// AGY hook: record the conversation id where hc-tabs can find it after a crash.
//
// hc-tabs restores a finished tab from `src/restore.rs`, which resumes AGY
// with `agy -c` (the most recent conversation of the working directory) when
// nothing better is known. That guess is wrong as soon as the directory
// holds two conversations, or when the tab was started in one directory and
// the shell moved. AGY is the only side that knows the exact id, so it
// writes it into the terminal's labels, where the core keeps it across
// restarts of every client:
//
//     hc label t7 herdr.session=<conversationId>
//
// `restore::plan` then resumes with `agy --conversation <id>` instead of
// `-c`.
//
// Install (user-level, loaded by every AGY session):
//
//     copy this file to %USERPROFILE%\.gemini\config\hooks\
//     merge `hooks.json.example` into %USERPROFILE%\.gemini\config\hooks.json
//
// Two events call this script: `SessionStart` (a new conversation) and
// `PreInvocation` (every model invocation, so a conversation resumed with
// `-c` is pinned to the id it actually opened, at its first prompt).
// HC_TERMINAL_ID is set by herdr-core inside a terminal, so nothing here
// guesses.

import { spawn } from "node:child_process";

function labelTerminal(terminal, session) {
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

function pinFromStdin() {
  let raw = "";
  process.stdin.setEncoding("utf8");
  process.stdin.on("data", (chunk) => {
    raw += chunk;
  });
  process.stdin.on("end", () => {
    // The hook contract expects one JSON object on stdout.
    process.stdout.write("{}\n");
    const terminal = process.env.HC_TERMINAL_ID;
    if (!terminal || !raw) return;
    let conversationId;
    try {
      conversationId = JSON.parse(raw)?.conversationId;
    } catch {
      return;
    }
    // The id lands in a label value and later in a typed resume line:
    // accept only the characters a conversation id can carry.
    if (typeof conversationId !== "string") return;
    if (!/^[A-Za-z0-9_-]+$/.test(conversationId)) return;
    labelTerminal(terminal, conversationId);
  });
}

pinFromStdin();
