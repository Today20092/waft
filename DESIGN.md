---

name: Waft (usewaft.app)
description: Send files to your devices and the people near you. Directly, privately, no account.
colors:
periwinkle: "#6f7cf7"
mint: "#4fd1b8"
primary: "#5562e8"
primary-foreground: "#ffffff"
background: "#f7f8ff"
foreground: "#1b1f3b"
card: "#ffffff"
muted-foreground: "#5a5f7d"
border: "#e0e3f5"
ring: "#6f7cf7"
success: "#127a66"
ink: "#1b1f3b"
on-gradient: "#ffffff"
surface-tint: "color-mix(in oklab, #6f7cf7 9%, #f7f8ff)"
device: "#1b1f3b"
card-edge: "transparent"
primary-dark: "#8b95ff"
primary-foreground-dark: "#12142a"
background-dark: "#12142a"
foreground-dark: "#eef0ff"
card-dark: "#1a1d38"
muted-foreground-dark: "#a3a8cc"
border-dark: "#2c3060"
ring-dark: "#8b95ff"
success-dark: "#4fd1b8"
surface-tint-dark: "color-mix(in oklab, #6f7cf7 10%, #12142a)"
device-dark: "color-mix(in oklab, #a3a8cc 35%, #12142a)"
card-edge-dark: "#2c3060"
typography:
display:
fontFamily: "Plus Jakarta Sans, ui-sans-serif, system-ui, sans-serif"
fontSize: "clamp(2.6rem, 5vw, 4.25rem)"
fontWeight: 800
lineHeight: 1.04
letterSpacing: "-0.035em"
headline:
fontFamily: "Plus Jakarta Sans, ui-sans-serif, system-ui, sans-serif"
fontSize: "clamp(2rem, 4.5vw, 3rem)"
fontWeight: 800
lineHeight: 1.15
letterSpacing: "-0.025em"
title:
fontFamily: "Plus Jakarta Sans, ui-sans-serif, system-ui, sans-serif"
fontSize: "clamp(1.375rem, 2.4vw, 1.75rem)"
fontWeight: 800
lineHeight: 1.15
letterSpacing: "-0.025em"
lede:
fontFamily: "Plus Jakarta Sans, ui-sans-serif, system-ui, sans-serif"
fontSize: "clamp(1.2rem, 1.8vw, 1.45rem)"
fontWeight: 400
lineHeight: 1.6
body-large:
fontFamily: "Plus Jakarta Sans, ui-sans-serif, system-ui, sans-serif"
fontSize: "1.125rem"
fontWeight: 400
lineHeight: 1.6
body:
fontFamily: "Plus Jakarta Sans, ui-sans-serif, system-ui, sans-serif"
fontSize: "1.0625rem"
fontWeight: 400
lineHeight: 1.6
label:
fontFamily: "Plus Jakarta Sans, ui-sans-serif, system-ui, sans-serif"
fontSize: "0.9375rem"
fontWeight: 600
lineHeight: 1.35
badge:
fontFamily: "Plus Jakarta Sans, ui-sans-serif, system-ui, sans-serif"
fontSize: "0.8125rem"
fontWeight: 700
wordmark:
fontFamily: "Plus Jakarta Sans, ui-sans-serif, system-ui, sans-serif"
fontSize: "1.5rem"
fontWeight: 800
letterSpacing: "-0.02em"
rounded:
field: "0.4rem"
focus: "4px"
form: "1rem"
tile: "1.15rem"
card: "1.25rem"
panel: "2rem"
pill: "999px"
circle: "50%"
spacing:
gutter: "clamp(1rem, 4vw, 2rem)"
grid-gap: "1rem"
reading-width: "42rem"
page-width: "72rem"
section-top: "clamp(4rem, 10vw, 7.5rem)"
section-head-bottom: "clamp(2rem, 5vw, 3.5rem)"
panel-padding: "clamp(1.5rem, 6vw, 4.5rem)"
components:
button-primary:
backgroundColor: "{colors.primary}"
textColor: "{colors.primary-foreground}"
typography: "{typography.body}"
rounded: "{rounded.pill}"
padding: "0.8rem 1.5rem"
button-primary-hover:
backgroundColor: "color-mix(in oklab, #5562e8 88%, #1b1f3b)"
textColor: "{colors.primary-foreground}"
rounded: "{rounded.pill}"
text-link:
textColor: "{colors.primary}"
typography: "{typography.body}"
nav-link:
textColor: "{colors.foreground}"
typography: "{typography.label}"
rounded: "{rounded.pill}"
padding: "0 0.75rem"
height: "2.75rem"
nav-link-hover:
backgroundColor: "{colors.surface-tint}"
textColor: "{colors.foreground}"
rounded: "{rounded.pill}"
download-card:
backgroundColor: "{colors.card}"
textColor: "{colors.foreground}"
rounded: "{rounded.card}"
padding: "1.25rem 1.25rem 1.25rem 1.5rem"
download-card-browser:
backgroundColor: "{colors.surface-tint}"
textColor: "{colors.foreground}"
rounded: "{rounded.card}"
padding: "1.25rem 1.25rem 1.25rem 1.5rem"
this-device-badge:
textColor: "{colors.ink}"
typography: "{typography.badge}"
rounded: "{rounded.pill}"
padding: "0.1rem 0.6rem"
panel:
backgroundColor: "{colors.surface-tint}"
rounded: "{rounded.panel}"
padding: "{spacing.panel-padding}"
pause-control:
textColor: "{colors.ink}"
rounded: "{rounded.circle}"
size: "2.75rem"
---

