# 0026: Waft is PeerDrop’s reference application

Status: accepted (2026-12-26). Supersedes the adapter ownership in ADR 0009 and the exception for existing Carriers in ADR 0022.

## Decision

A developer building another app should be able to offer the same transfers using PeerDrop’s public API. Waft is the reference application. The PeerDrop Rust library is the reference implementation. The specification defines what peers exchange.

Use PeerDrop as Waft’s sole transfer API. Native sessions and optional compatibility adapters both sit behind that API. Only native sessions speak the PeerDrop wire protocol. Let the person choose a different protocol explicitly. Show what that protocol can prove, even if that leaves delivery unconfirmed.

## Where to make a change

Ask whether another app would need the same behaviour to transfer a file.

- **Shared behaviour** belongs in [PeerDrop](https://github.com/Today20092/peerdrop). Link the upstream issue, design the public contract, test it with an independent consumer and release it there. Adopt the tag here through the dependency update and verify the user flow. A fix to the SDK follows the same route. Never rely on a sibling checkout, private hook or Waft-only SDK entry point.
- **Wire changes** also need PeerDrop’s specification, schema, fixtures, independent implementations and conformance checks. An SDK improvement or foreign adapter alone needs no new wire rule.
- **Product behaviour** stays here. Waft decides whom to trust, where to save, which device can hold a send, when to notify and what History shows. The core owns those decisions. Screens keep using the core.
- **Experiments** may start here under PeerDrop’s extension rules. Keep app-specific features namespaced. A reusable experiment must work alongside peers that lack it and meet the [promotion requirements](https://github.com/Today20092/peerdrop/blob/main/docs/extensions.md) before becoming stable.

## Consequences

Current direct paths are temporary compatibility obligations. Maintain them for existing users while migrating, without adding new ones. Follow the [inventory and exit tests](../plans/peerdrop-first.md). A released SDK version and evidence of parity are required before deleting a working path.
