<h1 align="center">
  <a href="https://usewaft.app">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/brand/assets/lockup-white.svg">
      <img alt="Waft" src="docs/brand/assets/lockup-ink.svg" width="240" height="71">
    </picture>
  </a>
</h1>

<p align="center"><strong>Send files to your devices and the people near you. Directly, privately, no account.</strong></p>

<p align="center">
  <a href="https://github.com/Today20092/waft/releases"><img alt="Latest pre-release" src="https://img.shields.io/github/v/release/Today20092/waft?include_prereleases&amp;label=Pre-release&amp;style=for-the-badge&amp;logo=github&amp;color=C4A7E7&amp;labelColor=493267"></a>
  <a href="#download"><img alt="Platforms: Windows, macOS, Linux, Android and web" src="https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Linux%20%7C%20Android%20%7C%20Web-B5DFE8?style=for-the-badge&amp;labelColor=29626B"></a>
  <br>
  <a href="#how-it-works"><img alt="Direct and end-to-end encrypted" src="https://img.shields.io/badge/Transfers-Direct%20%26%20encrypted-A2FFB0?style=for-the-badge&amp;labelColor=246732"></a>
  <a href="#license"><img alt="License: MIT or Apache-2.0" src="https://img.shields.io/badge/License-MIT%20or%20Apache--2.0-F4C98B?style=for-the-badge&amp;labelColor=75512B"></a>
</p>

<p align="center">
  <a href="#download"><strong>Download</strong></a> ·
  <a href="https://usewaft.app">Website</a> ·
  <a href="https://usewaft.app/receive">Open in your browser</a> ·
  <a href="https://github.com/Today20092/waft/issues">Report a problem</a> ·
  <a href="#for-developers-and-ai-agents">Developers and AI agents</a> ·
  <a href="#build-from-source">Build from source</a>
</p>

<p align="center">
  <a href="https://usewaft.app"><img alt="The usewaft.app home page: a laptop sends 24 trip photos to a phone, with Download for Windows and Use it in your browser buttons" src="docs/screenshots/website.png" width="800" height="440"></a>
</p>

Waft moves files straight from one device to another. Nothing is stored on a server, there's no account to make, and there's no size limit.

### Who you can send to

