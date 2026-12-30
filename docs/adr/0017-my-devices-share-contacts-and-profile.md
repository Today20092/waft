# 0017: My devices keep contacts and rules in step, and set each other's faces

Status: accepted (2026-12-07); amended 2026-12-11 (#567): each device has its own face, where one photo was shared

Extends ADR 0011.

## Static faces (amended 2026-12-18, #671)

Waft saves an animal as the device’s picture on first use. It prefers a picture that none of the known My devices uses. Devices set up separately can have the same animal. Pairing, renaming and adding artwork leave existing choices alone.

The saved picture travels through the existing photo field. The app displays older portraits as they were saved and no longer edits their recipes. A person can choose a plain device icon, stored as an empty photo with the marker `device` in the existing face field. Earlier versions stored an empty choice and an unset picture identically. On upgrade either gets an animal when no saved face exists.

Contacts receive the picture. Before pairing, Nearby shows a local fallback and exchanges no pictures. A face helps people find a device. Pairing establishes its identity.

## Context

Each of a person's devices kept its own contacts, blocks and auto-accept rules, and its own photo. Adding someone on the phone meant pairing again on the laptop (issue #313). For the 2 to 5 devices one person owns, the pattern ADR 0011 uses for the group list is enough; no gossip is needed.

## Decision

- **What syncs.** Each Person contact: whether it exists, its nickname, and whether it is blocked (a contact's send always asks, #308). Since #323, also the person's own relays, as one list with one time: the newest wins whole (ADR 0028). **What doesn't:** the device name, which is how my devices tell each other apart in My devices; and everything tied to one device: save folders (the normal one and a contact's own), favourites, accepted Drop folders, discoverability, the hold switches, theme and sounds. Contacts that are My devices follow the group (ADR 0011), not this.
- **Faces.** A face is a photo, with its Waftling recipe if it has one. Each device has its own, and any member can change any member's. Every member keeps all of them, each with when it last changed, so a change reaches a device that is off through whichever member it meets first, and the newest change wins. A device new to the group, or to faces, starts with the one it wears. "Same face on all my devices" is one more face with an on switch: while on, every device wears it and any change goes to it. Turning it on takes the face of the device it is turned on from. Turning it off keeps it as the face of every device that hasn't picked another since, so nothing changes until someone picks. The member whose face was changed is shown with the new one at once, and as waiting until its own profile says it wears it.
- **How.** `Synced` on `waft/control/1` carries faces and a list of contact entries. Members send a digest when they connect or join (each entry's id and change time, and each face's, #414) and the other sends back only what is newer; after that, the changed entry after each change. A member from before digests answers `Done` instead of `Digested` and is sent everything, as before. Each entry carries when it last changed here, by a person; merging keeps the newer entry, and a removal wins a tie. Only a group member's `Synced` is taken, and only members are sent it, so a device removed from My devices stops hearing changes. Nothing is forwarded: a device that was off gets everything from whichever member it reaches first, a `waft-holder` included.
- **Removals.** Forgetting a contact leaves a removal entry with its time, so an older copy on a device that was off can't bring it back. Pairing with the same device again is a newer entry and wins. Unblocking is a newer entry with `blocked` false, so it syncs like blocking. Removal entries are kept up to 1024, oldest dropped first.
- **Trust.** A contact learned from another of my devices is my contact here too: it connects and sends without pairing again on this device, with the same block. On the contact's side, a device its Person contact lists in its shared devices (`SharedDevices`, ADR 0011) is taken as that person's when it says hello, and added as a contact. That device was already trusted to be theirs for holding and sending; this also lets it connect. It works the other way too (#682): a device calls the ones its contact lists as holding, until each has met it, so what they hold arrives as soon as it is back. One forgotten here isn't called.
- **Photos.** A face travels inline, in a `Synced` of its own (at most 256 KB, under the 384 KB message limit). A contact's own photo, name, device kind and shared devices travel inline only to fill in a contact the receiver doesn't have yet; after that they come from the contact itself, on connect, as before. A full sync is split into messages under 300 KB.
- **Versions before faces** (`waft/control/1` level 1 and below) shared one photo in `Synced`. This one ignores that photo and says it has the newest, so they send none. It sends them no faces, and their page says to update Waft there instead of offering a face. Contacts and rules still sync both ways.
- **Older versions** drop `Synced`, which they can't parse, and keep the connection. They keep their own contacts and rules, and nothing else changes for them.

## Consequences

- Every member stores every member's face, at most 256 KB each.
- Faces replaced by the shared one are gone: turning it off doesn't bring them back, so the app asks first.
- Contacts may see a different face on each of a person's devices.
- Device clocks order changes, as in ADR 0011; a clock far off can lose a change made at nearly the same time.
- A full sync, to a member from before digests, carries each contact's photo, so a person with many contacts sends a few hundred KB more between those devices each time they connect.
- A contact sees each of my devices that connects to it as a contact of its own, shown as one person with the device that paired (the UI already groups contacts that list each other's devices).
