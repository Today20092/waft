# Waft

**Send files to your devices and the people near you. Directly, privately, no account.**

Waft moves files straight from one device to another. Nothing is uploaded to a server, there's no account to make, and there's no size limit.

> Waft is in early development. Pre-releases are on the [releases page](https://github.com/Today20092/waft/releases).

[<img src="https://raw.githubusercontent.com/ImranR98/Obtainium/main/assets/graphics/badge_obtainium.png" alt="Get it on Obtainium" height="54">](https://apps.obtainium.imranr.dev/redirect?r=obtainium://add/https://github.com/Today20092/waft)

On Android, add Waft to [Obtainium](https://github.com/ImranR98/Obtainium) with the badge above. Until a stable release is out, turn on **Include prereleases** in the app's settings.

## Platforms

| Platform | Status |
| --- | --- |
| Windows | In progress |
| Android | In progress |
| Web (receive in a browser, no install) | In progress |
| macOS, Linux | Planned |
| iPhone and iPad | Planned |

## What it does

- **Nearby:** devices on the same network find each other. Tap a person and send.
- **Your devices:** pair your phone and computer once, then send between them any time.
- **Anyone else:** share a link, code or QR. The other person can receive in a browser.
- **Any file, any size:** files and whole folders, checked end to end so nothing arrives corrupted.
- **Private:** encrypted end to end. No accounts, no tracking, no ads.

## How it works

Waft is built on [iroh](https://github.com/n0-computer/iroh). Every device has its own key, and Waft connects devices directly to each other, even across different networks. When a direct path isn't possible, traffic passes through a relay that only sees encrypted data. Connections are QUIC with TLS 1.3, and files are verified with BLAKE3.

The app is a [Tauri 2](https://tauri.app) shell with a React interface over one Rust core.

## Brand

The logo, colours and type are in [`docs/brand/BRAND.md`](docs/brand/BRAND.md).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option.
