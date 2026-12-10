# 0005: Pairing runs a PAKE

Status: accepted (2026-12-01)

## Context

The short code only helped a joiner find the inviting device; it didn't authenticate the session. The code both users compared was first computed from the two device ids (a device in the middle could search for a matching key), later from ids and committed random nonces. A link pairing checked nothing. The owner decided on a password-authenticated key exchange (PAKE).

## Decision

Every pairing runs SPAKE2 on the `waft/control/1` pairing stream, using the RustCrypto `spake2` crate 0.4 (Ed25519 group, MIT OR Apache-2.0, builds for `wasm32-unknown-unknown`). The joiner is side A, the host side B, and both device (iroh endpoint) ids as each side sees them are the SPAKE2 identities.

| Flow        | Password                     | Who confirms                          |
| ----------- | ---------------------------- | ------------------------------------- |
| Short code  | the 8-character code         | both users compare six digits         |
| Invite link | the link's token             | the inviting device's user, no digits |
| Nearby      | none (a fixed public string) | both users compare six digits         |

Messages: `Pair` (invite name, BLAKE3 hash of the joiner's SPAKE2 message), `PairHello` (host's message), `Reveal` (joiner's message and its proof), `Confirm` (host's proof and profile), `Hello` (joiner's profile), then each side's `Paired` answer. A proof is a BLAKE3 keyed hash of the side's name under the session key. The host checks the hash and the joiner's proof before it asks its user anything; neither side saves a contact before it has the other's proof.

A profile (name and photo) goes only to a side that has proven the key, so knowing an invite's public half learns nothing. It can't wait for the users' accept, because both prompts show the other side's name and photo. In the Nearby flow the password is public; there only a device visible to everyone asks or answers.

- **Invite name.** `Pair` names the invite by the first 4 characters of its code or token, and the code's rendezvous key derives from those 4 only. That key is published (mDNS, DNS), so anyone can search for what went into it; deriving it from the whole code would let them recover the PAKE password offline.
- **Few tries per invite.** An invite is used up once a `Pair` proves its secret, not when one only names it, so a stranger who sees the public half can't burn it (#483). Each `Pair` that names an invite counts as a try; past five tries that invite alone is withdrawn. A name that matches no invite is refused and withdraws nothing.
- **Confirmation digits** come from the session key. The joiner commits to its message before it sees the host's, so a device in the middle running two exchanges gets one blind try at making the digits match (1 in 1,000,000).

## What each flow guarantees

- **Link:** pairing needs the token. A device that only relays fails, because the two sides see different ids. Whoever holds the whole link can use it, or stand in the middle of it, before it is used up; the inviting user's accept is then the only check.
- **Short code:** the secret part is the last 4 characters (30^4 = 810,000). A device that doesn't know them gets one guess per invite. A relay fails. A device that knows the whole code is caught only if the users compare the digits.
- **Nearby:** there is no secret, so the PAKE alone proves nothing about who is on the other end. A pure relay fails, but a device in the middle can run its own exchange with each side. The digits then differ, and only the two users comparing them stops it. That is why the device that asked also waits for its user's confirmation before saving anything.

## Consequences

- `spake2` has had no independent security audit (its README says so) and doesn't claim constant-time code. Passwords here are single-use and random, which limits what timing could reveal. `opaque-ke` has been audited (NCC Group, 2021), but OPAQUE is a client–server protocol built around a stored registration, a poor fit for two peers sharing a one-time code. Revisit if an audited balanced PAKE crate appears.
- Anyone who learns an invite's public half (it can be searched for from the published rendezvous key) can use up that invite with one wrong attempt, or reach the inviting device's address. They need a new invite, not a new device key.
- A mistyped second half of a code also uses up the invite, so the host must make a new one.
- Two hosts whose open codes share a first half (1 in 810,000) can't both be found; the joiner's attempt fails.
- The wire format changed with no version negotiation: both devices need this build (ADR 0004).
