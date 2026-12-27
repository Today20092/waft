# Product

<!-- impeccable:product-schema 1 -->

> Inferred on 2026-12-02 from `docs/brand/BRAND.md`, `AGENTS.md`, `GLOSSARY.md` and the shipped site copy. The owner asked for no interview, so nothing here was confirmed in a Q&A; correct it freely. The order under Users is the owner's own, given on 2026-12-22.

## Platform

web (this record covers usewaft.app, the marketing site in `site/`; the app itself is Tauri desktop + Android + a browser receiver)

## Users

Waft is meant to be the easiest way to send files between people. It serves them in this order; when two pieces of work compete, the earlier group wins:

1. **Your own devices:** someone with a phone and a laptop who wants a file on the other one now.
2. **People you know or meet:** friends, family, classmates and colleagues, over the internet or in the same place, such as a school or workplace.
3. **People without Waft:** they receive or send through a link in their browser.

Visitors arrive from a share link, a store listing or word of mouth and decide whether to install.

## Product Purpose

Waft sends files directly between your own devices and to people near you: peer to peer, end-to-end encrypted, no account, no cloud copy. Someone without Waft can receive through a link or QR code in their browser. Success on the site: a visitor understands that in seconds and downloads the build for their device.

Waft is the reference application for PeerDrop. Another developer should be able to build the same transfer experience with PeerDrop’s public interfaces. Waft owns the choices people make about devices, files and notifications.

## Positioning

Your devices and nearby people, direct and with no account (BRAND.md). Privacy and speed come second; speed is discovered, never the headline. Never "AirDrop for …".

## Capabilities and Constraints

- Platforms shipped: Windows (.exe), Android (APK), macOS (universal .dmg), Linux (AppImage/.deb); browser receive at `/receive`.
- Pair your own devices once (My devices), Nearby shows people in the same room, share links / QR for anyone else. Transfers are peer to peer over iroh, encrypted end to end; Waft keeps no copy.
- Free and open source (MIT OR Apache-2.0). Installers are not signed with a paid certificate; macOS is not notarized.
- Release links resolve at runtime from the GitHub releases API.

## Brand Commitments

Binding, owned by the brand thread (`docs/brand/`, do not edit there):

- Name Waft; wordmark lowercase `waft`, Plus Jakarta Sans 800.
- Plus Jakarta Sans for all type.
- Colours from `docs/brand/tokens.css` only: periwinkle `#6f7cf7`, mint `#4fd1b8`, the 155° gradient for icon and hero areas, `--primary` for buttons/links. No orange or coral; no flat sky blue with a white paper plane.
- Mark: the dandelion seed (crop / gap / seed). No paper plane as logo, no cloud.
- Voice: calm, airy, friendly, short plain sentences, no hype words.

## Evidence on Hand

Brand assets in `docs/brand/assets/` (mark, lockups, social image). No testimonials, user counts, press or benchmarks exist; do not invent any.

## Product Principles

1. Show the send, don't describe it: a file leaving one device and landing on another is the whole story.
2. Calm over hype: motion is a breeze, not a fireworks show.
3. Honest about state: unsigned installers and release candidates are said plainly.
4. The download for this visitor's device is always one step away.

## Accessibility & Inclusion

WCAG 2.2 AA (contrast table in BRAND.md). Motion must respect `prefers-reduced-motion`.
