# Exact, Nitro UI and Effect: should Waft use them?

Researched 2026-12-03. The question: "react exact vs nitro and what we have currently … or even TypeScript Effect", with the video below as the trigger.

## TL;DR

"React exact vs nitro" is the video's comparison: **Expo's Exact** vs **Margelo's Nitro UI**. Both are new native-app frameworks (React Native's space), not web frameworks, and neither is nitro.build.

| Candidate               | Verdict                        | Why, in one line                                                                                                                                                                                     |
| ----------------------- | ------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Exact** (Expo)        | **Not now**                    | Pre-1.0, no packaged release, Windows "early", and no React: adopting it means rewriting every screen in its own UI language. Worth watching, because it runs Rust natively and Waft's core is Rust. |
| **Nitro UI** (Margelo)  | **Never, for the current app** | iOS and Android only, so it cannot replace Tauri on desktop or the browser build. Waft has no React Native code to speed up.                                                                         |
| **Effect** (TypeScript) | **Not now**                    | Its strengths (typed errors, retries, resources, concurrency) are what `waft-core` already does in Rust. The TypeScript side is a thin view layer that would not use them.                           |
| nitro.build (UnJS)      | **Never, as things stand**     | A server toolkit; Waft has no server and ships static assets.                                                                                                                                        |

All four are MIT, so licence is not a blocker for any of them.

## The video

