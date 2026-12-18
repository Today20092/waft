# 0004: A fresh protocol, no compatibility with the earlier app

Status: superseded by ADR 0022 (2026-12-17). Accepted 2026-12-01.

## Context

The earlier app Waft replaces has its own control ALPN and stores identities under its own keychain service. Keeping those would tie Waft to an AGPL codebase's wire format and its bugs.

## Decision

Waft uses its own ALPNs (`waft/control/1` for pairing, presence and offers; iroh-blobs for content) and its own identity storage. Waft and that app's devices don't pair or exchange files.

## Consequences

- No migration of the old app's contacts or keys.
- The protocol can be designed around the deep modules from the start.
