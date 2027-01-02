---

layout: ../layouts/ProseLayout.astro
title: Privacy policy
description: What Waft collects and where your files go.
updated: 29 December 2026
---

Waft sends files from one device to another. It has no accounts and no advertising, it tracks no one, and its developer never receives your files or your contacts. It sends us something only when you choose to: a report you write, a crash report you agree to send, or an anonymous daily note of whether your sends worked, if you choose to share it. This page covers the Waft apps for Windows, macOS, Linux and Android, the web version and this website.

## Your files

Files travel directly between the sending and receiving device, encrypted end to end. When the two devices can't reach each other directly, the encrypted traffic passes through a public relay server run by n0, the makers of the iroh networking library Waft uses. A relay forwards data it can't read and doesn't store it. You can add relays of your own in Settings. Waft uses them, instead of n0's, only while n0's can't be reached. Whoever runs a relay can see which devices use it, their IP addresses and how much they send.

So your contacts can find your device from anywhere, Waft publishes a small signed record to n0's lookup server (dns.iroh.link). The record holds your device ID and the address of your relay server, never your IP address. If that server can't be reached, the desktop and Android apps publish the same record to the BitTorrent Mainline DHT, a public network that anyone can read, and look up contacts there, until the server works again. The web version uses only n0's server.

If you send or receive with a Magic Wormhole code, the two sides meet through the public Magic Wormhole servers (relay.magic-wormhole.io and transit.magic-wormhole.io), which also see only encrypted data. Sending to a LocalSend device stays on your local network.

## What stays on your device

Your device name, profile photo, contacts, transfer history and settings are stored only on your device. Waft creates a device key so your contacts can recognise you; it's kept in your system's secure storage where one exists.

## What other people see

- People you've paired with see your name, your photo and when your device is online, so they can send to you.
- When Nearby is set to Everyone, devices on the same local network can see your device name. If you turn on Bluetooth discovery, nearby Waft users can also see your name and device type while Waft is open. Your photo stays private until pairing. You can limit discovery to contacts or turn it off in Settings.
- Anyone with a share link you made can download what it shares until it expires.

## Feedback and crash reports

When you send feedback from the app or this website, we receive what you write, the kind of report, and the diagnostics shown in the form: app version, platform and system version, how your transfers connected (directly, through a relay, LocalSend or Magic Wormhole) and recent error codes. You can remove any of them before sending. Reports never include file names, contact names, device keys or your IP address.

If Waft closes unexpectedly, it saves a short crash note on your device. The next time it opens, it asks whether to send it and shows exactly what would be sent. Nothing is sent unless you say yes.

Reports are stored as issues in a private GitHub repository that only the developer can read. Some are later made public on usewaft.app/ideas, after anything personal is removed. If you leave an email address, it's stored separately from your report, used once to tell you when your request is done, and then deleted. Addresses that are never used are deleted after a year.

## Whether your sends work

The next time you open Waft after your first transfer, it asks once whether to share whether your sends work. It sends nothing unless you tap Share, and you can turn it off any time in Settings ("Share whether sends work"), which also shows exactly what is sent. Once a day at most, it sends a short anonymous report that holds your platform, the app version, whether it's the first report this week, and yesterday's number of finished and failed transfers and total data sent (rounded to 10 MB), split by how they connected. It also counts why some sends didn't go straight through: how many were declined, how many couldn't connect, how many a holder delivered or took because the contact couldn't be reached, and how many waited 7 days without being delivered. For sends that had to wait for the other device, it counts how many arrived within a minute, an hour, a day and a week, how many didn't, and how many went through a holder. These are numbers only. It has no ID, so reports can't be linked to each other or to you. We store only daily totals, never your IP address, and use them to see whether Waft works and to publish the numbers on usewaft.app/stats. The web version sends no report.

## Permissions on Android

Waft asks for access to the local network (to find nearby devices), notifications (to tell you about incoming files) and, when you choose to, files and photos you pick to send, and the camera when you scan a pairing code. Waft reads the code on your phone: no picture is saved or sent. It runs a background service only while it's set to stay reachable.

If you turn on Find phones over Bluetooth, Waft asks to use Bluetooth while the app is in view. Other people nearby can detect that a device is running Waft even when only contacts can see your name. For an offline send, the sender shares the temporary Wi-Fi password with the selected phone over an encrypted connection. Android can ask you to join that network. Waft releases the connection when the transfer ends.

Android 10 and 11 require location permission for Bluetooth discovery. Android 8 through 12 require it for temporary Wi-Fi networks. Waft does not request your coordinates or use either radio to determine your location.

## Waking Waft on Android

To wake Waft when a contact sends you something, Google delivers an empty signal. It contains no names or files. Only your contacts get the random ID that wakes your phone. Our server (api.usewaft.app) keeps that ID with the token Google gave your phone, deletes them when you turn off **Wake by push** in Settings or after 270 days unused, and lets each ID be woken at most once a minute. It keeps no record of who sent a wake, and never stores your IP address. With Wake by push off, or on a phone without Google Play services, Waft uses its background service instead.

## Updates

The desktop app checks GitHub for a newer version when you open Settings. When you open What's new, the app asks GitHub for the notes of recent releases. GitHub sees these requests as it would any download.

## This website

usewaft.app is hosted on Cloudflare and sets no cookies. It counts visits to its pages with Cloudflare Web Analytics, which uses no cookies and doesn't follow you across sites. The web version's pages, where share links open, aren't counted. The feedback form uses Cloudflare Turnstile to tell people from bots. The download buttons ask GitHub for the latest release. Cloudflare and GitHub may keep standard server logs, such as IP addresses, under their own privacy policies.

## Children

Waft collects no personal data from anyone, including children. An email address you choose to leave with feedback is the only exception, and it's deleted as described above.

## Changes and contact

If this policy changes, the new version appears on this page with a new date. Questions: open an issue at [github.com/Today20092/waft/issues](https://github.com/Today20092/waft/issues).
