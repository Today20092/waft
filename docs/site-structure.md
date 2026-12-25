# usewaft.app structure

The site in `site/` reads one way: a **page** picks a **layout** and lists **sections**; sections are built from **components**. Read this before adding or moving anything under `site/src`.

## Folders

| Folder                 | Holds                                                                                                                                                                       | Example                                                                                                                                                                                                                                                                                                                        |
| ---------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `pages/`               | Routes. Metadata plus an ordered list of sections, nothing else. A long document is a Markdown page (`privacy.md`) that picks `ProseLayout`.                                | `index.astro`, `privacy.md`                                                                                                                                                                                                                                                                                                    |
| `layouts/`             | `BaseLayout` (the `<head>`, header, footer); `PageLayout` (every page but home: the h1 and lede); `ProseLayout` (Markdown with a contents list).                            | `BaseLayout.astro`                                                                                                                                                                                                                                                                                                             |
| `components/sections/` | One band of a page each, in page order.                                                                                                                                     | `Hero`, `Recipients`, `Direct`, `Downloads`, `Releases`                                                                                                                                                                                                                                                                        |
| `components/`          | A component one section uses that is big enough to read on its own.                                                                                                         | `SendDemo.astro` (the hero's animated scene), `Dandelion.astro` (the features as seeds, on `/features` and the home page), `ReleaseGarden.astro` (one flower per release), `Picture.astro` (one change in a release, drawn)                                                                                                    |
| `components/ui/`       | Small primitives any section can use.                                                                                                                                       | `Icon` (Phosphor paths), `FileGlyph` (the file a send carries), `SeedDot` (where a feature stands)                                                                                                                                                                                                                             |
| `data/`                | Facts and generated data, no markup.                                                                                                                                        | `site.ts` (name, URLs), `icons.ts` (extracted icon paths), `releases.ts` (GitHub Releases, no `astro:` imports), `releaseCollection.ts` (reads the collection), `features.ts` (every main feature in plain words; one entry is one seed), `dandelion.ts` (where each seed sits), `pictures.ts` (the pictures for each release) |
| `styles/`              | `global.css`: Tailwind v4 (no preflight), the app's tokens, site-only tokens, springs, `.button`, `.wide`, `.measure`, `.section`, `.surface`, `.panel`, `.chip`, `.prose`. |                                                                                                                                                                                                                                                                                                                                |
| `content.config.ts`    | Content collections. `releases` loads GitHub Releases once per build (`GITHUB_TOKEN` through `astro:env`).                                                                  |                                                                                                                                                                                                                                                                                                                                |

## Imports

| From       | May import           |
| ---------- | -------------------- |
| pages      | layouts, sections    |
| layouts    | ui, data             |
| sections   | components, ui, data |
| components | ui, data             |
| ui         | data                 |

Imports point down this table only; two sections share code through a component, not through each other.

## Widths

One page width (`.wide`, `--page-width` 72rem, `--gutter` either side) for every page, the header and the footer, so the logo and nav never move between pages. Reading text keeps its own measure (`.measure` or `.prose`, `--measure` 42rem) inside that width, left-aligned with the logo; a page that has room uses the right-hand column for a contents list or an aside. Don't add a second container width.

## Astro features in use

- Content collections: `releases` (an inline loader in `content.config.ts`, with a zod schema). Download links get the newest release's files at build time; the browser re-checks GitHub so a newer release wins before the next deploy.
- Markdown pages with a layout, and their `headings` for the contents list (`privacy.md`).
- Fonts API (`fonts` in `astro.config.mjs`, `<Font>` in `BaseLayout`): self-hosted Plus Jakarta Sans. Its metric-matched fallback is `Jakarta fallback` in `global.css`, with its own width for headings; after changing the font, a heading size or a headline, check that nothing moves when the font arrives late (`docs/performance.md`, "The website"). `--font-sans` points at `--font-jakarta`, whose family name Astro hashes.
- Styles inlined in each page (`inlineStylesheets`), and `/_astro/*` cached for a year (`site/public/_headers`): `docs/performance.md`, "The website".
- `astro:env` for `GITHUB_TOKEN`, `prefetch` (hover), `@astrojs/sitemap`, and cross-document view transitions in CSS (`@view-transition`; the header and footer have their own transition names, so only the page cross-fades). No client router: the page scripts stay plain.

## Rules

- Extract a component when a second caller needs it or when a section passes ~200 lines of markup and motion; otherwise keep it in the section.
- Colours, radius and the font family come from the app's `src/styles/tokens.css`, which `global.css` imports; change them there, never in `site/`. Use the token as a Tailwind class (`text-muted-foreground`, `sr-only`) or `var(--token)`, and make a new shade with `color-mix()` of tokens. `pnpm test` at the repo root fails on any colour literal here.
- Class names share Tailwind's namespace: don't name a class after a utility (`ring`, `border`, `shadow`, `hidden`), or Tailwind styles it too.
- Icons: add a name to the extraction list (see the comment in `data/icons.ts`), re-extract, and render it with `<Icon>`.
- Motion uses the springs in `global.css` (`--spring-smooth`, `--spring-snappy`, `--spring-bouncy`, sampled from the app's `src/lib/motion.ts`). Put movement inside `@media (prefers-reduced-motion: no-preference)` so the static frame is the default, and give anything that loops longer than 5 s a pause button.
- Section-scoped styles reach child components (`scopedStyleStrategy: 'class'` in `astro.config.mjs`), so a section may style the `<Icon class="…">` it renders.
