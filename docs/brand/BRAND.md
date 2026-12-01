# Waft brand

Decisions made with the owner on 2026-12-01. Explorations that led here are in `explorations/` (open the HTML files in a browser).

## Name

- **Waft**, always with a capital W in text. The wordmark is all lowercase: `waft`.
- Verb use is fine: "waft it over".
- Domain: `usewaft.app`. App IDs: `app.usewaft.desktop`, `app.usewaft.android`.
- Waft is its own brand. It isn't styled as an Our Jamaah tool.

## Positioning

> Send files to your devices and the people near you. Directly, privately, no account.

Lead with "your devices and nearby people, direct and with no account". Privacy and speed come second. Never write "AirDrop for …" (trademark risk in store listings).

## Voice

Calm, airy and friendly. Short plain sentences. Speed is something people discover, not the headline. No hype words ("blazing", "revolutionary").

## Type

- **Plus Jakarta Sans** for the wordmark (weight 800) and the whole UI. It's variable and licensed under the SIL Open Font License, so bundle it with the app.
- Wordmark: lowercase `waft`, weight 800, letter-spacing −0.02em, converted to outlines in the final SVG.

## Colour

Tokens live in [`tokens.css`](tokens.css). Copy them into the app's stylesheet; don't invent new colours.

| Token | Light | Dark | Use |
| --- | --- | --- | --- |
| Brand periwinkle | `#6f7cf7` | same | Icon, hero, illustrations. Not for text |
| Brand mint | `#4fd1b8` | same | Icon gradient end, success and "connected" fills |
| Brand gradient | 155°, periwinkle → mint | same | App icon and hero areas only |
| `--primary` | `#5562e8` | `#8b95ff` | Buttons, links, focus |
| `--background` | `#f7f8ff` | `#12142a` | Page |
| `--foreground` | `#1b1f3b` | `#eef0ff` | Text |
| `--muted-foreground` | `#5a5f7d` | `#a3a8cc` | Secondary text |
| `--success` | `#127a66` | `#4fd1b8` | Success text and icons |
| `--destructive` | `#c93a54` | `#ff7a8f` | Errors |

Avoid flat sky blue with a white plane, because that's Telegram. Also avoid orange and coral (the owner turned them down).

### Contrast (WCAG 2.2 AA)

| Pair | Ratio |
| --- | --- |
| Light: foreground on background | 15.2 |
| Light: muted-foreground on background | 5.9 |
| Light: white on primary | 4.9 |
| Light: primary (link) on background | 4.6 |
| Light: success on background | 5.0 |
| Light: destructive on background | 4.7 |
| Dark: foreground on background | 16.0 |
| Dark: muted-foreground on card | 7.1 |
| Dark: primary-foreground on primary | 6.8 |
| Dark: destructive on background | 7.3 |

White on the raw brand periwinkle `#6f7cf7` is only 3.6:1. That's why buttons use `--primary`.

## Mark

**Still to be chosen.** Shortlist (see `explorations/4-mark-families.html`):

- **1b**: a bold filled paper plane leaving a W-shaped breeze trail. Recommended.
- **6c**: a rounded outline plane trailing a W. The lighter option.

Ruled out: plane cut out of a disc or squircle (4b, 4d) because it's too close to Telegram, and the cloud (4a) because it reads as cloud storage.

Rules for whichever mark wins:

- White mark on the brand gradient, in a rounded square. The OS applies its own mask (Android circle, iOS squircle).
- At 16 px, switch to the plain plane with no trail.
- One-colour versions: white (on colour) and `--foreground` ink (on light).

## Kit to produce once the mark is chosen

One SVG master in `docs/brand/`, then `pnpm tauri icon` generates the platform icons into `src-tauri/icons/`:

- Windows `.ico`, macOS `.icns`, Linux PNGs
- Android adaptive icon (white foreground, gradient background) plus a monochrome themed icon (Android 13+)
- iOS 1024 px plus dark and tinted variants (iOS 18)
- macOS menu-bar template icon (single colour) and a Windows tray icon
- Favicon and PWA icons for the web app and the site
- Social preview image, 1280 × 640
- Wordmark and lockup SVGs: colour, white and ink
