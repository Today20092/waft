# 0014: A fixed four-tab nav; advanced features live inside screens

Status: accepted (2026-12-05)

## Context

The nav had six tabs (Send, Receive, History, Contacts, Devices, Settings), more than a phone's bottom bar holds well. Most people have one phone and send a file to a friend now and then; for them Devices is an empty map with an unfamiliar name. The roadmap adds more power features (drop folders, per-contact folders, client links, groups), and each could ask for a place of its own.

We considered tabs that appear once a person needs them (Devices after a second device). We rejected it: the bar would shift under people's thumbs, Apple's guidelines advise against hiding tabs, the feature would only show after the step that needs it, and the core would have to remember which tabs had appeared.

## Decision

- The nav is four tabs that never change on their own: **Send, Receive, People, History**. Settings is a gear in the header on phones and stays at the foot of the sidebar on wide screens. Every platform uses the same nav.
- **People** replaces Contacts and Devices: "Your devices" first, then contacts. The Devices map opens from People instead of having a tab. Groups join People later.
- The bar holds at most five tabs. A feature that needs a top-level place takes an existing slot.
- An empty screen stays visible and shows one plain line and an action ("Add your laptop or tablet").
- Receive keeps its tab, with one line saying files from people and nearby devices arrive by themselves, and a link or code goes here.
- Advanced features stay inside screens, where the decision they change is made:
  - A feature about a contact lives on that contact's page (a save folder per contact, drop folders, sending to a person).
  - Link options (password, longer links, file requests, branding) sit under a collapsed "Link options" on the share-link sheet.
  - Wormhole, LocalSend and holder switches show where they apply, or under "More options" or an "Advanced" group in Settings.
- Success is first-time users finishing a send without help. We check it by watching three to five non-technical people send a photo on a fresh install, before and after, not with new telemetry (ADR 0008).

## Consequences

- No new core state or bridge command: the nav is static.
- `/devices` and `/contacts` become one People route. Old links to either should open People.
- A new feature needs a home in an existing screen before it is built; if none fits, that is a design question, not a new tab.
