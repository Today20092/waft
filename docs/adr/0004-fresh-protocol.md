# 0004: A fresh protocol, no `alt-sendme` compatibility

Status: accepted (2026-12-01)

## Context

`alt-sendme` speaks `altsendme/control/1` and stores identities under the keychain service `alt-sendme`. Keeping those would tie Waft to an AGPL codebase's wire format and its bugs.

## Decision

Waft uses its own ALPNs (`waft/control/1` for pairing, presence and offers; iroh-blobs for content) and its own identity storage. Waft and `alt-sendme` devices don't pair or exchange files.

## Consequences

- No migration of `alt-sendme` contacts or keys.
- The protocol can be designed around the deep modules from the start.