- **Your own devices.** Pair your phone and computer once, then send between them from anywhere. They accept from each other without asking, and keep your contacts and rules the same on every device.
- **People nearby.** Waft devices on the same Wi-Fi show up on their own. Without shared Wi-Fi, two Android 10+ phones can [find each other over Bluetooth](docs/android.md#send-without-scanning-a-code) and send over temporary Wi-Fi. An Android phone can also show a Wi-Fi QR code for another device to join.
- **Anyone, by link.** Share a link or QR code, and they receive in a browser without installing anything. A request link works the other way round: anyone who opens it can send files to you.
- **People who are offline.** A desktop you choose holds the send, sealed so it can't read it, and delivers it within seconds of them coming back. A closed Android app is woken up to take it.

### What you can send

- **Whole folders, long videos, many files at once,** or a piece of text or a link that's ready to copy when it arrives. An interrupted file picks up where it stopped.
- **Drop folders.** Files you save in a folder on your computer go to one person or device by themselves.
- **Your choice of where files land,** with a folder for each contact or device if you like. On Windows and Mac, right-click a file and choose **Send with Waft**.
- **Sending without opening Waft, on a Mac.** Click its menu bar icon to see your devices and people, then pick files, drop them on someone, or send what you just copied.

### Private, and open to other apps

- Encrypted end to end. No account, no tracking, no ads. Anonymous daily counts only if you allow them ([what's counted](https://usewaft.app/how-it-works)).
- Lets a script, app or AI agent send into one folder you choose, until you remove its access (Settings > App access).
- On a Mac, lets your scripts and launchers send to your devices with a [command](docs/command-line.md), once you turn that on (Settings > App access).
- Sends and receives with [LocalSend](https://localsend.org) devices nearby, and with [Magic Wormhole](https://magic-wormhole.readthedocs.io) codes.

## Download

> [!NOTE]
> Waft is in early development. Every build so far is a pre-release, so expect rough edges.

| Platform | Get it |
| --- | --- |
| Windows | [Installer (`.exe`)](https://github.com/Today20092/waft/releases) |
| macOS | [Universal `.dmg`](https://github.com/Today20092/waft/releases) (not notarized yet, so allow it in Privacy & Security settings the first time) |
| Linux | [AppImage or `.deb`](https://github.com/Today20092/waft/releases) |
| Android | [Google Play beta](https://usewaft.app/#download) (join the testers group first), [APK](https://github.com/Today20092/waft/releases), or [Obtainium](https://apps.obtainium.imranr.dev/redirect?r=obtainium://add/https://github.com/Today20092/waft) with **Include prereleases** turned on |
| Any browser | [usewaft.app/receive](https://usewaft.app/receive), no install |

iPhone and iPad are planned.

### From the command line

```sh
choco install waft                         # Windows
brew install --cask today20092/tap/waft    # macOS
```

Chocolatey reviews each version before listing it, so it can be a few releases behind; Waft then updates itself. A winget package is [waiting for approval](https://github.com/microsoft/winget-pkgs/pull/497140).

### Updates

The desktop app updates itself: when a new version is out, it says so at launch and in Settings, and **Restart to update** installs it. Installs from Google Play update through Play. An APK installed by hand shows **Download** for the new version, or let [Obtainium](https://github.com/ImranR98/Obtainium) update it. [How each install updates](docs/releasing.md#updates).

## Screenshots

<p align="center">
  <img alt="Waft at phone width: a folder, a video and a PDF picked to send to Sara and Omar; Sara's prompt to accept or decline 2.3 GB from Alex; and the sending screen, where Omar is at 8 percent and Sara has not accepted yet" src="docs/screenshots/app.png" width="800" height="543">
</p>

## How it works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/diagrams/send-routes-dark.png">
    <img alt="How a send travels: straight from your device to theirs; through n0's relay if a network blocks that; or held by your desktop until they are online. Neither the relay nor the desktop can read the files." src="docs/diagrams/send-routes.png" width="800" height="360">
  </picture>
</p>

Every device has its own key. Waft talks to other Waft devices and other PeerDrop apps over [PeerDrop v2](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v2.md) on [iroh](https://github.com/n0-computer/iroh), and still answers PeerDrop v1 for older PeerDrop programs. Connections use QUIC with TLS 1.3, and every file is checked with BLAKE3, so nothing arrives corrupted. Spoken pairing codes work on the same Wi-Fi; invite links and QR codes work from anywhere.

- **If a network blocks the direct path,** the data goes through a relay run by n0, the makers of iroh. The relay passes on encrypted data and keeps nothing.
- **If they're offline,** the send is sealed to their devices first ([ADR 0012](docs/adr/0012-sealed-sends.md)), so the desktop that holds it can deliver it but never open it ([ADR 0013](docs/adr/0013-holder-hand-off.md)).

The website shows [who can see what](https://usewaft.app/how-it-works) along the way, and [`docs/adr/`](docs/adr/) records the design decisions behind it.

## For developers and AI agents

Want a script, an app or an AI agent to exchange files with Waft? Start with [PeerDrop for developers](https://usewaft.app/peerdrop), or [Connect an app, script or agent to Waft](docs/protocol/README.md).

- **PeerDrop v2** (with v1 still answered for older PeerDrop apps): the open protocol Waft runs on, for any program to send files straight to another with no server or account. Use the [`peerdrop` command](https://github.com/Today20092/peerdrop/tree/main/crates/peerdrop-cli), the [Rust library](https://github.com/Today20092/peerdrop/tree/main/crates/peerdrop), [the spec](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v2.md) and Waft's open extensions ([`x-text`](docs/protocol/x-text.md), [`x-drop-folder`](docs/protocol/x-drop-folder.md), [`x-hold`](docs/protocol/x-hold.md)). Older Waft versions (0.15.0 and earlier) need to update to talk to PeerDrop v2 Waft; existing data carries over automatically on first launch.
- **With any version:** [Magic Wormhole](https://magic-wormhole.readthedocs.io) from any terminal, or [LocalSend](https://github.com/localsend/protocol) on the same network.

## Build from source

Waft is a [Tauri 2](https://tauri.app) app. A React interface sits over one Rust core, which also runs in the browser as WebAssembly and, with no screen at all, as [`waft-holder`](docs/headless-holder.md) on an always-on machine.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/diagrams/inside-waft-dark.png">
    <img alt="Inside Waft, top to bottom: the React screens; WaftClient in src/core; the Tauri app, the browser build or waft-holder; waft-core; and the carriers iroh, LocalSend and Magic Wormhole." src="docs/diagrams/inside-waft.png" width="800" height="307">
  </picture>
</p>

### Architecture & feature map

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/diagrams/architecture-map-dark.png">
    <img alt="Waft architecture and feature map: Desktop & Mobile Tauri apps, Browser Web App (WASM), and waft-holder CLI connect to waft-core (transfer, seal, outbox, holding, pairing, my_devices, drop_folder) backed by FileStorage, two iroh blob stores, and OS keystores, routing over iroh QUIC, LocalSend v2, Magic Wormhole, and api.usewaft.app." src="docs/diagrams/architecture-map.png" width="800" height="421">
  </picture>
</p>

- [Standalone HTML architecture & feature map](docs/diagrams/architecture-map.html) (light & dark, with feature cards)
- [Build, test and run](AGENTS.md#build-and-test) (in AGENTS.md)
- [Android builds](docs/android.md)
- [Where each part of the code lives](AGENTS.md#module-map) and the [words used in it](GLOSSARY.md)
- [Logo, colours and type](docs/brand/BRAND.md)

Bug reports and ideas are welcome in [Issues](https://github.com/Today20092/waft/issues).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option.
