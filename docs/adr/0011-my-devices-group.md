# 0011: My devices is a confirmed, synced group shared with contacts

Status: accepted (2026-12-04)

## Context

Holding sends for offline devices (issue #128) needs to know which devices belong to one person, on their own devices and on their contacts'. Until now "This is my device" was a label one side set alone: the other device never knew, and nothing else did either.

## Decision

- A device becomes a My device only when both sides say so. "This is my device" sends `MyDeviceAsk` on `waft/control/1`; the other device shows the request and confirms by asking back. Declining sends `MyDeviceDecline`.
- The group is a list of entries, one per device that is or was in it, each with the time it last joined or left. Members exchange the whole list (`MyDevices`) on connect and after every change; merging keeps the newer entry per device, and a removal wins a tie. A device that learns it was removed forgets the list, so its old copy can't remove anyone else. Contacts follow the list: members are `MyDevice`, everyone else `Person`. A member may introduce devices the receiver never paired with: they are the same person's.
- Each device sends its group to its online Person contacts (`SharedDevices`), with a `holds` flag per device (false until holding ships). The receiver keeps it on the Contact as `devices`.
- A device marked the old way becomes a request it sent, once, on the first start with groups; if both sides had marked each other they confirm at once.
- Older versions drop a request they can't parse and keep the connection, so new requests to them fail quietly and nothing else changes.

## Consequences

- Device clocks order changes. A clock far off can lose a change made at nearly the same time; version vectors would fix that if it shows.
- A pair where one side runs an older version stays a pending request until both update, so auto-accept from My devices stops for that pair until then.
- The Devices screen reads everything from `Contact` (`kind`, `myDeviceRequest`, `devices`, `route`); no new bridge command was needed.