# Design System: Waft (usewaft.app)

Scope: this file covers the marketing site in `site/` (usewaft.app). The app UI in `src/` has its own components (coss/Base UI) and is not documented here; the site borrows the app's springs and draws the app's sheets, but does not import its components. Brand tokens are copied from `docs/brand/tokens.css`, which the brand thread owns; `docs/brand/BRAND.md` binds everything below.

## Overview

**Creative North Star: "The App, Playing Itself"**

The site explains Waft by showing it working. Instead of headline plus three feature cards, the app's own surfaces appear at poster scale: a Send sheet on a laptop, a receiving phone, a file carried across on a visible path, a progress ring snapping to done. Every picture is drawn in code from the same tokens as the text around it, so illustration and interface read as one material.

The ground is a pale periwinkle wash (deep navy in dark mode). White sheets sit on it with a soft, blue-tinted shadow. The 155° periwinkle-to-mint gradient is the one loud surface, saved for the hero field and the file itself. Type is Plus Jakarta Sans throughout, heavy (800) and tightly tracked for headlines, quiet at 400 for body. Motion is a breeze with mass: the app's three springs, never linear tweens for things that move, and every moving part has a destination.

Density is low. Few words per band, one pictogram per idea, generous air above headings. Calm over hype is a brand rule (BRAND.md voice), and it shows as restraint in colour and motion, not in scale: headlines and illustrations are big.

**Key Characteristics:**

- App sheets at poster scale, in device bezels, as the page's illustrations.
- One gradient (periwinkle → mint, 155°), reserved for the hero field, the file and small brand marks.
- Mint means connected, landed, sent. Nothing else.
- Plus Jakarta Sans only; 800 for every heading, 400 for reading.
- The app's springs (smooth, snappy, bouncy) as CSS `linear()` easings.
- Reduced motion shows the finished frame; loops over 5 s get a pause button and stop off screen.
- Phosphor icons, regular for UI, duotone for illustrated objects.

## Colors

A cool, near-monochrome periwinkle world with one mint accent for success, and a single gradient that joins the two.

### Primary

- **Brand Periwinkle** (`periwinkle`): the icon colour. Gradient start, focus ring in light mode, dotted route tints, the "This device" outline. Never text: white on it is only 3.6:1.
- **Action Periwinkle** (`primary` / `primary-dark`): buttons, links, icon fills inside sheets and nodes, the recipient row highlight (mixed 14% into `card`). Darkened in light mode so white text passes AA; lifted to `#8b95ff` in dark mode with navy text on it.

### Secondary

- **Seed Mint** (`mint`): gradient end, the phone's progress ring, the "hit" stroke on a route node when a file lands, text selection (40% mix). As a fill or stroke only.
- **Deep Mint** (`success` / `success-dark`): "Sent" and "Saved to Photos" text and check icons. Mint itself in dark mode.

### Neutral

