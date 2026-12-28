# Pinning an AGY conversation into `herdr.session`

`hc-session-label.mjs` is an AGY hook that writes the active
`conversationId` into the terminal's `herdr.session` label
(`hc label $HC_TERMINAL_ID herdr.session=<id>`), so hc-tabs resumes the tab
with `agy --conversation <id>` instead of `agy -c` — which continues the
most recent conversation of the working directory and crosses tabs that
share one. It is the AGY counterpart of `scripts/pi/hc-session-label.ts`.

## Install

1. Copy `hc-session-label.mjs` to `%USERPROFILE%\.gemini\config\hooks\`.
2. Merge the `hc-tabs` object from `hooks.json.example` into
   `%USERPROFILE%\.gemini\config\hooks.json` (existing named hooks are
   kept untouched).
3. Start a new AGY conversation. `SessionStart` pins a new conversation;
   `PreInvocation` also pins a conversation resumed with `-c`, at its
   first prompt after the resume.

Requires `node` and `hc` on PATH inside the terminal. A failure to label
never disturbs the conversation: the hook always answers `{}` and exits
successfully.
