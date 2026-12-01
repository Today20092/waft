# 0002: MIT OR Apache-2.0, and no AGPL code

Status: accepted (2026-12-01)

## Context

Waft replaces DashBeam (`alt-sendme`), an AGPL-3.0 fork. AGPL obligations would follow any copied code into Waft and into every store build.

## Decision

- Waft is licensed **MIT OR Apache-2.0**.
- AGPL code is **read, never pasted**: study its behaviour, then write fresh code.
- Copying is allowed from permissive projects (iroh, iroh-blobs, sendme, LocalSend, shadcn/ui, animate-ui, Base UI/coss) with a comment crediting the source.
- One exception: the owner's own UI files from `alt-sendme` (sections, layouts, screens, motion, the UX gallery), which he wrote and relicenses here. Their supporting code from that repo (stores, hooks, IPC, locale files, settings panels) was not carried over.

## Consequences

- Reviewers check new code for provenance; "ported from alt-sendme" is a red flag unless it is one of the owner's files.
- Some behaviour gets re-derived from notes (`alt-sendme/docs/research`) instead of reused.
