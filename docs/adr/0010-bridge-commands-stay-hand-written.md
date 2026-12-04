# 0010: Bridge commands stay hand-written

Status: accepted (2026-12-04)

## Context

ADR 0003 accepts that a command is written in three places: the `Core` method, its Tauri command (`src-tauri/src/lib.rs`) and its wasm arm (`crates/waft-web/src/lib.rs`). The December 2026 architecture review suggested one `macro_rules!` list, defined once and expanded by each crate, to emit both pass-throughs. 35 of the 40 Tauri commands are one-line calls into `Core`, so a macro could cover most of them.

## Decision

Keep writing each pass-through by hand. Drift between the three copies is caught by `src/core/wasm-adapter.test.ts`, which checks every wasm arm against `bindings.ts` by command name and argument name, and by CI failing on a stale `bindings.ts`.

## Consequences

- `rg "fn rename_contact"` and the code graph find every command where it is written; a generated command would only show up in a macro list, which search and codebase-memory index poorly.
- A new command still costs two short hand-written lines besides the `Core` method; the typed-bridge steps in AGENTS.md list them.
- Reopen this if commands start to differ from `Core` in ways the test can't see (argument order with matching names, or return-type mapping).
