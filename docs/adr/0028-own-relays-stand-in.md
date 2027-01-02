# 0028: Your own relays stand in while n0's can't be reached

Status: accepted (2026-12-29; the owner confirmed the stand-in on 2027-01-02). Extends ADR 0017. Issue #323.

## Context

Two devices that can't link directly need a relay. Waft uses n0's. If those are down, such a send waits. A person should be able to add relays of their own.

The issue asks for them "alongside" n0's. iroh gives each device one home relay, the one that answers fastest, and everybody who calls the device comes in through it. iroh doesn't check whether that relay lets the callers in. A person's own relay is often private, and close to them. If it were always in the list, it would often become the home relay. Contacts, new pairings and Request links would then be refused, while n0's relays work fine.

## Decision

- **A stand-in.** A device adds the person's relays when it has had no relay for 10 seconds. It asks n0's again as soon as it is connected and then every 5 minutes, and removes its own once n0's answer. A device that was only offline is back on n0's within seconds.
- **A relay that refuses this device is left out** until n0's are next out of reach or the person adds it again. iroh would stay with it and never come online. Example: a phone that is no longer one of My devices still has the list.
- **The list** is part of Settings, at most 8 addresses, checked with PeerDrop's own rule (`https`, a name, no path). It syncs across My devices (ADR 0017). The newest list wins whole.
- **No link names an own relay.** Whoever opens an invite, app or share link may be a stranger to it, and the link would say whose server it is. When nothing else is left to name, making the link fails with the same message as when no relay answers.

## A relay on waft-holder

`waft-holder` can run a relay for its owner's devices ([guide](../holder-relay.md)).

- **It is PeerDrop's relay server** (ADR 0026), `peerdrop::relay_server`, which limits traffic and connections and asks the app who gets in. Only `waft-core` may use PeerDrop, so the relay is in its module `relay_server`, behind a Cargo feature that only `waft-holder` turns on. The apps don't carry a server.
- **Off by default. When on, it serves only the owner's devices**, unless the config opens it to contacts (the owner, 2027-01-02). There is no setting for everybody: `peerdrop relay run` does that.
- **Who gets in** is a small set of device IDs, made again whenever contacts or My devices change. A group removal overrides contact access until the device rejoins. PeerDrop checks each connection when it opens and again every second.
- **Strangers who are refused still count** towards the month's data. The guide says how to keep them from the port.

## Not chosen

- **Own relays always in the list.** It needs a relay that is open to everyone who may call, strangers with an invite link too.
- **iroh's relay server directly in `waft-holder`.** It would be a second relay server to keep safe, without the limits PeerDrop's has.

## Consequences

- While n0's relays are down, a person with a private relay keeps the link between their own devices. A contact it doesn't let in can't reach them. New pairings and links beyond the local network wait for n0.
- A contact learns the relay's address from the address record a device publishes, as it learns n0's today. That record is public, so the relay's name is too while it is in use.
- Whoever runs a relay sees which devices use it, their IP addresses and how much they send. It can't read what they send.
- Usage counts call a send over any relay `relay`.
