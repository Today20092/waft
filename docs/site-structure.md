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
| `styles/`              | `global.css`: brand tokens, springs, the shared `.button`, `.wide`, `.section` rhythm.                                     |                                                                                                          |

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
- Colours come from the tokens in `global.css`, which copy `docs/brand/tokens.css`; make a new shade by mixing tokens with `color-mix()`.
- Icons: add a name to the extraction list (see the comment in `data/icons.ts`), re-extract, and render it with `<Icon>`.
- Motion uses the springs in `global.css` (`--spring-smooth`, `--spring-snappy`, `--spring-bouncy`, sampled from the app's `src/lib/motion.ts`). Put movement inside `@media (prefers-reduced-motion: no-preference)` so the static frame is the default, and give anything that loops longer than 5 s a pause button.
- Section-scoped styles reach child components (`scopedStyleStrategy: 'class'` in `astro.config.mjs`), so a section may style the `<Icon class="…">` it renders.

## Deviations from the standard

- `privacy.astro` keeps its text in the page instead of sections: it is one long document.
- `SendDemo.astro` sits in `components/` with one caller because the scene is a self-contained animation.
