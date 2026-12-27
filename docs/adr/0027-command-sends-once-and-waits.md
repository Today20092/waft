# 0027: The command checks, sends once and waits, and still can't cancel or read History

Status: accepted (2026-12-26). Extends ADR 0023.

## Context

Scripts and AI agents use `waft send`. They run it again when it times out or crashes, and the second run sent the files twice. They couldn't check a send before it left, or tell the user whether it arrived: the command ended when the send had started.

## Decision

- **`--dry-run`** runs every check of a send (the switch, the device, each file, the clipboard) and says what would go, in `wouldSend`. It sends and saves nothing.
- **`--key <text>`** makes a send happen once. Waft writes the key to `app-sends.json` in its data folder before it sends, and keeps it for a day. The same command with the same key tells how that send is doing. The same key for another device or other contents is refused. If Waft was killed while the send was starting, it says so (`unsure`) and doesn't guess.
- **`--wait <time>`** answers when the send has ended, or when the time is up. Only the program's own send is told: the one it started, or one whose key and contents it knows.
- **Dry runs and keys are requests of their own** on the socket. An older Waft that still runs after an update refuses them. If it ignored a flag it didn't know, it would send.
- **`waft skill`** prints the instructions for AI agents (`skills/send-with-waft`) from the program itself, so they match its version.

## Not chosen

- **Refusing the same files twice without a key.** Sending a file again on purpose is normal.
- **`waft cancel`.** ADR 0023 gives programs a list and a send, nothing else. The user cancels in Waft. The help says so.
- **Errors on standard error.** `--json` has always put its one line, errors too, on standard output, and Raycast's extension reads it there.

## Consequences

- What a program asked to send stays on this Mac for a day as a key, file names and sizes, and a hash of the request. The text or the files are not in it.
- A key can be read by anything that can read Waft's data folder, which could read History too.
