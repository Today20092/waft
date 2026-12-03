---

version: 1
slug: "site-src-pages-index-astro"
primary_target: "site/src/pages/index.astro"
related_targets: []
---

# usewaft.app home

Scope: `site/src/pages/index.astro` and its sections (Hero, how-it-works scenes, Downloads), the shared layout chrome. Mode: **Persuade**. Code-led (no image generation on this machine). Decision round skipped at the owner's request ("no prompts"); the dealt lead was built.

Audience: someone with a phone and a laptop, or someone just handed a share link. Job: understand "your devices and nearby people, direct, no account" in seconds, then download for their device. Proof: the app's own send flow, shown working. Constraints: brand tokens, Plus Jakarta Sans and the dandelion mark are binding (docs/brand); no invented claims or stats; reduced motion respected; static Astro, no framework JS.

## Direction contract

THESIS: The page is the app, playing itself. A live Send sheet does the explaining: a file is picked, a device is tapped, the seed wafts across, the progress ring fills, "Sent". It refuses the category default of headline + subcopy + three feature cards.

OWN-WORLD: The app's own surfaces at poster scale: `--card` sheets with 24px radius on the pale periwinkle ground (dark: deep navy), Plus Jakarta Sans 800 headlines, Phosphor-weight line icons, the 155° periwinkle→mint gradient reserved for the hero field and the seed in flight, mint for "connected/sent". Motion is the app's springs (smooth 0.4s/0 bounce, snappy 0.3s/0.15, bouncy 0.35s/0.3) via CSS `linear()`.

STORY: See a file go from a laptop to a phone, believe it went direct with nothing in between, see the same move to a person nearby and to a link, then download for the detected device.

FIRST VIEWPORT: Left 5/12: wordmark line headline "Send files to your devices and the people near you." (clamp to ~4.5rem), one short line, primary Download for <detected OS> pill plus "Use it in your browser". Right 7/12 on the gradient field: a laptop sheet and a phone sheet, a seed flying an arced path between them, the sheet's progress ring and recipient chip animating in a loop.

FORM: The app's Send flow as the page's carrier, my grounded list #5 of 7 (dealt lead). seed:b3fbe09612a7d447. Raises: from the loteria tabla, every capability is one pictogram named in the same breath (icon first, 2-4 words, never a paragraph); from the gravity-rain garden, each traveling seed follows one visible path to its destination, never random drift; from the VU bridge, every moving part carries mass: springs with overshoot, never linear tweens.

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, and every shipping raster carrying its provenance

Memorable moment: the seed leaving the laptop and landing on the phone, ring snapping to done.
