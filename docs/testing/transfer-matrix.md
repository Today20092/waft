# Transfer matrix

Run for #22 on 2026-12-01, branch `ticket/22-transfer-matrix`, one Windows 11 PC. Read it with
the honesty rule in mind: each row says what it **actually ran on**, and `not run` means nobody
tried it, not that it passes.

Legend: **pass** ran and worked · **n/a** the combination can't exist · **not run** not tried (reason given).

## Automated (in `crates/waft-core/src/tests_network/`)

Two or three in-process Cores over loopback, mostly through the `Core` interface. The relay never
answers in tests, so every test runs on direct addresses and mDNS, like an offline LAN. The
exceptions are in `relays.rs`, with the relay that `waft-holder` runs on this machine:
`a_send_goes_over_our_own_relay_while_n0s_cannot_be_reached` has no direct path, and
`a_holders_relay_serves_my_devices_and_cuts_off_one_that_leaves` checks who gets in.

| Case                                                | Test                                                                  | Result                                                       |
| --------------------------------------------------- | --------------------------------------------------------------------- | ------------------------------------------------------------ |
| Paired send, resend from History                    | `pair_then_send_on_the_lan_and_resend_from_history`                   | pass (existing)                                              |
| Paired send after a restart (mDNS reconnect)        | `after_a_restart_contacts_reconnect_over_mdns_and_send`               | pass (existing)                                              |
| Pair by short code / by link / from Nearby          | `pairing_by_short_code_works_without_a_relay`, `paired()`, `nearby()` | pass (existing)                                              |
| Link receive (incl. with the relay down)            | `a_link_share_works_when_the_relay_never_comes_online`                | pass (existing)                                              |
| Conflict: replace                                   | `an_untrusted_offer_waits_and_replace_overwrites`                     | pass (existing)                                              |
| Conflict: keep both (`name (1).ext`)                | `pair_then_send_on_the_lan_and_resend_from_history`                   | pass (existing)                                              |
| Cancel at the conflict question                     | `cancelling_at_the_conflict_question_drops_the_partial_download`      | pass (existing)                                              |
| Multi-recipient send (`Core::send` to two contacts) | `one_send_reaches_two_contacts`                                       | pass (new)                                                   |
| Nearby send, receiver accepts                       | `a_device_in_nearby_sends_after_its_receiver_accepts`                 | pass (new)                                                   |
| Cancel mid-way, by receiver and by sender           | `either_side_can_cancel_mid_way`                                      | pass (new)                                                   |
| Network change mid-transfer                         | `a_transfer_carries_on_through_a_network_change`                      | pass (new), weak: see below                                  |
| Cut-off download resumes when sent again            | `a_cut_off_download_resumes_when_sent_again`                          | pass (new)                                                   |
| 1 GiB                                               | `a_gigabyte_arrives_intact` (`#[ignore]`)                             | pass (new): 57 s, about 3 GiB of temp files, removed on exit |

Run the 1 GiB test with `cargo test -p waft-core a_gigabyte -- --ignored`. It is ignored by
default so `cargo test` stays light. The five new default tests add about 12 s and use 128 MiB
files written in chunks. The four tests that run a live transfer (all but `one_send_reaches_two_contacts`) ran three times in a row without a failure.

Limits to know:

- "Network change" calls `Core::network_changed()` on both ends while a transfer runs. On
  loopback no path actually changes, so this proves the call doesn't break a transfer, not that
  a real Wi-Fi to mobile switch recovers. That needs a device.
- "Resume" is a retry of the same files after the connection was cut (here by blocking the
  sender). It is not an automatic reconnect inside one transfer; the user (or Outbox) sends again.
- Multi-recipient covers two paired contacts. Link recipients can't be mixed with others
  (`Core::send` rejects that by design).

## Automated through the UI (`e2e/transfer.spec.ts`)

Two Chromium contexts on the dev server with the browser core (`pnpm e2e:transfer`, after
`node crates/waft-web/build.mjs --dev`). CI's `transfer` job runs it on every UI or Rust change.
Browsers are relay-only, so it sends real traffic through n0's public relay.

| Case                             | Steps the test takes                                                                                   | Result           |
| -------------------------------- | ------------------------------------------------------------------------------------------------------ | ---------------- |
| Paired, relay, browser → browser | host opens Add a contact; joiner pastes the invite link; host accepts the pair request                 | pass (automated) |
| Send to a contact, accept, save  | joiner picks a 64 KiB file, picks the contact, sends; host accepts; the download matches byte for byte | pass (automated) |

The Windows ↔ browser rows below stay manual: they need the Core harness or the desktop app.

## Phone notifications (#685)

