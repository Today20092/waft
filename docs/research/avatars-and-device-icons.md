# Avatars and device icons for Waft

Question: how can Waft draw devices and people more warmly than initials on a coloured circle, with nothing that breaks the MIT OR Apache-2.0 licence (ADR 0002), without network calls (the wasm web app included), and at a small size cost?

Researched 2026-12-02 against `@phosphor-icons/react` 2.1.10 (installed), `@dicebear/core` 11.2.0 and `@dicebear/styles` 11.2.0, `boring-avatars` 2.0.4, `facehash` 0.1.0, `jdenticon` 3.3.0 and `minidenticons` 4.2.1. Sources: npm registry metadata (`npm view`), the published tarballs (`npm pack`), and each project's LICENSE through the GitHub API. Sizes are my own measurements: minified ESM bundled with esbuild, React left external, `gzip -9`.

**Short answer:** device icons come from Phosphor, which is already installed, at about 3 kB gzipped. People keep their initials by default. Add an optional picker of about 12 Fluent Emoji Flat faces (MIT, about 1.1 kB gzipped each), saved through the existing photo path so they sync with no core change. If the owner wants a generated face for everyone, use DiceBear `core/lite` with a CC0 style such as Thumbs (about 15 kB gzipped). Avoid Facehash: its licence is unclear.

## What Waft has today

- `src/components/sections/ContactFace.tsx`: a pastel fill picked from a hash of the name, two initials, or `contact.photo` as an `<img>`.
- `photo` crosses the bridge as a string on `Contact` and `NearbyDevice` (`src/core/bindings.ts`). `src/lib/photo.ts` `squarePhoto()` turns any image into a 256 px JPEG data URL.
- `DeviceKind` is `phone | tablet | browser | computer`, with `computer` as the fallback (`crates/waft-core/src/platform.rs:22`).
- **Gap:** only `NearbyDevice` carries `deviceKind`. `Contact` has `kind: "myDevice" | "person"` but no device kind, so a paired device can't pick its icon until the core adds `deviceKind` to `Contact`. That change crosses the bridge, so it needs `pnpm bindings`.

## 1. Device icons

