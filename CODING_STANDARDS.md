# Coding standards

Read this before you open a PR and when you review one. It holds the rules that need judgement; what a tool can check is in `pnpm lint`, the tests and the Git hooks, so don't spend review time on it.

## Transfer ownership

Apply [ADR 0026](docs/adr/0026-peerdrop-first.md). Check the released public API, independent peer evidence and honest delivery status. Review new dependencies, discovery code and changes inside existing Carriers for a second transfer implementation. CI can catch a new module or dependency more easily than new behaviour inside an existing one.

Run `python3 scripts/check-transfer-api.py` with Python 3.11 or newer for the Carrier list, known direct dependencies and public SDK pin. CI also runs the standalone PeerDrop exchange for Carrier changes.

## Modules

- Keep each module's interface small and its behaviour inside (ADR 0003). Ask of a new public method: could the module do this itself?
- The core owns state. The Outbox retries, History records itself from Transfer events, Settings persists itself. A screen that keeps its own copy of core state, or repairs it, is a bug.
- A new seam (trait, adapter, injected function) needs a second real adapter. Otherwise call the code directly.
- Deciding code that depends on time or order is a pure planner with the clock passed in, like `crates/waft-core/src/outbox/plan.rs`, with unit tests. The loop around it only reads, acts and reports.
- A path that isn't built yet says `// TODO(waft): …` and returns `CoreError::Unimplemented`; it never pretends to work.

## UI and components

- Use the components in `src/components/ui` before you write one. Mark Waft's changes to them `// Waft:`, so a re-pull keeps them.
- Sheets (`Drawer`) are bottom sheets below 768 px and centred cards about 440 px wide above, so text in them stays near 60 characters a line. Open one with `Drawer`, not a page-wide layout of your own. `Drawer` shows one sheet at a time: a question from the core (`question`) first, else the newest; the others wait and come back. Keep page text to about 70 characters a line.
- A new state of a screen goes into `src/ux-prototype/flows.tsx`, so the gallery test covers it.
- What changes by itself (loading, progress, a result, a late notice) moves nothing around it. Hold its space from the start, keep a button's width with `SteadyLabel`, put late notices below what people tap, and use `tabular-nums` for running numbers. Mark states that replace each other `data-steady="<group>: <state>"` in the gallery, and `pnpm e2e:gallery` compares their sizes; `pnpm e2e:transfer` fails when content moves without a tap (`e2e/still.ts`).
- An error the user sees says what happened and what to do next. An action that can fail quietly is not done.

## Lifecycle

- What starts in an effect (a listener, a timer, a request, a camera) stops in its cleanup. Check what happens when the screen closes halfway.
- A phone can kill the app at any moment, and a desktop can sleep. Save state before you tell the user, or the other device, that it is saved.
- An end (done, cancelled, declined, lost connection) arrives once, twice, late, or while the retry already runs. Ask what each does to the entry on both devices.
- Tests wait for a state with `Device::until` or `Device::wait`, never for a fixed time.

## Reviewing

- **Reproduce before you fix.** Turn a finding into a failing test, or trace it through the code until you can name the input and the wrong result. Can't do either? Say so and leave the code alone: a fix for a guess adds bugs.
- **Review the whole epic before calling it done.** When work took several PRs, review the combined diff (`git diff <commit before the first PR>...origin/main -- <its paths>`) once they have merged. Look for what no single PR shows: two modules doing one job, code the last PR made dead, docs and the module map in `AGENTS.md`, a case each PR left to the other. Fix what you find in one last PR, then close the parent issue.