**Partial Android coverage.** See [the Mac and Android run](#mac-and-android) for the two notification taps checked on 0.16.0. The full checklist below still needs a run on the newer build. Record the model, OS, build, channel settings and whether the app was visible, backgrounded or killed. Use a second device. Start with All transfers. Repeat the shared rows on iPhone within the background time iOS grants Waft. Use the regular Android package for push and APK updates because Waft Dev has neither.

| Case                           | Check on the device                                                                                                                                                                                                                                                                                                                                                                                                    |
| ------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Visible, Home, lock and return | Leave an unanswered offer, pair request or filename clash. One alert appears while away, disappears on return and reappears once if still pending. Rotate and open a permission dialog without leaving. Neither should generate a second alert. Answer elsewhere, cancel or let it expire and check that it stays gone.                                                                                                |
| Simultaneous questions         | Send two offers, then tap the second body and check its sheet. Use Accept on one and Decline on the other. Undo within five seconds, then decline again. Only the chosen sender should see each answer. Repeat with Keep both and Replace. Verify the saved bytes and require unlocking before replacement.                                                                                                            |
| Trust and consent              | Try a stranger, a contact, My devices with automatic acceptance on and off, a Drop folder and a held offer for another device. Check the stranger label, automatic saves, in-app folder consent and Take here or Leave it. An incoming My devices request opens People. Blocking or answering clears it. Outgoing requests stay quiet.                                                                                 |
| Results and retries            | Send and receive a file, a folder, text and an already saved file. Tap a batch and Open to check the latest row and file. Two contacts named alike stay separate. Cut the connection, retry a partial result and check an unconfirmed delivery. Look for one final result, quiet automatic retries and no success on cancellation. Deliver a held send after reconnect and verify one result.                          |
| Fast batches                   | Send many small files from several contacts during a large transfer. Tap the first result while the next is pending. Repeat with Open. Verify the tapped bytes, then the final count, name, Details row and bytes for each contact. Check for missing results or rate warnings in logcat. Repeat on desktop.                                                                                                           |
| Delivery correction            | Lose both final replies. Tap the alert. Confirm one recipient and kill Waft before the update appears. Restart and check the alert offers Check delivery for the other recipient. Confirm both and check it disappears, even after a kill during cleanup. Compare manual check and retry with History. A failed LocalSend should offer Details only.                                                                   |
| Preferences and lock screen    | During a named transfer with 16 unresolved sends, turn on Hide names and lock immediately. Progress must lose its name before the results finish appearing. Check previews and questions for names, filenames and text. Kill Waft just after saving the setting and restart it. Old names must stay gone. Repeat in Needs attention and Off.                                                                           |
| Permission and channels        | Deny Android 13+ notification access on first launch. Grant it in Settings, return and leave again with an open question. Expect one alert, no replay of past results. Mute only Transfers and requests and check Waft reports blocked. Re-enable and repeat. Also check pre-13 Android and iOS denial and grant.                                                                                                      |
| Service and progress           | Run a large send and receive. Expect one silent low-priority Transfers in progress notice. Tap for History. A send goes on while away. Only without the service does it pause: the other side then shows "Paused, waiting for the sender" and one row at the end. After the last transfer, expect quiet Ready to receive or no service. Check Android 15 timeout and resume, and Android 16 Live Update where allowed. |
| Open detail screen             | View Sam’s contact details and tap Lee’s My devices request. People should show Lee’s request. Leave old.txt open in History. Tap progress for another transfer. Check the old dialog disappears. Repeat with a result notification and verify its file opens in place of old.txt.                                                                                                                                     |
| Window closed, core alive      | Swipe away with the service running. Tap the second offer. Interrupt navigation by recreating the window before the route renders. Reopen within 60 seconds and check the destination appears once. Repeat after 60 seconds and expect no replay. Try Accept, Decline, Undo, People, Details and Open.                                                                                                                 |
| Process killed                 | Let the OS kill the process. Open a saved result from the shade. Check the right History row, then reopen Waft and check the tap is gone. Old decisions must never accept a new offer or replace a file. Wait for a fresh offer. On iPhone repeat from the lock screen and check the action buttons after suspension.                                                                                                  |
| Delayed push and Doze          | Leave a result or question from A showing. Within two minutes, have B wake Waft in Doze. Test a stopped service, refused start, failed promotion and dead process. Expect redial or a waiting reminder even alongside A. Resume clears the reminder. Repeat with downgraded priority, a muted channel, push off and alerts off.                                                                                        |
| Force-stop and update          | Force-stop prevents push until manual launch. Install an update with presence on and open Waft by its icon. The Updates reminder should disappear.                                                                                                                                                                                                                                                                     |

## Sharing into Waft on Android (#910)

**Not run on a phone yet.** Unit tests cover the screen, and headless Chromium showed that a share leaves no page behind it to go back to. Only a phone shows which app Back opens.

| Case                   | Check on the device                                                                                                                                                                                       |
| ---------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Back after a share     | Share a photo from Photos to Waft, pick someone, tap Send, then go Back during the transfer. Photos should show, and the send should finish. Repeat with Waft closed, on Settings, and with a sheet open. |
| Back after a favourite | Pick a favourite in the share menu, then go Back at once. Photos should show, and the send should finish.                                                                                                 |
| Files picked before    | Pick a file in Waft and leave it unsent. Share a photo and send it. Only the photo arrives, and Send more shows the picked file.                                                                          |

## Manual matrix

Where `Ran on` says "Core harness", the Windows side was a scratch binary: `waft-core` started
with its real (non-test) relay setting and a file-based platform, driven by event handling. It is
the same Core the app embeds, **not the Tauri shell**. The browser side was the real web build
(`pnpm build:web`, served with `vite preview`) in headless Chromium driven by `playwright-core`.
Both ran on this PC, so "relay" rows were real traffic to n0's public relay, not a simulation.
The scratch binary and scripts are not committed.

### Windows ↔ browser

The browser has no mDNS and no UDP, so it only ever has a relay address: its invite link carries
`addrs: [{"Relay": "https://use1-1.relay.n0.iroh.link./"}]`, and the Send screen reads "Via relay".
That is why the LAN and Nearby cells are n/a.

| Mode   | Network | Direction         | Result | Ran on                                                                                                                                                                                                                       |
| ------ | ------- | ----------------- | ------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Paired | LAN     | either            | n/a    | browser is relay-only                                                                                                                                                                                                        |
| Paired | relay   | Windows → browser | pass   | Core harness hosted an invite link; browser joined by pasting it (Contacts → Add a contact → Link); host accepted; browser accepted the offer; the 3 MB file downloaded and matched byte for byte. Took 10–20 s after Accept |
| Paired | relay   | browser → Windows | pass   | same pairing; browser picked the contact and sent; the Core harness accepted the offer; file matched byte for byte. Screen read "Via relay · about 120 KB/s", 3 MB in about 15 s                                             |
| Nearby | LAN     | either            | n/a    | Add a contact → Nearby says "Nearby doesn't work in a browser"                                                                                                                                                               |
| Nearby | relay   | either            | n/a    | Nearby is mDNS only                                                                                                                                                                                                          |
| Link   | LAN     | either            | n/a    | browser is relay-only                                                                                                                                                                                                        |
| Link   | relay   | Windows → browser | pass   | Core harness shared a file; browser pasted the link on Receive; browser download matched                                                                                                                                     |
| Link   | relay   | browser → Windows | pass   | browser's "Share a link" gave a link; the Core harness received it; file matched                                                                                                                                             |

### Windows ↔ Windows (two desktop instances)

| Mode   | Network | Result                                                                                                              | Ran on                                                                                      |
| ------ | ------- | ------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------- |
| Paired | LAN     | pass                                                                                                                | two real app windows on one PC (next table), and the automated tests                        |
| Nearby | LAN     | pass                                                                                                                | automated (`a_device_in_nearby_sends_after_its_receiver_accepts`). App windows: **not run** |
| Link   | LAN     | pass                                                                                                                | two real app windows, and the automated tests                                               |
| Code   | direct  | pass                                                                                                                | two real app windows through the public Magic Wormhole mailbox                              |
| any    | relay   | not run for the app. The browser rows above exercise the relay with a Windows Core, but no Windows↔Windows pair did |                                                                                             |

Both Windows instances share one PC, which can't tell LAN from loopback.

#### How each send ended, on both devices (#595, 2026-12-12)

Two debug builds of the app with their own `WAFT_DATA_DIR`, driven through the WebView (see
`.claude/skills/run-waft/SKILL.md`). Files were compared by SHA-256.

| Case                                        | Sender says                            | Receiver says                    | On the receiver's disk                             |
| ------------------------------------------- | -------------------------------------- | -------------------------------- | -------------------------------------------------- |
| Accepted: 3 MB and an empty file            | Sent                                   | Done                             | both, identical                                    |
| Declined                                    | Declined                               | Declined                         | nothing                                            |
| Nobody answers for 10 minutes (#773)        | No answer yet                          | Cancelled                        | nothing; by automated test only                    |
| Same name, other content, keep both         | Sent                                   | Done                             | `photo (1).bin`, identical; the old file is kept   |
| Same file sent twice                        | Sent                                   | Already on this device           | one copy                                           |
| Cancelled midway by the sender (1.5 GB)     | Cancelled                              | Cancelled                        | nothing                                            |
| Cancelled midway by the receiver            | Declined                               | Cancelled                        | nothing                                            |
| One of three can't be saved (folder denied) | 2 of 3 delivered, 1 failed             | 2 of 3 saved, 1 failed           | the other two                                      |
| Then Retry failed                           | Sent, in the same row                  | a row with only the missing item | all three; the two saved before were not rewritten |
| Old file locked by another program, Replace | Sent                                   | saved under another name         | `locked (1).bin`, not compared                     |
| Receiver killed midway, then started again  | Sent, after the receiver accepts again | Done                             | one copy of 1.5 GB                                 |
| Sender killed midway, then started again    | Unconfirmed, then Failed (#616)        | Failed                           | no finished file before retry                      |
| Receiver not running, started later         | Waiting, then Sent                     | Done                             | one copy; the Outbox is empty                      |
| A folder of 500 small files                 | Sent                                   | Done                             | 500, identical, in 8 s with a debug build          |
| Link                                        | Download served                        | Done                             | identical                                          |
| Wormhole code                               | Received by device                     | Done                             | identical                                          |

Not covered by that run, and why:

- **Real notifications: not run.** Windows notifications are turned off on that PC. What each end
  announces, the private texts, attention only and stale buttons are covered by the tests in
  `notify.rs`, `notifications.rs` and `src/i18n`.
- **A lost confirmation (Unconfirmed, Check delivery)** can't be timed by hand: automated
  (`a_lost_confirmation_*`, `an_edit_after_sending_keeps_a_lost_reply_unconfirmed`).
- **Full disk, sleep, a switch of network, held sends through a holder:** automated only, with
  simulated storage and devices.
- **Real LocalSend app, older Waft versions, Safari and Firefox, phones, screen readers: not run.**
  No phone was attached. Older versions are covered by tests that send their messages.

Retested the sender kill on macOS on 2026-12-21 (#616) with two debug desktop instances.
Killed the sender after 3.25 MiB of a 1.5 GiB file. On restart, one row under Needs attention
named the file and contact. It stayed Unconfirmed while the receiver was saving. The Outbox
was empty. Once the receiver reported failure, the same row offered Retry failed.
The test harness timed out during that retry. Repeated with 64 MiB, killed after 4.5 MiB,
then chose Retry failed. The original row changed to Sent and one file matched by SHA-256.

### Mac and Android

On 2026-12-21, a Galaxy S25 Ultra (Android 17) and a Mac both ran the installed Waft
0.16.0. Android had verified the usewaft.app links and allowed notifications. We left
network settings unchanged. We compared SHA-256 hashes for every file reported as a match.

| Check                               | Result                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| ----------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Open a share on Android             | One live browser link opened the expected Receive screen 30/30 times via ADB, ten each from a cold start, the background and the foreground. Each appeared within 1.5 s. A separate 64 KiB download matched. Tapping inside a messaging app remains untested.                                                                                                                                                                                        |
| Android → Mac                       | A 64 MiB file matched with Waft in the background on Android. Tapping **Download served** opened the right share.                                                                                                                                                                                                                                                                                                                                    |
| Mac → Android                       | Force-stopped Waft mid-receive. No final file appeared in Downloads. Reopened the link, tapped **Receive** and returned Home. The 64 MiB file finished in the background and matched. We did not measure whether the retry reused any bytes.                                                                                                                                                                                                         |
| Folder both ways                    | Sent a folder from the Mac and picked it on Android to send back. Both files (32 KiB and 512 KiB) matched on each leg.                                                                                                                                                                                                                                                                                                                               |
| Android → Mac browsers              | Chromium downloaded the folder as a ZIP. Both extracted files matched. Safari reported “Network problem: the sender didn't answer” on the same live link ([#695](https://github.com/Today20092/waft/issues/695)).                                                                                                                                                                                                                                    |
| Paired send to a two-device contact | The phone appeared online. The Mac waited for acceptance, queued the 256 KiB file, then reported that the other computer was delivering it. After the prompt appeared on Android, we returned Home. Tapping the alert opened the right offer. We accepted once and found one matching file. Mac History showed Sent. Android showed Cancelled and then Done in separate rows a minute apart ([#631](https://github.com/Today20092/waft/issues/631)). |

On the Mac, Chromium also fetched the same 64 KiB browser share before and after Safari
failed. Both copies matched. A 64 MiB desktop share exceeded a 75 s Chromium test window.
A repeat showed about 99 KB/s and the desktop logged relay throttling. Completion was
unverified. In two 1 MiB browser tests we closed the receiver after the filename appeared.
A fresh session fetched the whole file each time. After **Stop sharing**, a new receiver
reported failure and downloaded nothing.

Since #695 the web app opens relay connections without the dot that ends n0's host names, which
Safari's certificate check refused. Playwright's WebKit makes a link with dotted names blocked.
Safari on a real Mac still needs a retest, sending and receiving.

**Paired retest on 2026-12-21 ([#631](https://github.com/Today20092/waft/issues/631)).**
Used a separate Waft Dev debug install on the Galaxy S25 Ultra with notifications and
local network access enabled. Both sides used `eea578e` plus the #707 fix in progress,
including #708 and #713. A temporary Mac harness ran Waft cores for the sender,
its holder and the phone's second device. It exercised the core without the Mac UI.

- Sent three distinct 256 KiB files to the two-device contact. Accepted once on
  Android in the foreground, through a notification after going Home, and after
  restarting Waft Dev and waiting for presence. The alert opened the right file.
- All three SHA-256 hashes matched. The sender completed each send with an empty
  Outbox. The other device withdrew its prompt. The phone showed one Done row per
  file, with no Cancelled row for the same send. The holder still listed one copy
  at the first two completions. We did not time its cleanup.
- The first restart trial timed out with the harness's in-process address lookup
  and disabled external relays. The repeat used normal network lookup and relays
  with fresh pairings. It passed. This does not isolate the cause of the timeout.

**Follow-up.** Repeat the notification checklist with the phone locked and after
Android kills the process. The hotspot (#250) and VPN comparisons remain open.

Separately, 79 core tests matching `interrupted`, `restart` or `notif` passed on the Mac
at `774f2e1` (PeerDrop `867a37e7`). Those tests include loopback transfers. The phone
still ran 0.16.0.

### Waft ↔ the Magic Wormhole program (#843, 2026-12-30)

On one Windows PC: `waft-core` with the `peerdrop-wormhole` crate, against the Python program 0.25.0, with
a mailbox server and a transit relay of its own on loopback. Generated files, compared by hash. Waft ran as the
ignored tests in `tests_network/codes.rs`, not as an app window. The rows ran with 0.1.0; with 0.1.1, which needs
a folder's room only once, the received folder, the refusal and the cancel ran again and passed, and a 400 MB folder
took at most 402 MB on disk.

| Case                                     | Waft sends                             | Waft receives                                |
| ---------------------------------------- | -------------------------------------- | -------------------------------------------- |
| A file, and an empty file                | pass                                   | pass                                         |
| A folder with a subfolder                | pass                                   | pass                                         |
| A folder of 2.6 GB                       | not run                                | pass: hashes equal, nothing left to clean up |
| Refused                                  | pass: Declined                         | pass: no room, and the program hears it      |
| Waft cancels midway, a file and a folder | pass: Cancelled, and the program stops | pass: Cancelled, nothing left                |
| The program is killed midway, both kinds | pass: Failed                           | pass: Failed, nothing left                   |

**Not run** with the crate: app windows, a phone, the public servers, two computers, macOS, Linux, and other
Wormhole programs. The rows for Wormhole in the tables above and below are from Waft's own code before #843.

### Windows ↔ Android

Run on 2026-12-02 for #15 (PR #43): a Galaxy S25 Ultra (Android 17) over USB adb, against a
debug desktop build with its own `WAFT_DATA_DIR`. The phone runs a full-tunnel Tailscale VPN, so
its LAN traffic goes into the tunnel: "direct" below is iroh's direct path over the tailnet, and
multicast (mDNS, LocalSend discovery) is refused by the system.

| Mode     | Network                 | Direction         | Result  | Ran on                                                                                                                                                    |
| -------- | ----------------------- | ----------------- | ------- | --------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Paired   | direct (Wi-Fi + VPN)    | Windows → Android | pass    | 50 MB, sha256 matched; 400 MB in about 25 s; 1.5 GB cancelled mid-way from the phone, no partial file                                                     |
| Paired   | direct (Wi-Fi + VPN)    | Android → Windows | pass    | 47 MB in 4 s with the app in the background; a folder (fixed in #43)                                                                                      |
| Paired   | mobile data, then Wi-Fi | Android → Windows | pass    | Wi-Fi off: send completed in 150 ms; Wi-Fi back on: completed                                                                                             |
| Paired   | offline, then back      | Android → Windows | pass    | queued in the Outbox, phone app force-stopped, delivered 4 s after the PC came back                                                                       |
| Nearby   | LAN (VPN off)           | either            | pass    | needed Android's local network permission (#48); this PC's multicast never reaches the phone, so the phone lists it by looking it up back; paired by code |
| Link     | direct                  | Windows → Android | pass    | `waft://receive` opened as a link (the QR path, #43); folder saved to Downloads                                                                           |
| Link     | direct                  | Android → Windows | pass    | file matched                                                                                                                                              |
| Wormhole | relay                   | both              | pass    | file Android → Windows, folder Windows → Android                                                                                                          |
| any      | relay only              | either            | not run | relay can't be forced without turning off the phone's VPN, which carries the remote session                                                               |

Follow-ups: #44 (phone-to-contact control messages lag behind a full-tunnel VPN) and #45 (the app
closes once when Samsung relaunches it after an in-place update).

### Android ↔ browser

Same phone; the browser was this branch's web build (`pnpm build:web`, `vite preview`) in
headless Edge on the PC, driven over the DevTools protocol. Browser transfers are relay-only.

| Mode   | Network | Direction         | Result | Ran on                                                                       |
| ------ | ------- | ----------------- | ------ | ---------------------------------------------------------------------------- |
| Paired | relay   | Android → browser | pass   | browser joined the phone's invite link, phone accepted; 3 MB, sha256 matched |
| Paired | relay   | browser → Android | pass   | browser accepted by the phone; saved to Downloads                            |
| Link   | relay   | Android → browser | pass   | 3 MB, sha256 matched                                                         |
| Link   | relay   | browser → Android | pass   | phone opened the link as `waft://`, filled in Receive; 2 MB, sha256 matched  |
| Nearby | any     | either            | n/a    | browsers have no mDNS                                                        |

Not changed on this machine: network, firewall, router. A LAN-versus-relay choice was only
possible where the transport decides it (the browser).

### Android ↔ Android without a shared network (#250, #572)

Waft Dev on emulators, 2026-12-26. [Android setup and checks](../android.md#bluetooth-transfer-checks)
lists the file sizes, network settings and cases still to check on real phones.

| Mode                      | Ran on                                       | Result                                                                                                      |
| ------------------------- | -------------------------------------------- | ----------------------------------------------------------------------------------------------------------- |
| QR, Wi-Fi Direct fallback | Android 15 and 17                            | Both directions passed. Stop removed the group after returning from Send.                                   |
| Bluetooth, unpaired       | Android 15 and 17                            | With mobile data off and no saved Wi-Fi, the JPEG and 500 MB video matched in both directions through Send. |
| Bluetooth, Contacts only  | Two Android 15 devices and an unpaired third | The pair found each other and sent. The third device saw neither of them.                                   |
| Hardware                  | Galaxy S25 and another Android 10+ phone     | Not run. Check both hotspot types, both directions and reconnection after cancellation.                     |

### Waft ↔ PeerDrop programs (#597, 2026-12-13)

The far end is the `peerdrop` command, or the Python implementation written from the spec. Every file was compared byte for byte.

| Path                         | Waft     | What was run                                                                                                                                                 | Result              |
| ---------------------------- | -------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ | ------------------- |
| One PC                       | Windows  | `node scripts/peerdrop-app-check.mjs`: App access through the UI, both directions by link and Nearby, 300 MB, asking, refusing, removing access mid-transfer | pass (29 of 29)     |
| Internet, direct             | Windows  | 50 MB to, and a 30 MB folder from, a GitHub runner in another network; a program without a token was refused                                                 | pass                |
| Internet, n0's relay         | Chromium | `e2e/peerdrop.spec.ts`: 2 MB each way                                                                                                                        | pass, about 40 KB/s |
| Relay on the same PC         | Chromium | the same test with 300 MB: to a program in 40 s, from one in 36 s; the core held 22 MB and 5 MB of memory                                                    | pass, about 8 MB/s  |
| Two computers on one network | any      | needs a second computer                                                                                                                                      | **not run**         |
| Emulator on the same PC      | Android  | `node scripts/peerdrop-android-check.mjs`: 100 MB each way by link, App access, one copy on a second try, removing access. Nearby needs a phone              | pass (7 of 7)       |
| Local network and internet   | Android  | needs a phone: the same script, with the phone attached                                                                                                      | **not run**         |
| Local network and internet   | iOS      | needs an iPhone                                                                                                                                              | **not run**         |

### Waft ↔ PeerDrop v2 (#639, 2026-12-16)

Waft on the standalone `peerdrop` library at commit 8eb7143, against the `peerdrop` command built from that commit, which speaks v2 by the links Waft and it give out, and PeerDrop's Python implementation, which reads v1 links only.

| Path   | Waft    | What was run                                                                                                                                               | Result                                                                                                |
| ------ | ------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| One PC | Windows | `node scripts/peerdrop-app-check.mjs` with `PEERDROP_PYTHON`: the command both ways by link and Nearby, folders both ways, 300 MB, App access, removing it | All 28 passed. Python sent a file and folder and fetched a folder using the v1 links from App access. |

### PeerDrop v2 release checks (#651, 2026-12-17)

Windows, with the standalone command and Waft both using PeerDrop `c40814b8`.
The command sent a folder with two files, one inside a subfolder, to Waft
and fetched it back over loopback. Both runs matched the paths and SHA-256
hashes after each transfer. To repeat, set `PEERDROP` to the absolute path
of the command and run
`cargo test -p waft-core --lib peerdrop_cli_round_trip -- --ignored`.

Chromium and Firefox each sent and received 2 MiB over the public relay.
The browser tests checked SHA-256 after each transfer. The Firefox test
suppresses a premature cancel event from Playwright's file chooser, so it
doesn't verify native picker cancellation.

Waft Dev from `7b276e6d` on a physical Samsung SM-S938U running Android 17
fetched a random 2 MiB file from the Windows command and sent it back via
the system file picker. Each direction used its own single-use v2 link.
The installed APK matched the local build. The original, phone download
and returned copy all had SHA-256
`b500594c489b968779f9cc452dff96354cd6ade7a5de715a4a22ec45b9848592`.
The connection route wasn't measured.

On 2026-12-25, macOS 27.2.1 on Apple silicon ran the same loopback check
with Waft at `66e71e46` and the published PeerDrop 0.1.0 command for
`aarch64-apple-darwin`. The command sent a folder containing a 3,000,000-byte
file in a subfolder and a five-byte text file to Waft, then fetched it back.
Paths and SHA-256 hashes matched in both directions. The test used the core
and a separate command on one Mac. It did not exercise the desktop UI,
discovery, a relay or a second physical device.

On Linux loopback, the CI comparison for `e0385d49` measured 182.8 MiB/s
for a large send versus 169.1 on main. Sending 10,000 files took 3,861 ms
versus 4,278 ms overall. The wire portion took 1,906 ms versus 1,896 ms.
These results cover one host. [PeerDrop #34](https://github.com/Today20092/peerdrop/issues/34)
tracks the separate network and recovery benchmarks.

On Windows, the optimized PeerDrop build passed its loopback control
against itself, seven persistent-session tests and 24 recovery cases using
25 MiB inputs. Paged metadata took 27 MiB of peak heap for 25,000 entries
and 278 MiB for 250,000. This measured offers and answers without creating
directories. Other builds were running. These checks don't measure
competing transfers or recovery of a 50 GB file.

### PeerDrop v2 recovery on Android (#640, 2026-12-16)

Waft Dev (`app.usewaft.android.dev`, a debug build of 97d0727b) on a physical Samsung SM-S938U, Android 17, fetched a separate 320 MiB random file in each test from the Windows `peerdrop` command at 8eb7143. Each link allowed one delivery. A script drove the app over adb and its debugging port, and compared each saved file's SHA-256 with the original. Every row ended with one whole file, a matching SHA-256, and no hidden pending file or `.part` left beside it.

| What happened mid-fetch        | How it was made to happen                                                  | Result                                                                                                                                                                                                                                                                                                                             |
| ------------------------------ | -------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| The app went to the background | Home key at 25 %                                                           | Pass. Waft sends PeerDrop `pause` with reason `backgrounded` (the command reports "it was paused; what arrived is kept" but doesn't print the reason). No bytes moved while away. Reopening Waft Dev went on under the same delivery.                                                                                              |
| Android killed the app         | `kill -9` at 27 %, so the process ID changed                               | Pass. The pending file stayed. Fetching the same link again went on from the 92 MB kept in it (the new fetch asked for 243,583,127 of 335,544,320 bytes) and published that same file.                                                                                                                                             |
| Storage filled up              | Filler files in `/data/local/tmp` until the disk had 0 bytes free, at 25 % | Pass. Waft reported a storage failure and deleted its pending file. After the filler went, the same link fetched the file again from the start.                                                                                                                                                                                    |
| Storage access was taken away  | A picked folder (`Download/R640Tree`) moved away at 25 %, then made again  | Pass, with a limit: Android 17 has no adb command to take back a folder grant, so this stands in for it. Waft reported a storage failure when it couldn't publish the file. After the folder came back, the same link fetched one whole file into it. The `.part` stayed in the moved-away folder, which Waft can no longer reach. |

Before the fix in 71f48b24 the kill test left a 107,898,512-byte hidden pending file next to the saved one, because a fetch into Downloads always started a new file. `a_fetch_cut_off_by_a_restart_carries_on_in_its_part` in `crates/waft-core/src/transfer/carrier/peerdrop/loopback.rs` fails without that fix.

### PeerDrop 0.3.0, the frozen v2 (#651, 2026-12-30)

Waft at `3ebf9bc0` in debug builds, against the `peerdrop` 0.3.0 command from its GitHub release. The phone is an emulator (Android 17, x86_64) on the same Windows PC running Waft Dev, so these rows say nothing about speed, Nearby or a phone maker's behaviour. Files were compared by SHA-256.

| Path                             | What was run                                                                                                 | Result                                                                                     |
| -------------------------------- | ------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------ |
| Windows app ↔ command            | `node scripts/peerdrop-app-check.mjs`, with a v1 link among its steps, without the Python implementation     | All passed, once the script closed the "Received" sheet that covered the next offer (#893) |
| Emulator ↔ command               | `WAFT_DEV=1 node scripts/peerdrop-android-check.mjs` with 20 MB and with 100 MB                              | pass (7 of 7) both times; Nearby skipped                                                   |
| Windows app ↔ emulator, Contacts | Paired by invite link. 3 MB and an empty file to the phone, 3.1 MB back, then an offer declined on the phone | pass; the sender saw Declined and nothing was saved                                        |
| The phone's app killed midway    | `am force-stop` at 8.7 of 67.1 MB, then started again                                                        | pass: it asked again, one identical file                                                   |
| Physical phone                   | See the table below                                                                                          | pass bar the link beside this VPN; VPN off, network change, relay **not run**              |
| Mac, Linux, iOS and browsers     | by hand                                                                                                      | **not run** with 0.3.0                                                                     |

One more case from the kill test: an interrupted receive was still unfinished when a second send of the same file completed. Accepting the first send again saved it as `name (2)`, beside the identical file. From the code, a kept part is carried on before Waft looks for the same file (`reuse` in `carrier/peerdrop.rs`). No data was lost.

#### A physical phone (2026-12-30)

Waft Dev on an Android 17 phone, built from main at `0f96208f` plus #882, #896 and #897, against the `peerdrop` 0.3.0 command on Windows 11. Both were on one Wi-Fi and one Tailscale network. **The phone's VPN was on, and it also had a route to the home network.** Run with a script of its own, not `peerdrop-android-check.mjs`.

| What was run                                                   | Size  | Result                                                   | Route         |
| -------------------------------------------------------------- | ----- | -------------------------------------------------------- | ------------- |
| Phone fetches a shared folder                                  | 10 MB | pass                                                     | direct        |
| Phone sends to the command                                     | 10 MB | pass                                                     | direct        |
| Phone receives by its App access link                          | 10 MB | **fail** with this VPN: timeout, nothing connects        | none          |
| The same with `--local`                                        | 5 MB  | **fail** with this VPN: timeout                          | none          |
| The same, link cut down to the Tailscale address and the relay | 10 MB | pass                                                     | direct        |
| The same send id again, and a retry                            | 10 MB | pass (cut-down link): one copy                           | direct        |
| The same file as a new send                                    | 10 MB | pass (cut-down link): two copies, as meant for a program | not read      |
| Receive in the background, and after swiping Waft away         | 5 MB  | pass (cut-down link)                                     | not read      |
| A removed app is refused                                       | none  | pass (cut-down link)                                     | none          |
| The command sees the phone in Nearby                           | none  | pass, 2 of 2                                             | local network |
| VPN off or without that route, network change, relay           | none  | **not run**                                              | none          |

The failure is not "a PC can't send to a phone". It was seen with a VPN that also routes the network both devices are on, and no setup without that route was tried. It is [PeerDrop #358](https://github.com/Today20092/peerdrop/issues/358). "Direct" is what History says, which doesn't tell Wi-Fi from Tailscale. A link with only the relay in it timed out too, so no transfer over the relay was seen.

## Findings

No Core bug turned up. The new tests passed on the first real run (one test-harness mistake of
mine, a hard-coded device name in the shared `pair` helper, was fixed). Nothing here needed a fix
in `crates/waft-core`.

Proposed follow-ups (none filed; #22 asked for issues only for failures I couldn't fix, and these
are observations, not failures):

1. **No progress on a browser receive after Accept.** On the Contacts screen the offer sheet
   closes and nothing shows the download is running until the file lands 10–20 s later (checked at
   +5 s and +10 s after Accept: the page showed only the contact list). Give it a visible progress state
   like the sender's. UI owner: send/receive screens.
2. **Browser throughput over the relay is about 120 KB/s** (3 MB in about 15 s; a 100 MB file
   would take about 14 minutes). Unknown whether that is n0's relay rate limit, the wasm build, or
   the Core's flow control. Worth measuring with a larger file against a self-hosted relay before
   promising browser sends of big files. #19 only addresses memory, not speed.
   Measured for PeerDrop on 2026-12-13: the same build moves 8 MB/s over a relay without a rate limit, so the public relay is the limit there.
3. **Android rows and a real network change** need a device. Two app windows on Windows can be
   driven since #595.
4. **An invite made before the relay connects has no address** (found by `e2e/transfer.spec.ts`,
   2026-12-05). In a browser, opening Add a contact in the first seconds after load shows a link
   whose address list is empty; joining it fails with "the device closed the connection". The
   sheet should refresh its invite once the relay is up. The test reopens the sheet until the
   link carries an address.

## Performance (by hand)

What `pnpm bench` can't measure: a real network and phones (`docs/performance.md`). Add a row
each time you measure; keep old rows, so the table shows the trend.

| Date    | Waft version | Case                                                    | Devices and network | Result |
| ------- | ------------ | ------------------------------------------------------- | ------------------- | ------ |
| not run |              | Send 1 GB over the LAN (direct)                         |                     |        |
| not run |              | Send 1 GB over the relay                                |                     |        |
| not run |              | Send with the phone's VPN on                            |                     |        |
| not run |              | Android cold start (`adb shell am start -W`, TotalTime) |                     |        |
