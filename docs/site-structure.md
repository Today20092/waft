# usewaft.app structure

The site in `site/` reads one way: a **page** picks a **layout** and lists **sections**; sections are built from **components**. Read this before adding or moving anything under `site/src`.

## Folders

| Folder                 | Holds                                                                                                                      | Example                                                                                                  |
| ---------------------- | -------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------- |
| `pages/`               | Routes. Metadata plus an ordered list of sections, nothing else (long legal text in `privacy.astro` is the one exception). | `index.astro`                                                                                            |
| `layouts/`             | The document shell: `<head>`, header nav, footer. `wide` switches to the home page's width.                                | `BaseLayout.astro`                                                                                       |
| `components/sections/` | One band of a page each, in page order.                                                                                    | `Hero`, `Recipients`, `Direct`, `Downloads`, `Releases`                                                  |
| `components/`          | A component one section uses that is big enough to read on its own.                                                        | `SendDemo.astro` (the hero's animated scene)                                                             |
| `components/ui/`       | Small primitives any section can use.                                                                                      | `Icon` (Phosphor paths), `Seed` (the brand seed)                                                         |
| `data/`                | Facts and generated data, no markup.                                                                                       | `site.ts` (name, URLs), `icons.ts` (extracted icon paths), `releases.ts` (GitHub Releases at build time) |
| `styles/`              | `global.css`: Tailwind v4 (no preflight), the app's tokens, site-only tokens, springs, `.button`, `.wide`, `.section`.     |                                                                                                          |

## Imports

| From       | May import           |
| ---------- | -------------------- |
| pages      | layouts, sections    |
| sections   | components, ui, data |
| components | ui, data             |
| ui         | data                 |

Imports point down this table only; two sections share code through a component, not through each other.

## Rules

- Extract a component when a second caller needs it or when a section passes ~200 lines of markup and motion; otherwise keep it in the section.
- Colours, radius and the font family come from the app's `src/styles/tokens.css`, which `global.css` imports; change them there, never in `site/`. Use the token as a Tailwind class (`text-muted-foreground`, `sr-only`) or `var(--token)`, and make a new shade with `color-mix()` of tokens. `pnpm test` at the repo root fails on any colour literal here.
- Class names share Tailwind's namespace: don't name a class after a utility (`ring`, `border`, `shadow`, `hidden`), or Tailwind styles it too.
- Icons: add a name to the extraction list (see the comment in `data/icons.ts`), re-extract, and render it with `<Icon>`.
- Motion uses the springs in `global.css` (`--spring-smooth`, `--spring-snappy`, `--spring-bouncy`, sampled from the app's `src/lib/motion.ts`). Put movement inside `@media (prefers-reduced-motion: no-preference)` so the static frame is the default, and give anything that loops longer than 5 s a pause button.
- Section-scoped styles reach child components (`scopedStyleStrategy: 'class'` in `astro.config.mjs`), so a section may style the `<Icon class="…">` it renders.

## Deviations from the standard

- `privacy.astro` keeps its text in the page instead of sections: it is one long document.
- `SendDemo.astro` sits in `components/` with one caller because the scene is a self-contained animation.
