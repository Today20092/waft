# Motion and animation for Waft

Question: what should Waft use for animation, and how, so the UI feels smooth and playful with springy easing, across WebView2, WKWebView, Android System WebView and the web build?

Researched 2026-12-02 against `motion` 12.43.0 (installed), `@base-ui/react` ^1.1, `react-router-dom` ^7.12, React 18.2. Sources are primary: library docs, library source, MDN browser-compat-data, W3C and Apple docs.

**Short answer:** keep what Waft already has. Use `motion` for anything with a spring, an exit, a layout change or a gesture. Use CSS transitions on Base UI's `data-starting-style` / `data-ending-style` for simple popups, with a `linear()` spring curve where they need a bounce. Add no new dependency.

**Update, 2026-12-29: Waft runs `motion` 15.0.3.** The advice below still holds. What changed ([upgrade guide](https://motion.dev/docs/react-upgrade-guide)):

- `layout`, `layoutId` and `drag` code loads on demand. Waft uses `layout`, so it loads both parts: `pnpm bench web` went from 283.0 to 284.9 KB for the first load and from 473.5 to 491.4 KB in all.
- `AnimatePresence` marks a leaving child `inert` by itself.
- SVG values such as `strokeDashoffset` are written as styles, so a CSS rule no longer overrides them.
- An element that starts at `opacity: 0` is drawn at 0.001, so the browser counts its moves as layout shifts. A late web font then failed the "nothing moves by itself" test; `index.html` now preloads the font.
- A child without an `exit` can stay for one frame beside its replacement. Use `mode="popLayout"` when both sit in the same place, as `Swap` does.

## What Waft already has

- `src/lib/motion.ts`: `spring.smooth | snappy | bouncy`, all `visualDuration` + `bounce`.
- `src/components/layouts/RootLayout.tsx:30`: `<MotionConfig transition={spring.snappy} reducedMotion="user">`.
- `src/index.css`: `--ease-spring` as a CSS `linear()` curve, button press feedback, and a reduced-motion block.
- 21 `data-starting-style` / `data-ending-style` rules in `src/components/ui` (coss registry).

The findings below confirm this setup and fill in the gaps.

## 1. motion v12 for React 18

- **React version.** Motion requires React 18.2 or later ([install](https://motion.dev/docs/react-installation)). The installed package's peer range is `react ^18.0.0 || ^19.0.0` (`node_modules/motion/package.json`). Waft's React 18.2 qualifies.
- **Springs, two ways to set them** ([transitions](https://motion.dev/docs/react-transitions)):
  - `visualDuration` (seconds) is the time at which the animation _looks_ finished. The bounce settles after it. Unlike `duration`, it carries over the velocity of any animation or gesture it interrupts, and it overrides `duration`.
  - `bounce` runs from -1 to 1. `0` means critically damped (no overshoot) and `1` is very bouncy. Negative values are overdamped but arrive at the same time.
  - Setting `stiffness`, `damping` or `mass` overrides both `bounce` and `duration`. Physics values make sense only for hand-tuned gestures. Use `visualDuration` + `bounce` everywhere else, because the timing can then line up with tweens.
  - Docs and source disagree on the defaults. The docs say `bounce` defaults to 0.25. The source (`motion-dom` `springDefaults`) has `bounce: 0.3`, `visualDuration: 0.3`, `stiffness: 100`, `damping: 10`. Waft always sets its own values, so this doesn't matter in practice.
- **Default transitions.** `transition.default` covers every value without its own entry. `<MotionConfig transition>` sets the fallback for a whole subtree ([transitions](https://motion.dev/docs/react-transitions), [MotionConfig](https://motion.dev/docs/react-motion-config)).
- **AnimatePresence** ([docs](https://motion.dev/docs/react-animate-presence)):
  - It sees **direct children** leave the React tree, so each child needs a stable, unique `key`. Index keys break when items reorder.
  - Changing a child's `key` makes a slideshow-style swap.
  - `mode`: `"sync"` is the default. `"wait"` holds the new child until the old one has left, one child at a time. `"popLayout"` takes the leaving child out of layout with `position:absolute`, so give the parent a non-static position. A custom-component child must forward its `ref` to the DOM node.
  - `propagate` runs nested exits when an outer presence removes the subtree.
- **Layout animations** ([docs](https://motion.dev/docs/react-layout-animations)):
  - `layout` animates a component's own size and position change. `layoutId` connects two elements, for example a moving tab underline (`isSelected && <motion.div layoutId="underline"/>`) or a card opening into a sheet.
  - Motion animates with `transform` (translate + scale), so it can skip paint. It corrects distortion on `borderRadius` and `boxShadow`. Children need their own `layout` to counter-scale. Use `layout="position"` for text or images whose aspect ratio changes.
  - Scrollable containers need `layoutScroll`. `<LayoutGroup>` syncs layout changes across sibling components. Layout animations don't apply to `display:inline` elements.
  - The same page compares layout animations with View Transitions. Layout animations can be interrupted, don't block pointer events, and handle several `layoutId`s at once. View Transitions screenshot the page and animate width/height.
- **Gestures** ([docs](https://motion.dev/docs/react-gestures)):
  - `whileHover`, `whileTap`, `whileFocus`, `whileDrag`, `whilePinch`, `whileInView`.
  - Elements with tap handlers become keyboard-accessible: Enter down triggers `whileTap`, Enter up triggers `onTap`.
  - Pan and drag on touch need CSS `touch-action` set on the dragged axis.
- **Bundle size with LazyMotion** ([docs](https://motion.dev/docs/react-lazy-motion)):
  - `motion.*` ships every feature, about 43 kB.
  - `<LazyMotion features={domAnimation}>` with `import * as m from "motion/react-m"` brings the first render down to about 5 kB.
  - `domAnimation` has no layout or drag. Those need `domMax`.
  - Waft uses `layout`, so the saving is smaller than it looks. Worth doing only if the web build's first load matters, and then with `strict` so a stray `motion.*` throws.
- **CSS springs from motion** ([css](https://motion.dev/docs/css), [spring](https://motion.dev/docs/spring)):
  - `spring(visualDuration, bounce)` returns `"<duration> linear(...)"`, e.g. `transition: transform ${spring(0.5, 0.2)}`.
  - The CSS duration it prints is longer than `visualDuration` because it includes the settle. Time opacity transitions to `visualDuration`, not to that duration.
  - The [Tailwind page](https://motion.dev/docs/react-tailwind) shows the same curves as `--ease-spring-*` tokens in `@theme`.

## 2. Base UI animation hooks

Source: [Animation handbook](https://base-ui.com/react/handbook/animation) and [Motion's Base UI guide](https://motion.dev/docs/base-ui).

- **CSS transitions (recommended by Base UI).** Style the start state with `[data-starting-style]` and the end state with `[data-ending-style]`. Base UI prefers transitions over keyframes because a transition reverses smoothly if the user closes a popup mid-open.
- **CSS keyframes.** `[data-open]` / `[data-closed]` work with `animation:` instead.
- **How Base UI unmounts.** When a popup closes, `open` turns false right away, but the popup stays rendered in a closing phase until its animation ends.
  - Base UI always detects CSS animations, and detects Motion animations **only if they include `opacity`**.
  - When the animation ends, the popup unmounts (or hides, with `keepMounted`) and `onOpenChangeComplete(false)` fires.
- **Motion, popup removed when closed** (Popover, Dialog, Menu, Tooltip):
  1. Control `open`.
  2. Wrap the content in `<AnimatePresence>{open && <X.Portal keepMounted>…}</AnimatePresence>`.
  3. Put `render={<motion.div initial animate exit/>}` on `<X.Popup>`.
- **Motion, popup kept in the DOM** (`keepMounted`): skip AnimatePresence. Use `render={(props, state) => <motion.div {...props} initial={false} animate={{ opacity: state.open ? 1 : 0, … }}/>}`.
- **Select** stays unmounted until first opened and stays mounted after that, so it needs both patterns.
- **Manual unmount.** Use this when the exit has no `opacity`, such as a pure scale or slide. In `onOpenChange` call `eventDetails.preventUnmountOnClose()`, then call `actionsRef.current.unmount()` from `onAnimationComplete`.
- **Which components get which treatment:**
  - Dialog, Popover, Menu, Tooltip, Select, Drawer, Toast: keep the registry's CSS transitions.
  - Drawer: the registry already drives its slide and swipe in CSS. Waft's reduced-motion block narrows it to opacity.
  - Tabs indicator: Base UI exposes the indicator's position as `--active-tab-left/top/width/height` (in the `@base-ui/react` package source, like `--collapsible-panel-height` and `--accordion-panel-height`), so a CSS transition with `--ease-spring` fits. A motion `layoutId` underline also works ([Motion's Base UI Tabs example](https://motion.dev/docs/base-ui)).
  - Switch to motion only for exits that need a spring or a shared element.

## 3. Native platform features in Waft's webviews

Versions are from MDN [browser-compat-data](https://github.com/mdn/browser-compat-data). Chrome Android, Edge and both WebViews mirror the desktop Chrome and Safari versions.

| Feature                                          | Chromium (WebView2, Android WebView) | Safari / WKWebView |
| ------------------------------------------------ | ------------------------------------ | ------------------ |
| `document.startViewTransition()` (same-document) | 111                                  | 18.0               |
| `@view-transition` (cross-document)              | 126                                  | 18.2               |
| `linear()` easing                                | 113                                  | 17.2               |
| `@starting-style`                                | 117                                  | 17.5               |
| `transition-behavior: allow-discrete`            | 117                                  | 17.4               |
| `interpolate-size` / `calc-size()`               | 129                                  | preview only       |

- **Which engine Waft runs on.**
  - WebView2 is Chromium. Its Evergreen runtime updates itself ([Microsoft](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution)).
  - Android System WebView is Chromium and updates through Play.
  - WKWebView uses the OS's WebKit, so iOS and macOS versions set the floor.
  - Everything above except `interpolate-size` is safe on iOS 18 or later.
- **View Transitions.** [MDN](https://developer.mozilla.org/en-US/docs/Web/API/View_Transition_API) covers same-document (SPA) transitions through `startViewTransition()`.
  - React Router's `viewTransition` prop and option, `useViewTransitionState`, and NavLink's `isTransitioning` are now **deprecated** in favour of React's `<ViewTransition>`, which needs React 19.3 or later. The old APIs "continue to work, including with older React versions" ([React Router](https://reactrouter.com/how-to/view-transitions)).
  - On React 18, `<Link viewTransition>` still works but is a dead end. Motion's docs list View Transitions as weaker than layout animations: they block input, can't be interrupted, and animate a screenshot.
  - Verdict: don't adopt it for screen changes now. Revisit after a React 19.3+ upgrade.
- **`linear()`.** Already used as `--ease-spring`. It is a fixed curve: it ignores velocity and replays from the start when interrupted, so keep it for short, discrete feedback like press scale or an indicator slide.
- **`@starting-style` + `allow-discrete`.** These give entry animations for elements that appear with no JavaScript (e.g. `display:none` → block, native `<dialog>`, `[popover]`). Base UI's data attributes already cover its components, so use these only for plain elements outside Base UI.
- **`interpolate-size: allow-keywords`.** Animates to `height:auto`. Chromium only, so treat it as progressive enhancement. Base UI's Collapsible and Accordion already expose `--collapsible-panel-height` / `--accordion-panel-height` for this.

## 4. Alternatives

| Library               | Licence                                                                                                                                                         | Adds anything over motion here?                                                                                                                                                                        |
| --------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| react-spring          | MIT ([repo](https://github.com/pmndrs/react-spring))                                                                                                            | No. Same spring physics, but no shared-layout or presence model as complete as motion's, and it would be a second runtime.                                                                             |
| @formkit/auto-animate | MIT ([repo](https://github.com/formkit/auto-animate))                                                                                                           | No. One-line list add/remove/reorder, which `layout` + AnimatePresence already does with Waft's springs.                                                                                               |
| GSAP                  | Standard "no charge" licence, not OSS ([package.json](https://github.com/greensock/GSAP/blob/master/package.json), [README](https://github.com/greensock/GSAP)) | No. It shines at timelines and scroll scenes, which Waft doesn't have. The licence also falls outside ADR 0002's permissive set.                                                                       |
| animate-ui            | **MIT + Commons Clause**, not plain MIT ([LICENSE](https://github.com/imskyleen/animate-ui/blob/main/LICENSE.md))                                               | Maybe, as a reference. It offers drop-in Motion primitives for Base UI ([docs](https://animate-ui.com/docs)). Use in an app is allowed; redistributing the components "in their original form" is not. |

The animate-ui finding matters for the repo: AGENTS.md lists animate-ui as a permissive paste source, but the licence adds a redistribution restriction. Waft's code is MIT OR Apache-2.0 and others can redistribute it, so copied animate-ui components would carry a condition that Waft's licence doesn't. Treat animate-ui as read-to-learn, like AGPL code, until the owner decides otherwise.

## 5. Spring presets for an Apple-like, playful feel

- **Apple's built-ins** (Apple docs):
  - [`.smooth`](https://developer.apple.com/documentation/swiftui/animation/smooth(duration:extrabounce:)), [`.snappy`](https://developer.apple.com/documentation/swiftui/animation/snappy(duration:extrabounce:)) and [`.bouncy`](https://developer.apple.com/documentation/swiftui/animation/bouncy(duration:extrabounce:)) all default to `duration: 0.5`.
  - `.smooth` has no bounce. `.snappy` adds `extraBounce` to a "base bounce of 0.15" ([Spring.snappy](https://developer.apple.com/documentation/swiftui/spring/snappy(duration:extrabounce:))). `.bouncy` uses a "base bounce of 0.3" ([Spring.bouncy](https://developer.apple.com/documentation/swiftui/spring/bouncy(duration:extrabounce:))).
  - `.spring` defaults to `spring(duration: 0.5, bounce: 0)` ([docs](https://developer.apple.com/documentation/swiftui/animation/spring(duration:bounce:blendduration:))).
- **Mapping to motion.** SwiftUI's perceptual `duration` corresponds to motion's `visualDuration`, and both use `bounce` with 0 meaning no overshoot.
  - Apple's [`Spring`](https://developer.apple.com/documentation/swiftui/spring) doc gives one conversion: `Spring(duration: 0.5, bounce: 0.3)` = mass 1, stiffness 157.9, damping 17.6. That lets you cross-check a motion spring in physics terms.
  - Neither vendor documents that the two formulas match exactly. Tune by eye.
- **Apple HIG on motion** ([Motion](https://developer.apple.com/design/human-interface-guidelines/motion)): make motion optional, keep feedback animation brief and precise, follow the user's gesture, and let people cancel motion. Springs that carry interrupted velocity (motion's `visualDuration`) do the last two.

Waft's `src/lib/motion.ts` already copies Apple's bounces (0 / 0.15 / 0.3) with shorter durations (0.3 to 0.4 s) for small UI parts. That is a sound choice and matches this research. See the tokens in the recommendation below.

## 6. Reduced motion

- **What motion does.** `<MotionConfig reducedMotion="user">` turns off transform and layout animations when the OS setting is on, and keeps `opacity` and `backgroundColor` animations ([MotionConfig](https://motion.dev/docs/react-motion-config), [accessibility](https://motion.dev/docs/react-accessibility)). `useReducedMotion()` returns a boolean for custom cases, such as swapping `x` for `opacity` the way iOS does, or stopping autoplay. Waft already sets `reducedMotion="user"`.
- **What the CSS must do.** Motion's setting doesn't reach CSS transitions, the registry's `data-*-style` transitions, or `linear()` springs. Each one needs a `@media (prefers-reduced-motion: reduce)` rule that drops transform and translate and keeps opacity. Alternatively, put the movement inside `(prefers-reduced-motion: no-preference)`, as Waft's button press rule already does. Waft's existing block (drawers fade instead of slide, spinners slow down) is the right shape. Extend it to any new CSS movement.
- **WCAG 2.3.3 Animation from Interactions (AAA)** ([Understanding](https://www.w3.org/WAI/WCAG22/Understanding/animation-from-interactions.html)): users must be able to turn off motion triggered by an interaction unless that motion is essential. Honouring the OS reduce-motion setting is one accepted way to meet it. Movement that scrolling causes is essential, but animations added on top of scrolling are not.

## Recommendation for Waft

**Which tool for which job (no new dependency):**

| Job                                                                    | Tool                                                                                                                                                            |
| ---------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Base UI popups (Dialog, Popover, Menu, Select, Tooltip, Toast, Drawer) | Registry CSS transitions on `data-starting-style` / `data-ending-style`. Add `--ease-spring` to transforms that should overshoot.                               |
| Tabs indicator, segmented control, selection highlight                 | CSS transition on Base UI's indicator variables with `--ease-spring`, or a motion `layoutId` when the indicator moves between separate components.              |
| Lists that add, remove or reorder (Outbox, History, Nearby, contacts)  | `motion.li layout` + `<AnimatePresence initial={false}>` with stable ids as keys. Use `mode="popLayout"` when the remaining items should close the gap at once. |
| Shared element (contact face → sheet, file chip → transfer row)        | motion `layoutId`.                                                                                                                                              |
| Screen changes                                                         | A short motion fade or slide on the outlet keyed by route, `mode="wait"`, `spring.smooth`. Skip View Transitions until React 19.3+.                             |
| Press and hover feedback                                               | The existing CSS `scale` rule for `[data-slot="button"]`. Use `whileTap` only on non-button motion elements.                                                    |
| Numbers and text changes                                               | The existing `SlidingNumber` / `TextMorph`.                                                                                                                     |
| A Base UI exit that must use motion                                    | The handbook pattern. Include `opacity` in the exit, or Base UI unmounts too early.                                                                             |

**Shared transition tokens.** Keep the three springs in `src/lib/motion.ts` (`smooth` 0.4 s / bounce 0, `snappy` 0.3 s / 0.15, `bouncy` 0.35 s / 0.3; `snappy` is the `MotionConfig` default). Consider adding a CSS twin for each, generated once with motion's `spring(visualDuration, bounce)` and pasted into `@theme`:

```css
@theme {
  --ease-spring-smooth: linear(...); /* spring(0.4, 0)    */
  --ease-spring-snappy: linear(...); /* spring(0.3, 0.15) */
  --ease-spring-bouncy: linear(...); /* spring(0.35, 0.3) */  /* could replace today's ~15% --ease-spring */
}
```

Store each token's printed duration next to it, e.g. `--duration-spring-snappy`, because the curve is only correct with the duration it was generated for. Do fades with a plain `ease-out` at the spring's `visualDuration` so they finish together.

**Caveats**

- `linear()` springs don't carry velocity and restart when interrupted. Use motion for anything the user can drag or interrupt often.
- Base UI only notices a Motion exit if it animates `opacity`. Otherwise use manual unmount.
- `LazyMotion` saves little while Waft uses `layout`, since that needs `domMax`. Measure the web bundle before converting.
- `interpolate-size` is Chromium-only. Without it, iOS jumps instead of animating height.
- Resolve the animate-ui licence question before copying any of its code.
- Not checked: Material 3's motion spec (its page needs JavaScript and didn't render), and real performance on low-end Android WebView.
