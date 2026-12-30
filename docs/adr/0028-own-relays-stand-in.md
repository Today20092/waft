# 0028: Your own relays stand in while n0's can't be reached

Status: accepted (2026-12-29). Extends ADR 0013 and ADR 0017. Issue #323.

## Context

Two devices that can't link directly need a relay. Waft uses n0's. If those are down, such a send waits. A person should be able to add relays of their own, and `waft-holder` should be able to run one.

The issue asks for them "alongside" n0's. iroh gives each device one home relay, the one that answers fastest, and everybody who calls the device comes in through it. iroh doesn't check whether that relay lets the callers in. The holder's relay is private by default. If it were always in the list, it would often become the home relay, because it is close. Contacts, new pairings and Request links would then be refused, while n0's relays work fine.

## Decision

- **A stand-in.** A device adds the person's relays when it has had no relay for 10 seconds. It asks n0's again as soon as it is connected and then every 5 minutes, and removes its own once n0's answer. A device that was only offline is back on n0's within seconds.
- **The list** is part of Settings, at most 8 addresses, checked with PeerDrop's own rule (`https`, a name, no path). It syncs across My devices (ADR 0017). The newest list wins whole.
- **Links stay on n0's relays.** A Link share uses a one-time key, which a private relay refuses, and a link that names the person's server would say whose it is.
- **The holder's relay is off** until its config names a domain. It then serves the holder and My devices. `relay_for = "contacts"` adds contacts that aren't blocked. It asks the contact list on each connection, so a new device needs no restart.
- **PeerDrop first (ADR 0026).** PeerDrop's relay server is inside its command, serves anybody and has no access list, so `waft-holder` runs iroh's relay server directly for now. This adds no transfer path to Waft.

## What PeerDrop would need

Move the relay server from `peerdrop-cli` to a public library, with a hook that is given the caller's device ID and says yes or no. `waft-holder` can then use it and drop its own `iroh-relay` dependency.

## Not chosen

- **Own relays always in the list.** It needs a relay that is open to everyone who may call, strangers with an invite link too.
- **Opening the holder's relay by default.** It would carry strangers' traffic at the owner's cost.
- **`relay_for = "everyone"`.** `peerdrop relay run` already does this, with limits on speed and volume.

## Consequences

- While n0's relays are down, a person with a private relay keeps the link between their own devices. A contact can't reach them through it. `relay_for = "contacts"` fixes that for contacts who can call them. New pairings and links wait for n0.
- A contact learns the relay's address from the address record a device publishes, as it learns n0's today. That record is public, so the relay's name is too while it is in use.
- Whoever runs a relay sees which devices use it, their IP addresses and how much they send. It can't read what they send.
- A device removed or blocked keeps a relay connection it already has until that ends.
- Usage counts call a send over any relay `relay`.
