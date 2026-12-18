---

layout: ../layouts/ProseLayout.astro
title: PeerDrop for developers
description: Send files between programs, or between a program and Waft. No server, no account. A command for scripts and AI agents, a Rust library, and an open spec.
updated: 17 December 2026
---

PeerDrop is an open protocol that lets any program send files straight to another, or fetch them, with no server and no account. Waft runs on PeerDrop v2 directly to talk to Waft and other PeerDrop apps, and still answers PeerDrop v1 for older PeerDrop apps. Scripts, AI agents, editor plugins and small servers can use PeerDrop with each other and with [Waft](/). Neither side needs Waft.

Every file is encrypted on the way and checked when it arrives. The sender learns whether it was really saved, and a transfer that was cut off goes on without a second copy.

AI agents: this page is also [plain Markdown](/peerdrop.md).

## Pick your way in

- **Move files from a script or a terminal:** [the `peerdrop` command](#install-the-command).
- **Let an AI agent do it:** [the skill](#give-it-to-an-ai-agent) that comes with the command.
- **Build it into a Rust program:** [the library](https://github.com/Today20092/peerdrop/tree/main/crates/peerdrop).
- **Write your own, in any language:** [the PeerDrop v2 spec](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v2.md), [its extensions](#extensions) and [its test cases](#write-your-own).
- **Report a problem:** [the issue tracker](https://github.com/Today20092/peerdrop/issues).

## Install the command

You need [Rust](https://rustup.rs). Then:

```sh
cargo install --locked --git https://github.com/Today20092/peerdrop peerdrop-cli
```

Every command prints one JSON object and exits when it knows how the transfer ended. Act on `ok`, `reason` and `next`: `next` holds the commands that go on from there.

## Send files to a program

On the machine that receives, start the server and leave it running:

```sh
peerdrop serve
```

In another terminal there, allow one thing: to send into `inbox`, for a day.

```sh
peerdrop token create --into ./inbox --expires 24h --link-file inbox.secret
```

`inbox.secret` is a password for that one folder. Bring it to the other machine over a private channel, and send from there:

```sh
peerdrop send ./report.pdf ./photos --to inbox.secret
```

It is done when `state` is `arrived`: the receiver has checked and saved every file.

```json
{
	"v": 1,
	"ok": true,
	"id": "53bb3a67989aacf722166101193c8e15",
	"state": "arrived"
}
```

That is a shortened reply. The real one also lists every item.

## Share files for a program to fetch

This link allows one thing as well: to fetch `album`.

```sh
peerdrop token create --share ./album --uses 1 --link-file album.secret
```

On the other machine:

```sh
peerdrop fetch --from album.secret --into ./downloads
```

## Send files to Waft

1. The person opens **Settings > App access > Allow an app** in Waft, and picks a folder, how long it lasts, and whether Waft asks each time.
2. They save the link in a file, such as `waft.secret`, that only your program can read.
3. Send to it:

```sh
peerdrop send ./report.pdf --to waft.secret
```

If Waft asks each time, the command waits for the person. `--answer-timeout 2m` sets how long.

On the same network you can also offer files with no link, when Waft's discoverability is **Everyone**. Waft shows who asks, and always asks the person first:

```sh
peerdrop discover
```

The reply holds an `id` for each device. Use it as the address: `peerdrop send ./report.pdf --to ID`.

## Get files from Waft

Make a link to a folder of yours, as [above](#send-files-to-a-program), and give it to the person. They paste it into **Link or code** on Waft's Receive screen, and Waft asks what to send.

A link to files you share goes in the same place, and Waft fetches them.

## When it did not arrive

The reply has a `reason` that never changes its name, and the `id` of the transfer. Go on with that id. What arrived is not sent again.

- `connection_lost`, `timeout` or `items_failed`: run `peerdrop retry ID`.
- `unconfirmed`: run `peerdrop check ID`. It asks the receiver and sends nothing.
- `token_invalid`, `token_expired` or `token_used_up`: the link is over. Ask for a new one.
- `user_declined`: a person said no. Stop.
- `unauthorized`: that device takes nothing without a link, or isn't visible to everyone.

To find a transfer whose id you lost, or to set a limit on the whole transfer:

```sh
peerdrop list
peerdrop send ./backup.tar --to inbox.secret --timeout 30m
```

`peerdrop describe` prints every command, option, reason and exit code as JSON.

## Take access away

`peerdrop token list` shows the permissions you gave. `peerdrop token revoke ID` ends one, and stops what it is transferring. In Waft, use **Settings > App access > Remove**.

## Give it to an AI agent

The command carries a [skill](https://github.com/Today20092/peerdrop/blob/main/crates/peerdrop-cli/skill/SKILL.md) that matches its version. Put it in your agent's folder of skills:

```sh
peerdrop skill --into ~/.claude/skills
```

Give the agent the name of a link file, not the link. The command refuses a secret link on its command line, so it stays out of logs and prompts.

## Write your own

[The PeerDrop v2 spec](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v2.md) builds on [version 1](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v1.md) and is written to be implemented without Waft's code. It is free to use: CC0-1.0, or MIT OR Apache-2.0.

- [The test cases](https://github.com/Today20092/peerdrop/tree/main/docs/protocol/fixtures) are plain JSON, and [this guide](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/conformance.md) shows how to run them against any program.
- [A small Python version](https://github.com/Today20092/peerdrop/tree/main/interop/python) was written from the spec alone and exchanges files with Waft.

## Extensions

Waft adds two groups of extensions on top of PeerDrop v2 core. Both sides list the extensions they support during `hello`, so any program that does not list an extension still sends and receives files normally.

### Open extensions

Any PeerDrop v2 app can implement these from their specs:

- **`x-pake-pair` and `x-short-code`:** device pairing from the [PeerDrop v2 spec](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v2.md), turned on in Waft. Pair with an invite link, QR code or spoken code. Spoken pairing codes work on the same Wi-Fi; invite links and QR codes work from anywhere.
- **[`x-text`](https://github.com/Today20092/waft/blob/main/docs/protocol/x-text.md):** send short text ahead of its file, so the receiver shows the words ready to copy.
- **[`x-drop-folder`](https://github.com/Today20092/waft/blob/main/docs/protocol/x-drop-folder.md):** name a watched Drop folder, so the receiver can take its future sends without asking each time.
- **[`x-hold`](https://github.com/Today20092/waft/blob/main/docs/protocol/x-hold.md):** hand a sealed send to an always-on holder, such as `waft-holder`, to deliver when the recipient comes back online. The holder cannot read the files or names.

### Waft extensions (`x-waft-*`)

Waft-only extensions run between Waft devices on a persistent PeerDrop v2 session. Other PeerDrop apps ignore them and transfer files normally.

- **`x-waft-profile`:** carries device name, face, discoverability and push wake-up IDs.
- **My devices sync (`x-waft-*`):** keeps your device group, contacts, rules and faces in step.
- **`x-waft-taken`:** withdraws extra offers when one of a person's devices accepts a send.

## What works today

- **The command and the Rust library:** Windows, macOS and Linux.
- **Waft on a computer or Android:** sends and receives over PeerDrop v2, by link or on the same network, and lets programs in through **Settings > App access**.
- **Waft in a browser:** sends, receives and pairs over PeerDrop v2 by link. It has no App access and cannot find devices or programs on the local network. Large files are slow, because a browser always goes through a relay.
- **iPhone:** there is no app yet.

### Compatibility and updating

- **PeerDrop v2 and v1:** Waft speaks PeerDrop v2 (`/peerdrop/2`) to Waft and other PeerDrop v2 apps, and still answers PeerDrop v1 (`/peerdrop/1`) for older PeerDrop programs. Version 1 is frozen. Programs built on the draft (version 0) cannot connect. [How to update one](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v1.md#7-version-1-and-later).
- **Older Waft versions:** Waft on PeerDrop v2 replaces Waft's old private protocol (`waft/control/1`). Older Waft versions (0.15.0 and earlier) need to update before they can send to or pair with a PeerDrop v2 Waft. When an older Waft connects, Waft asks it to update.
- **Existing Waft data:** when you update an existing install, your Contacts, My devices, History, Drop folders, rules and held sends carry over automatically on first launch.
- **Pairing reach:** spoken pairing codes (a number and three words) work on the same Wi-Fi. Invite links and QR codes work from anywhere.

## Without PeerDrop

An older Waft speaks [Magic Wormhole](https://magic-wormhole.readthedocs.io) and [LocalSend](https://localsend.org). [How to use those](https://github.com/Today20092/waft/blob/main/docs/protocol/README.md#without-peerdrop).