- **Pale Periwinkle Ground** (`background` / `background-dark`): the page. Dark is a deep navy, not black.
- **Sheet White** (`card` / `card-dark`): every sheet, card, node and tile.
- **Brand Ink** (`foreground` / `foreground-dark`): text. `ink` stays `#1b1f3b` in both themes for marks that sit on brand colour (the "This device" badge, the pause control).
- **Slate Lavender** (`muted-foreground` / `muted-foreground-dark`): secondary text, platform icons, the struck-out cloud detour.
- **Hairline** (`border` / `border-dark`): the footer rule, ring track, empty form fields, node strokes.
- **Periwinkle Wash** (`surface-tint` / `surface-tint-dark`): a 9–10% periwinkle tint of the ground. Feature panels, the file row in the Send sheet, nav hover, the browser download card.
- **Bezel** (`device` / `device-dark`): laptop and phone frames in the illustrations; ink in light mode, a muted navy in dark.
- **Card Edge** (`card-edge` / `card-edge-dark`): transparent on light, `border` on dark, where cards are drawn by their edge.
- **On Gradient** (`on-gradient`): white, for marks drawn on the gradient (the flying file in the hero, the file tile glyph).

### Named Rules

**The Tokens-Only Rule.** No new colours. Every value is a brand token or a `color-mix()` of two of them (BRAND.md, `docs/site-structure.md`). Derived surfaces are tints, not hues.

**The One Gradient Rule.** The 155° periwinkle → mint gradient appears on the hero field, the file, small brand marks (the file tile, the "This device" badge, the Direct line) and nowhere else. Never as a section background or a button.

**The Mint Means Landed Rule.** Mint marks arrival: a ring filling, a node hit, "Sent". Don't use it decoratively.

## Typography