- **Title:** I Tried NitroUI: Is It Better Than Expo's Exact?
- **Channel:** Code with Beto ([channel](https://www.youtube.com/channel/UCh247h68vszOMA_OWpGEa5g)), published 2026-12-03
- **URL:** https://youtu.be/ZoVVEPBopmA

Description, verbatim:

> 📱 Control your Mac from your iPhone. Download Nimvo: https://nimvo.cwb.sh
>
> I tried NitroUI a new framework that runs React on the main thread, then ran the same chat app in NitroUI, Expo's Exact and React Native on a real iPhone and a real Pixel to see which one is actually faster.
>
> Resources mentioned 📊 My benchmark runs (iPhone Duo and Pixel 8a): https://github.com/betomoedano/rn-vs-exact-chat/tree/duo-and-pixel-8a-runs 🙌 Jérémy Magrin's original benchmark (apps and method): https://github.com/magrinj/rn-vs-exact-chat Jérémy's post: https://x.com/jeremy_mgr/status/2128142148709032373
>
> 🎥 How Marc Rousavy built Margelo: https://youtu.be/0A4aehDmOXk
>
> My Products • Pro Access: Lifetime access to my MCP, courses for building apps, premium articles, and real app source code in my GitHub organization → https://cwb.sh/pro?r=yt • Book: From Idea to App Store with Coding Agents → https://cwb.sh/book?r=yt
>
> Apps I Built • Nimvo: Control your Mac from anywhere with your iPhone → https://nimvo.cwb.sh • Oyelo: Turn articles and text into audio → https://cwb.sh/oyelo • Inkigo: Preview AI tattoo designs on your skin → https://cwb.sh/inkigo-ios?r=yt
>
> Free Resources • Blog: Tutorials and guides on AI and app development → https://codewithbeto.dev/blog • Newsletter: Get my latest lessons and discoveries in your inbox → https://cwb.sh/newsletter?r=yt • Discord: Build and learn with the community → https://cwb.sh/discord?r=yt
>
> Support My Work • Become a channel member → https://cwb.sh/join
>
> Socials • Substack: https://codewithbeto.substack.com • X: https://cwb.sh/x?r=yt • LinkedIn: https://cwb.sh/in?r=yt • GitHub: https://cwb.sh/gh?r=yt • Instagram: https://cwb.sh/insta?r=yt • TikTok: https://cwb.sh/tiktok?r=yt • Threads: https://cwb.sh/threads?r=yt • Bluesky: https://cwb.sh/bsky?r=yt • Facebook: https://cwb.sh/fb?r=yt
>
> Timestamps 00:00 Intro 00:58 Why NitroUI exists 01:41 What NitroUI is built on 01:58 How Exact is different 02:25 Nimvo: control your Mac from your iPhone 03:00 Creating your first NitroUI app 04:46 Hello World, native tabs and hot reload 05:51 Layout and style props 06:54 Animations and gestures 07:42 Same app, three frameworks 08:13 Round 1: Launch time 09:21 Round 2: App size 09:43 Round 3: Memory and CPU 10:17 Round 4: Scrolling 10:45 The scorecard 11:13 Why React Native didn't lose 11:47 So which one is better?
>
> #NitroUI #ReactNative #Expo

Links in the description, technical ones first:

- https://github.com/betomoedano/rn-vs-exact-chat/tree/duo-and-pixel-8a-runs: the video's benchmark runs
- https://github.com/magrinj/rn-vs-exact-chat: the original benchmark (apps and method)
- https://x.com/jeremy_mgr/status/2128142148709032373: the benchmark author's post
- https://youtu.be/0A4aehDmOXk: "How Marc Rousavy built Margelo"
- Promotional: https://nimvo.cwb.sh, https://cwb.sh/pro?r=yt, https://cwb.sh/book?r=yt, https://cwb.sh/oyelo, https://cwb.sh/inkigo-ios?r=yt, https://codewithbeto.dev/blog, https://cwb.sh/newsletter?r=yt, https://cwb.sh/discord?r=yt, https://cwb.sh/join
- Socials: https://codewithbeto.substack.com, https://cwb.sh/x?r=yt, https://cwb.sh/in?r=yt, https://cwb.sh/gh?r=yt, https://cwb.sh/insta?r=yt, https://cwb.sh/tiktok?r=yt, https://cwb.sh/threads?r=yt, https://cwb.sh/bsky?r=yt, https://cwb.sh/fb?r=yt

I did not watch the video or read its transcript (the caption download came back empty). The facts below come from the projects' own repositories and the benchmark repo it links.

### What "react exact" means

It is **Exact**, Expo's new framework ([expo/exact](https://github.com/expo/exact)). The title says "Expo's Exact", and the linked benchmark is called "React Native vs Exact vs Nitro UI" ([benchmark README](https://github.com/magrinj/rn-vs-exact-chat)). "Nitro" is **Nitro UI** by Margelo ([nitro-ui.com](https://nitro-ui.com)), not nitro.build. "React" is in the phrase because the video compares both against React Native. Exact itself has no React layer (see below).

### What the benchmark found

Source: one chat app, built three times by a coding agent and measured on one iPhone 17 Pro in Release builds ([benchmark README](https://github.com/magrinj/rn-vs-exact-chat)):

| Measure                      | React Native (Expo SDK 58) | Exact      | Nitro UI 0.2.1 |
| ---------------------------- | -------------------------- | ---------- | -------------- |
| Installed size               | 54 MB                      | 37 MB      | 25 MB          |
| Cold start, messages visible | 250 ms                     | 150 ms     | 110 ms         |
| Idle memory                  | 53 → 62 MB                 | 20 → 23 MB | 57 → 62 MB     |
| Idle CPU                     | 2.8–3.0%                   | 2.9%       | 1.4–1.5%       |

These are one-app, one-phone results, often from a single run. They compare mobile frameworks with each other; none of them measures a Tauri app.

## What Waft has now

- **App UI:** a Vite + React SPA (`react ^18.2.0`, `react-router-dom ^7.12.0` used as a client router, `vite ^8.0.2`, Tailwind 4, coss/Base UI) in a Tauri 2 shell ([package.json](../../package.json), [ADR 0001](../adr/0001-stack.md)). About 14,400 lines of TS/TSX under `src/`.
- **Browser build:** the same UI with the core compiled to wasm (`crates/waft-web`, `pnpm build:web`), served at `usewaft.app/receive`. It is relay-only and can't do Nearby ([ADR 0001](../adr/0001-stack.md)).
- **Core:** `crates/waft-core`, about 17,800 lines of Rust across the crates, on iroh. It owns all state and logic: transfers, outbox retries, contacts, Nearby, history, settings, pairing, LocalSend and Wormhole interop ([AGENTS.md](../../AGENTS.md), [ADR 0003](../adr/0003-deep-modules-and-typed-bridge.md)).
- **Typed bridge:** `src/core` is the UI's only way into the core. `bindings.ts` is generated from Rust types by specta (`pnpm bindings`); `WaftClient` hides whether the Tauri or the wasm adapter is underneath. Errors are `CoreError` and events are `CoreUpdate` variants.
- **Site:** `site/` is Astro 7, deployed to Cloudflare by `wrangler deploy` ([site/package.json](../../site/package.json)).
- **No server code.** `site/wrangler.jsonc` has only an `assets` directory and no `main` script, so the Worker serves static files. No other Worker, function or server file is tracked (`git ls-files` search for worker/functions/server/wrangler found only `site/wrangler.jsonc`). Devices talk peer to peer over iroh, falling back to relays (`crates/waft-core/src/net.rs`).

So the TypeScript side displays state and forwards requests. There is no SSR, no API, and no business logic in TypeScript that a framework could take over.

## Exact (Expo)

**What it is.** "Agent Native, Rust based, high performance way to build apps on web, iOS, macOS, Android, Linux and other platforms" ([repo](https://github.com/expo/exact)). The UI is written in **Contract**, its own typed declarative language; data logic is TypeScript, Rust or declared HTTP sources. Native hosts run a compiled plan in Rust on UIKit, AppKit and Android views; the web host is a ~20 KB DOM runtime ([README](https://github.com/expo/exact#readme)).

**Status.** MIT; repo created 2026-11-02. "Exact is pre-1.0 and changes daily. There is no packaged release, API stability guarantee, or backwards-compatibility layer yet — you build from a checkout of this repository." Windows is "Early", with controls painted in Exact's own neutral look rather than Fluent. Out by design: "No JSX or React tier: Nothing runs JavaScript above the data seam." React Native plugins don't work ([README, "What works today"](https://github.com/expo/exact#what-works-today-and-what-doesnt-yet)). The quick start targets macOS on Apple Silicon; Windows supports the web dev loop and the Windows host ([README](https://github.com/expo/exact#readme)).

**Against Waft.**

- _Problem it solves:_ one native UI per platform, fast cold starts, small web bundles. Waft's complaints are not about any of those today.
- _The interesting part:_ Rust data modules. In principle `waft-core` could sit behind Contract the way it sits behind specta today, and the shell would be native views instead of a webview. That is the only candidate here that fits Waft's Rust-first design.
- _Cost:_ rewrite all ~14,400 lines of React UI in Contract, drop coss/Base UI and motion, and replace Tauri's plugins (dialog, clipboard, updater, Android service). Windows, Waft's first platform, is the least finished host. Whether iroh runs inside an Exact Rust module on every host is unverified.
- _Lock-in:_ high. Contract is used by nothing else.

**Verdict: not now.** What would change it: a tagged 1.0, Windows marked "Works", and a small spike showing `waft-core` (iroh plus Android networking) running as an Exact Rust module on Windows and Android.

## Nitro UI (Margelo)

**What it is.** "Build native iOS and Android apps with React and TypeScript." React renders real UIKit and Android views synchronously on the main thread; native code is called through Nitro Modules bindings generated from TypeScript specs; layout uses Lynx Starlight or Yoga ([repo](https://github.com/margelo/nitro-ui), [docs](https://nitro-ui.com/docs)). Android and iOS folders are checked in; there is no Continuous Native Generation ([docs](https://nitro-ui.com/docs)).

**Status.** MIT; repo created 2026-09-16; npm `nitro-ui-core` is at 0.3.0 ([npm](https://www.npmjs.com/package/nitro-ui-core)). iOS builds need an Apple Silicon Mac with Xcode 27 ([README](https://github.com/margelo/nitro-ui#quick-start)). It has a migration skill for React Native and Expo apps.

**Against Waft.**

- _Problem it solves:_ React Native's async render and bridge overhead. Waft does not use React Native.
- _Platforms:_ iOS and Android only. Waft ships Windows first, plus a browser build ([ADR 0001](../adr/0001-stack.md)). Nitro UI would add a second UI stack beside Tauri, not replace it.
- _Reuse:_ it is React, but its own components (`View`, `Text` from `nitro-ui-renderer`), not DOM. Waft's Tailwind + Base UI screens would not carry over. The Rust core would have to be wrapped in Swift/Kotlin Nitro modules.

**Verdict: never, for the current app.** What would change it: Waft dropping desktop and web to become a mobile-only app, or Tauri's Android/iOS support proving unworkable. Even then, compare it with Exact first, since Exact also covers desktop and web.

## Effect (TypeScript)

**What it is.** "Build production-ready applications in TypeScript" ([repo](https://github.com/Effect-TS/effect)): a standard library and runtime for typed errors, dependency injection (services, layers), resource scopes, retries and schedules, fibers and concurrency, streams, Schema, and an HTTP/RPC/cluster ecosystem ([docs](https://effect.website/docs/v3/getting-started)).

**Status.** MIT. **Effect 4.0** shipped as a ground-up rewrite on 2026-09-30; npm `effect@latest` is 4.2.0 (2026-12-02). The release reports a minimal program of 7.1 kB min+gzip (3.x: 35.6 kB) and a core package with zero external dependencies. 4.x gets bug fixes until Sep 2031. Some newer modules are still tagged `@stability unstable` or `experimental` ([Effect 4.0 release](https://effect.website/blog/releases/effect/40), [npm](https://www.npmjs.com/package/effect)).

**Against Waft.**

- _Problem it solves:_ error handling, retries, cancellation and concurrency in TypeScript. In Waft those live in Rust: Outbox retries, transfer cancellation and typed `CoreError` are all in `waft-core` ([ADR 0003](../adr/0003-deep-modules-and-typed-bridge.md)). The TypeScript bridge already receives typed errors from specta.
- _What's left for it:_ `WaftClient` and the adapters (~1,950 lines in `src/core`). Wrapping promise calls in `Effect` there would add a layer without removing a bug class.
- _Cost:_ small bundle at the bottom, but the learning cost is the real price. Every contributor (and agent) has to read generator-style `Effect.gen` code, and it spreads across call sites.
- _Lock-in:_ moderate; once Effect types are on public signatures, removing it touches everything.

**Verdict: not now.** What would change it: Waft gaining real TypeScript logic, for example a server (signalling, push or a relay control plane on Workers) where Effect's HTTP, Schema and retry modules would carry their weight. Revisit then.

## nitro.build (UnJS), for completeness

Nitro v3 builds servers: file-based API routes, any `fetch`-style framework as the entry, and "25+" deploy targets ([nitro.build](https://nitro.build)). The npm `nitro` package is still a v3 release candidate (`3.0.261103-rc`, 2026-11-03); `nitropack` 2.14.0 is the v2 line ([npm](https://www.npmjs.com/package/nitro)). MIT. Waft runs inside Tauri from static files and its site is static assets on Cloudflare, so there is nothing for server routes or SSR to do. **Never, as things stand**; revisit only if Waft gets a server of its own.

## Sources

- Video: https://youtu.be/ZoVVEPBopmA
- Benchmark: https://github.com/magrinj/rn-vs-exact-chat (README; `exact-app/package.json`, `nitro-ui/package.json`)
- Exact: https://github.com/expo/exact (README, GitHub API metadata: MIT, created 2026-11-02); docs https://exact.expo.dev
- Nitro UI: https://nitro-ui.com, https://nitro-ui.com/docs, https://github.com/margelo/nitro-ui (MIT), https://www.npmjs.com/package/nitro-ui-core
- Nitro Modules: https://github.com/mrousavy/nitro, https://nitro.margelo.com
- Effect: https://effect.website, https://effect.website/blog/releases/effect/40, https://github.com/Effect-TS/effect (MIT), https://www.npmjs.com/package/effect
- nitro.build: https://nitro.build, https://github.com/nitrojs/nitro, https://www.npmjs.com/package/nitro
- Waft: [package.json](../../package.json), [site/package.json](../../site/package.json), [site/wrangler.jsonc](../../site/wrangler.jsonc), [ADR 0001](../adr/0001-stack.md), [ADR 0003](../adr/0003-deep-modules-and-typed-bridge.md), [AGENTS.md](../../AGENTS.md)
