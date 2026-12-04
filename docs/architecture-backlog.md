# Architecture backlog

Deepening ideas from the December 2026 architecture review that are not built yet. Each names the problem, the proposed shape and what blocks it. Remove an entry when it ships or is rejected (rejections that matter get an ADR).

## Declare each bridge command once

- **Problem:** every `Core` method has three hand-written pass-throughs: the Tauri command, the wasm `call` arm and the generated binding. (The silent swap of positional arguments is fixed: the wasm arms read named arguments, checked by `src/core/wasm-adapter.test.ts`, PR #101.)
- **Shape:** one macro emits the Tauri command and the wasm arm from a single declaration, shrinking the cost ADR 0003 accepts.
- **Blocked by:** nothing yet; speculative. tauri-specta's command attributes may not compose with a generating macro. Try a spike on two commands before committing to it.