**Display Font:** Plus Jakarta Sans (variable 200–800, served by Astro's Fonts API with a metric-matched fallback, `font-display: swap`, preloaded), with `ui-sans-serif, system-ui, sans-serif`
**Body Font:** the same family.

**Character:** One geometric-humanist family doing everything. Weight carries the hierarchy: 800 headlines with tight negative tracking feel sturdy and friendly; 400 body at a generous 1.6 line height feels airy.

### Hierarchy

- **Display** (`display`): the hero headline only. Moves on load but is never invisible (it is the largest paint).
- **Headline** (`headline`): one per section, inside the section head.
- **Title** (`title`): route names and similar sub-items.
- **Lede** (`lede`): the one line under the hero headline, muted.
- **Body Large** (`body-large`): the short paragraph under a section headline, muted.
- **Body** (`body`): everything else. Reading measure stays under about 34–40ch in short descriptions; section heads cap at 40rem.
- **Label** (`label`): nav links (600), footer links and card notes (400), the free/open-source note.
- **Badge** (`badge`): the "This device" chip.
- **Wordmark** (`wordmark`): lowercase `waft` beside the colour mark in header (1.5rem) and footer (1.25rem).

All headings `text-wrap: balance`; paragraphs `text-wrap: pretty`.

### Named Rules

**The Heavy Heading Rule.** Every heading is weight 800 with negative tracking (−0.025em, −0.035em for display). There is no medium-weight heading tier.

**The No Eyebrow Rule.** Sections open with their headline. No uppercase kickers or labels above it.

## Layout

One container: the page width (`page-width`, 72rem, `min(100% - 2 × gutter, 72rem)`) for every page, the header and the footer, so nothing jumps between pages. Reading text keeps a measure (`reading-width`, 42rem) inside it, left-aligned with the logo; inner pages open with the same page head (h1 `clamp(2.25rem, 5vw, 3.5rem)` 800, muted lede) and use the right-hand column for a contents list, a release index or an aside when there's room (60rem and up). Section rhythm puts more air above a heading than below it (`section-top`, then `section-head-bottom`); the last section adds `clamp(2.5rem, 6vw, 4rem)` below.

The hero is a two-column grid (copy `1fr`, scene `1.2fr`) that stacks at 52rem. Recipients pairs a route map (`1.25fr`) with three labelled rows (`1fr`) whose rows align with the map's nodes; under 52rem the map hides and each row carries its own node on a dotted trunk. Direct sits in a tinted panel; its promises go three-up when the panel's container passes 40rem. Downloads is an `auto-fit` grid (`minmax(14.5rem, 1fr)`, 1rem gap) with the browser option spanning the full width beneath.

Illustrations size in container units (`cqw`) so a scene scales as one picture; the hero scene re-composes under a 34rem container (laptop fills the width, phone overlaps its lower right, fewer and larger items). The header nav drops "How it works" and the footer wraps its links under the mark below 30rem. Tap targets are at least 2.75rem.

## Elevation & Depth

Hybrid, and theme-dependent. In light mode, sheets and cards lift off the pale ground with one soft, blue-tinted two-layer shadow (`shadow-sheet`). In dark mode, interface cards drop the shadow and are drawn by a hairline edge instead (`--card-shadow: none`, `--card-edge: border`), because a shadow on navy reads as mud. Illustrated sheets keep `shadow-sheet` in both themes since they sit on the gradient field, not the page.

### Shadow Vocabulary

- **Sheet** (`0 1px 2px hsl(232 60% 30% / 0.08), 0 12px 32px -8px hsl(232 60% 30% / 0.22)`; dark: `0 1px 2px hsl(235 60% 4% / 0.5), 0 16px 40px -10px hsl(235 60% 4% / 0.7)`): app sheets, device tiles, light-mode cards.
- **Card hover** (`0 1px 2px hsl(var(--shadow-color) / 0.1), 0 18px 40px -10px hsl(var(--shadow-color) / 0.3)`): a download card lifted 3px.
- **Button glow** (`0 1px 2px hsl(var(--shadow-color) / 0.2), 0 8px 20px -6px color-mix(in oklab, var(--primary) 60%, transparent)`; hover widens to `12px 28px` at 70%): the primary pill casts its own colour.
- **Scene drop** (`0 30px 60px -30px color-mix(in oklab, var(--periwinkle) 70%, transparent)`): the hero's gradient field.

### Named Rules

**The One Elevation Rule.** A card gets a shadow or an edge, never both. Light mode uses the shadow; dark mode uses the edge.

**The Tinted Shadow Rule.** Shadows are periwinkle-navy (`--shadow-color`), never neutral black.

## Shapes

Soft and round, nothing sharp. Sizes step up with the object: fields `field` (0.4rem), small forms `form` (1rem), icon tiles `tile` (1.15rem), cards and device ends `card` (1.25rem), panels and the hero field `panel` (2rem; the hero field clamps `1.25rem`–`2rem`). Every button, nav link and chip is a `pill`; route nodes, relay, pause control and avatars are circles. Inside the scaled illustrations radii are in `cqw` and follow the same proportions (laptop screen `2.4cqw` top, phone `4.6cqw`).

Lines are dotted or dashed when they mean a route: round-capped dots (`stroke-dasharray: 1 7`, 2.5px) for paths a file can travel, dashed for the cloud detour Waft does not take. Solid gradient line only for the direct path.

## Components

### Buttons

Tactile and confident: one shape, one colour, a press you can feel.

- **Shape:** full pill (`pill`).
- **Primary:** `primary` fill, `primary-foreground` text, weight 700, `0.8rem 1.5rem`, a leading Phosphor icon at 1.25em, button-glow shadow.
- **Hover / Active:** background mixes 12% foreground in (150ms ease-out), glow widens; on press it scales to 0.96 on the snappy spring (120ms in, `--dur-snappy` back).
- **Text link (secondary action):** `primary` text, weight 600, trailing arrow icon that nudges 0.2em right on the snappy spring; underline on hover. There is no outlined or ghost button.

### Cards / Containers

- **Download card:** `card` on light, `card` + `card-edge` on dark; `card` radius (1.25rem); three-column grid (OS icon 2.25rem in `primary`, name 800 / note, trailing download icon in muted that turns `primary` and drops 2px on hover). Hover lifts 3px on the snappy spring; press scales 0.98.
- **This device:** the visitor's card gets a 2px `periwinkle` outline and a gradient pill badge in `ink`, and springs in once (bouncy) as the grid scrolls into view.
- **Browser card:** full-width, `surface-tint`, no shadow.
- **Panel:** `surface-tint`, `panel` radius, padding `clamp(1.5rem, 6vw, 4.5rem)`; a container for its own scenes.

### Navigation

Header: wordmark left (mark 32px + `waft` 800), links right as pills (600, 0.9375rem, min 2.75rem tall) that take `surface-tint` on hover. GitHub is an icon-only link with an accessible name. The current page's link is tinted (`surface-tint`, `primary` text, `aria-current`). A skip link appears on focus. Footer: a `border` hairline above, the wordmark and tagline, then three link groups (Get Waft, Help, Project) under 800-weight labels, and a licence line. Focus everywhere is a 2px `ring` outline, 3px offset, 4px radius.

### App Sheet (signature)

The page's illustration unit: a `card` sheet with `shadow-sheet`, framed by a `device` bezel (laptop screen with a gradient-shaded base, or phone with a notch). Inside, the app's real anatomy at poster scale: a "Send" header, a file row on `surface-tint` with a gradient tile, a "To" label, recipient rows with duotone `primary` icons, the tapped row tinted 14% `primary`, "Sending" in `primary` turning to "Sent" with a check in `success`. The phone shows a progress ring (`border` track, `mint` fill, round caps) that pops to a check. Content is made up but plausible; the real UI lives in `src/`.

### File in Flight (signature)

A photo file (`FileGlyph` component: a page with a folded corner and a picture on it) is the thing that moves; the dandelion seed stays a logo, not a moving part. It is painted with the gradient, or `on-gradient` white when it crosses the gradient field (with a faint ink drop shadow so it reads when it lands on a white sheet). It always follows one visible path: an arc between sheets in the hero, a dotted route to a node in Recipients, the gradient line in Direct. It lands; the target answers (ring fills, node stroke turns mint and pops on the bouncy spring).

### Route Diagram

A source node (filled `primary`, white icon) and target nodes (`card` circles with `border` stroke and duotone `primary` icons) joined by dotted periwinkle routes. On a phone the same idea becomes a vertical dotted trunk with curved branches into each row's node.

The app draws the same idea where it says where a send is (`SendRoute`): stops in a row for this device, a holder and who it is for, with the stop the send is at outlined in `primary`, a `primary` line behind it and a dashed `border` line ahead. Say where a send is with this picture before a sentence.

### Icons

Phosphor (MIT), extracted path data on a 256 grid via the `Icon` component: `regular` for interface controls (arrows, download, check, pause, platform logos), `duotone` (20% opacity fill layer) for illustrated objects (devices, files, people, lock, cloud). Icons inherit `currentColor` and size in `em`; decorative icons are `aria-hidden`, meaningful ones take a `label`. Add icons by extending the extraction list in `data/icons.ts`, never by pasting SVG.

### Motion

- **Springs:** `--spring-smooth` (no overshoot, settles 665ms) for sheets, entrances and anything large; `--spring-snappy` (slight overshoot, 490ms) for presses, nudges and the default; `--spring-bouncy` (more overshoot, 555ms) for small things that land or pop. Sampled into `linear()` from the app's `src/lib/motion.ts` (visual durations 0.4 / 0.3 / 0.35 s, bounce 0 / 0.15 / 0.3).
- **Reduced motion = the finished frame.** All movement lives inside `prefers-reduced-motion: no-preference`; the static default is the completed state (album saved, "Sent", routes hit, promises resolved). Scripted flights jump straight to the landed state.
- **Loops over 5 s get a pause control** (WCAG 2.2.2): a 2.75rem white circle bottom-left of the scene, only rendered while motion is allowed. The hero loop is 8 s.
- **Loops stop off screen** (IntersectionObserver sets `data-offscreen`, pausing every animation).
- **Scroll-driven pictures:** the Direct diagram and its promises play against `view()` timelines as they cross the viewport, behind `@supports (animation-timeline: view())`; without support they rest on the finished picture.
- Load entrance: hero copy rises 1rem with the smooth spring, staggered 60ms; the headline only translates.

## Do's and Don'ts

### Do:

- **Do** explain a capability with a drawn piece of the app (a sheet, a node, a file on a path), named in two to four words.
- **Do** build every colour from the tokens or a `color-mix()` of two of them.
- **Do** give every moving thing a visible path and a destination that reacts when it lands.
- **Do** use the three springs for anything that moves; reserve `linear` for scroll-scrubbed progress.
- **Do** make the reduced-motion frame the finished state, add a pause control to any loop over 5 s, and pause loops off screen.
- **Do** draw dark-mode cards with `card-edge` instead of a shadow.
- **Do** size illustration internals in container units so the scene scales as one.
- **Do** make a switch's description say what happens as it is set now, and change with it; never “Off: …” under a switch that is on.

### Don't:

- **Don't** use the gradient as a section background, a button fill or text colour; it belongs to the hero field and the file.
- **Don't** use orange, coral, or flat sky blue with a white paper plane (BRAND.md).
- **Don't** use the paper plane or a cloud as a brand mark; the seed is the mark, and it stays still. (The crossed-out cloud in Direct is an argument, not a logo.)
- **Don't** set a heading in anything but Plus Jakarta Sans 800, or add a second typeface.
- **Don't** put an eyebrow or kicker above a section headline.
- **Don't** let files drift randomly or animate with linear tweens.
- **Don't** give a card both a shadow and an edge.
- **Don't** invent stats, testimonials or claims to fill a section.
