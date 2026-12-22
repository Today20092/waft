# 0023: Other apps on a Mac send through a command in Waft, once the user allows it

Status: accepted (2026-12-22)

## Context

Raycast, Shortcuts, Terminal and scripts had no way to ask Waft which devices the user has, or to start a send (#748). App access (ADR 0019) is the other direction: a link that lets one program send files _to_ this device. The `peerdrop` command is a device of its own, with its own key; its sends don't come from the user.

Anything that lets a program send as the user also lets a malicious program send the user's files away, to people the user trusts.

## Decision

- **The tool is Waft's own program.** `Waft.app/Contents/MacOS/waft devices` and `waft send` are commands; without one of them the program is the app, as always. Nothing more to install, sign or keep at the same version.
- **It asks the running Waft** over a Unix socket, `apps.sock`, in Waft's data folder, with one line of JSON each way. If Waft isn't running, the tool starts it in the menu bar. Only one process can use the device key, so the tool never sends by itself.
- **Only the same user.** The socket can be opened by its owner alone (mode 0600). There is no network port.
- **Off by default, one switch.** "Let other apps send with Waft" is a core setting (`apps_may_send`), next to App access's links. While it is off the tool lists nothing, sends nothing and says where the switch is.
- **List and send, nothing else.** The tool can't turn on the switch, pair, change settings or read History. It sends only to contacts that are paired and not blocked.
- **The user sees it.** Each send is in History, and its notification says another app asked for it, with Cancel. Someone who turned Waft's notifications off gets no notification here either.
- **`--json` is the public format** ([command-line.md](../command-line.md)). It grows, and nothing in it is renamed or removed.

## Not chosen

- **`waft://` links.** Any web page can open one, and a link can't answer "queued" or "failed".
- **Asking for each program.** macOS doesn't tell reliably which program is behind a command: a script runs as `zsh` or `node`. One honest switch is better than a list of names that can be faked.
- **A local web server.** Web pages can reach it, and it would need a secret of its own.

## Consequences

- With the switch on, every program the user runs can send as them. The switch says so.
- A program that already runs as the user could edit Waft's settings file and turn the switch on. The switch stops programs that behave, and accidents. It isn't a wall against malware, which could read the same files itself.
- Mac only for now. Linux could use the same socket. Windows needs a named pipe.