Phosphor ships each of these as a React component in six weights: `thin | light | regular | bold | fill | duotone` (`IconWeight` in `node_modules/@phosphor-icons/react/dist/lib/*.d.ts`). Licence: MIT ([LICENSE](https://github.com/phosphor-icons/react/blob/HEAD/LICENSE)).

| Kind     | Phosphor options (in `dist/csr`)                            | gz per icon* |
| -------- | ----------------------------------------------------------- | ------------ |
| Computer | `Laptop`, `Desktop`, `DesktopTower`, `Monitor`              | 0.7 kB       |
| Phone    | `DeviceMobile`, `DeviceMobileCamera`, `DeviceMobileSpeaker` | 0.6 kB       |
| Tablet   | `DeviceTablet`, `DeviceTabletCamera`, `DeviceTabletSpeaker` | 0.6 kB       |
| Browser  | `GlobeSimple`, `Globe`, `Browser`, `AppWindow`              | 0.6–1.5 kB   |
| Several  | `Devices`                                                   |              |

\* The gzipped `dist/defs/<Icon>.es.js`, which holds all six weights.

Lucide (ISC, [LICENSE](https://github.com/lucide-icons/lucide/blob/HEAD/LICENSE)) has `laptop`, `monitor`, `smartphone`, `tablet`, `globe`, `app-window` and `monitor-smartphone`. Tabler (MIT) has `device-laptop`, `device-desktop`, `device-mobile`, `device-tablet`, `browser`, `world`, `devices` and `device-imac`, plus filled phone and tablet. Neither adds a shape Phosphor lacks, and neither has Phosphor's duotone weight. **No new dependency is needed.**

## 2. Generated avatars

| Library                                            | Licence                                                                                                                                                                                                                       | gz (measured)                                                                | Offline SVG                                                                             | Deterministic                      | React                                                                    | Last release                                                                          | Look                                                                                                                                                       |
| -------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------- | --------------------------------------------------------------------------------------- | ---------------------------------- | ------------------------------------------------------------------------ | ------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **DiceBear** `@dicebear/core` + `@dicebear/styles` | Code MIT ([core](https://github.com/dicebear/dicebear/blob/HEAD/LICENSE)). Each style has its own licence ([styles LICENSE.md](https://github.com/dicebear/styles/blob/HEAD/LICENSE.md)), see below                           | `core/lite` + Thumbs: **15.4 kB**. Full core: 33.7 kB. Style JSON: 0.8–98 kB | Yes. No `fetch(` in the bundle. The style JSON's `$id`/`$schema` URLs are metadata only | Yes. Same seed, same SVG (checked) | None. `new Avatar(new Style(def), { seed }).toDataUri()` into an `<img>` | 11.2.0 on 2026-12-02. v11.0.0 came out 2026-11-25; the 9.x line is at 9.4.3 (2026-07) | Depends on the style. Many are warm and playful                                                                                                            |
| **boring-avatars**                                 | MIT ([LICENSE](https://github.com/boringdesigners/boring-avatars/blob/HEAD/LICENSE))                                                                                                                                          | **3.0 kB**                                                                   | Yes                                                                                     | Yes, from `name`                   | `<Avatar name variant colors />`, peer `react >=18`                      | 2.0.4 on 2025-09-28                                                                   | Abstract (`marble`, `beam`, `pixel`, `sunset`, `ring`, `bauhaus`). `beam` is a simple smiling face. Takes a custom palette, so it can reuse Waft's pastels |
| **Facehash**                                       | ⚠ **Unclear.** npm and `packages/facehash/package.json` say MIT, but neither the tarball nor the package folder has a LICENSE, and the repo root is [AGPL-3.0](https://github.com/cossistantcom/cossistant/blob/HEAD/LICENSE) | 3.1 kB                                                                       | Yes (CSS faces)                                                                         | Yes, from `name`                   | `<Facehash name />`, optional `next` peer                                | 0.1.0 on 2026-02-14, one release                                                      | Cute 3D faces that blink, closest to "playful". Don't ship until the owner gets a LICENSE file from upstream                                               |
| **jdenticon**                                      | MIT ([LICENSE](https://github.com/dmester/jdenticon/blob/HEAD/LICENSE))                                                                                                                                                       | 3.0 kB                                                                       | Yes (`toSvg`)                                                                           | Yes                                | None (`toSvg` string)                                                    | 3.3.0 on 2024-05-10                                                                   | Geometric identicon. Cold, reads as a hash                                                                                                                 |
| **minidenticons**                                  | MIT ([LICENSE](https://github.com/laurentpayot/minidenticons/blob/HEAD/LICENSE))                                                                                                                                              | 0.7 kB                                                                       | Yes                                                                                     | Yes                                | None (SVG string)                                                        | 4.2.1 on 2024-03-01                                                                   | Pixel identicon in pastels. Tidy, but impersonal                                                                                                           |

### DiceBear styles by licence

From `LICENSE.md` in `@dicebear/styles` 11.2.0. Each style's JSON repeats its licence in `meta.license`. The number in brackets is the style's gzipped JSON.

- **CC0 1.0, safe to bundle (50 styles).** Faces and creatures that suit Waft: Thumbs (1.7 kB), Bears (11.9), Cats (5.2), Dogs (7.6), Critters (4.8), Sprouts (5.3), Moods (3.6), Line Face (1.1), Initial Face (1.4), Lorelei (36.7), Lorelei Neutral (10.4), Notionists (62.3), Notionists Neutral (9.5), Open Peeps (93.5), Pixel Art (4.9), Voxel Bot (2.9). The rest are abstract: Shapes, Rings, Glass, Marbles, Blobs, Waves, Initials, Identicon and others, mostly 1–3 kB.
- **MIT:** Icons (Bootstrap Icons, 30.1 kB).
- **CC BY 4.0, ships only with credit (14 styles).** Adventurer, Adventurer Neutral, Big Ears, Big Ears Neutral, Big Smile, Croodles, Croodles Neutral, Dylan, Fun Emoji, Glyphs, Micah, Miniavs, Personas, Toon Head. Each needs the artist, the source and the licence named in the app's notices.
- **⚠ "Free for personal and commercial use" (custom terms, not an OSI licence):** Avataaars, Avataaars Neutral, Bottts, Bottts Neutral (Pablo Stanley). Avoid them.

## 3. Emoji and illustrated sets

| Set                          | Licence                                                                                                  | Weight of a picked set                                                                                                                         | Notes                                                                                                                   |
| ---------------------------- | -------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| **Fluent Emoji** (Microsoft) | MIT ([LICENSE](https://github.com/microsoft/fluentui-emoji/blob/HEAD/LICENSE))                           | Flat SVGs are 1.9–3.4 kB each, **0.9–1.4 kB gzipped** (6 animal faces: 16.0 kB raw, 5.8 kB gzipped as one file). The 3D PNGs are 34–44 kB each | Self-contained SVGs with no external refs (checked). Soft and rounded, close to the Apple feel. Flat is the one to ship |
| **Noto Emoji** (Google)      | Images and tools Apache-2.0, fonts OFL-1.1 ([README](https://github.com/googlefonts/noto-emoji#license)) | `2D/svg` files are about 4.7–6.3 kB each (fox, robot)                                                                                          | Fine to bundle. Busier than Fluent Flat                                                                                 |
| **OpenMoji**                 | ⚠ Graphics **CC BY-SA 4.0**, code LGPL-3.0 ([README](https://github.com/hfg-gmuend/openmoji#license))    | n/a                                                                                                                                            | Share-alike could reach derived artwork. Don't bundle                                                                   |

## 4. Recommendation for Waft

**Device icons: Phosphor, `weight="duotone"`, on the existing pastel fill.** Duotone adds a light tint behind the outline, which looks friendlier than plain `regular`.

| `DeviceKind` | Icon               |
| ------------ | ------------------ |
| `computer`   | `LaptopIcon`       |
| `phone`      | `DeviceMobileIcon` |
| `tablet`     | `DeviceTabletIcon` |
| `browser`    | `GlobeSimpleIcon`  |

`Laptop` covers desktops as well, since the core doesn't tell them apart. `GlobeSimple` reads as "web" at 24 px better than `Browser`'s window frame does. Cost: about 3 kB gzipped, licence MIT, no new dependency.

**People: keep initials by default and add a picker.** In a send flow the initials tell you whose device it is, and a generated face hides that. The picker offers about 12 Fluent Emoji **Flat** faces (MIT; credit "Fluent Emoji © Microsoft, MIT" in the licence notices), copied into `src/assets/avatars/`. Cost: about 13 kB gzipped, loaded lazily with the picker. The chosen SVG goes through `squarePhoto()` and is stored as `photo`. That path already persists, syncs to peers and renders in `ContactFace`, so the core needs no change.

**If the owner wants a generated face for everyone:** use `@dicebear/core/lite` + `@dicebear/styles/thumbs.json` (code MIT, style CC0 1.0), seeded with the device id. It adds about 15 kB gzipped. Swap Thumbs for Bears, Cats or Dogs (CC0) if a creature suits better, at +5–12 kB. boring-avatars `beam` with Waft's palette is the 3 kB alternative, but it looks more abstract.

**Sketch of `ContactFace` (no change made):**

1. Show `photo` if set (a real photo or a picked emoji): no change.
2. Else, for a device (a Nearby device, or a contact with `kind === "myDevice"` once the core carries `deviceKind`), show the Phosphor icon for its kind at about `size * 0.45` on the same `fillFor(name)` circle, in `text-*-900` with duotone.
3. Else, show initials as today. Optionally, a DiceBear Thumbs SVG from `toDataUri()` in the same `<img>` slot, memoised on the seed.
4. Presence, the selection check and the progress ring stay as they are.

**Caveats**

- `Contact` has no `deviceKind`, so paired devices fall back to the Computer icon until the core adds it.
- Facehash would fit the playful brief best, but its published package has no LICENSE file and its repo is AGPL. Ask upstream before using it.
- DiceBear v11 is a week old (2026-11-25). Pin the exact version.
- Not checked: how the newest CC0 DiceBear styles (Bears, Cats, Dogs, Sprouts) actually look, and Fluent Emoji's trademark guidance beyond the MIT licence.
