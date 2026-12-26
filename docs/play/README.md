# Google Play

Everything for #17 that doesn't need the Play Console account. The store text is in [`listing.md`](listing.md), the images in `graphics/` and `screenshots/`.

## Owner steps, in order

1. **Developer account.** Sign up at play.google.com/console with a personal account: a one-time $25 fee and identity verification, which can take a few days.
2. **Create the app.** Name `Waft`, default language English (United States), App, Free.
3. **App signing: use Waft's own key.** App integrity → App signing → "Use existing app signing key from Java keystore". Download the encryption public key into `C:\Users\User\.config\waft-signing\` as `encryption_public_key.pem`, run `bash export-for-play.sh` there, and upload the `waft-play-key.zip` it makes. Play then signs with the same key as the APK on GitHub, so people can switch between the two without reinstalling, and `site/public/.well-known/assetlinks.json` stays correct. Skip the separate upload key: the release workflow already signs the AAB with this key. Done on 2026-12-05: Play's app signing key now has Waft's fingerprint (`…E7:BD:91`).
4. **First upload by hand.** Testing → Internal testing → Create release, and upload `Waft_<version>_android.aab` from the newest GitHub release. Play only accepts API uploads once an app has one release.
5. **Fill in the forms** with the answers below, and the listing from `listing.md`.
6. **Let the release workflow upload.** Play Console no longer has an API access page: create the service account in Google Cloud and invite it as a user. Done on 2026-12-05: Cloud project `waft-play-publisher` (Google Play Android Developer API on), service account `play-release@waft-play-publisher.iam.gserviceaccount.com`, invited in Users and permissions with "Release apps to testing tracks" and "Manage testing tracks" for Waft only. Its JSON key is the repo secret `PLAY_SERVICE_ACCOUNT_JSON`; no copy is kept. To replace the key: `gcloud iam service-accounts keys create key.json --iam-account=<that email>`, `gh secret set PLAY_SERVICE_ACCOUNT_JSON < key.json`, delete the file, then delete the old key in Cloud. From then on, Cut release sends the AAB to Play. Since 2026-12-10 it goes to the closed track (`track: alpha`) as a completed release, so Play reviews it and beta testers get it without a click in Play Console. Before that, releases sat as drafts on the internal track and testers stayed on 0.10.0-rc.1.
7. **Closed test: 12 testers for 14 days.** Personal accounts must run one before Production unlocks. Testing → Closed testing → create a track, add the testers' Google accounts (or a Google Group), and share the opt-in link with the message below. The 14 days count only while at least 12 testers stay opted in. Set up on 2026-12-06: track "Closed testing - Alpha" uses the public Google Group `waft-beta-testers@googlegroups.com` (anyone can join; only managers see members), and the opt-in page is https://play.google.com/apps/testing/app.usewaft.android, short link https://go.ayoubabed.xyz/waft-test. The Downloads section on usewaft.app links both. Testers join the group first, then opt in.
8. **Apply for production** from the Dashboard once the 14 days pass, then roll out.

## Answers for the Play Console forms

Checked against the code on 2026-12-02. If the app changes what it sends or to whom, update these and `site/src/pages/privacy.md` together.

### App content

| Form               | Answer                                                                                        |
| ------------------ | --------------------------------------------------------------------------------------------- |
| Privacy policy     | https://usewaft.app/privacy                                                                   |
| App access         | All functionality is available without special access (no login)                              |
| Ads                | No ads                                                                                        |
| Content rating     | See below                                                                                     |
| Target audience    | 18 and over (keeps it out of the Families programme; nothing in the app is aimed at children) |
| News app           | No                                                                                            |
| Government app     | No                                                                                            |
| Financial features | None                                                                                          |
| Health             | None                                                                                          |
| Data safety        | See below                                                                                     |

### Data safety

Matches the privacy policy and ADR 0008. Waft sends us data only when the user chooses to.

- **Does your app collect or share any of the required user data types?** Yes, collects. Shares: no.
- **Is all user data encrypted in transit?** Yes (HTTPS to api.usewaft.app).
- **Do you provide a way for users to request that their data is deleted?** Yes: through the feedback form in the app or on usewaft.app/feedback. Email addresses are also deleted automatically once used, or after a year.

| Data type (Play's names)                    | Collected | Optional | Processed ephemerally | Purpose                  | Why                                                                                       |
| ------------------------------------------- | --------- | -------- | --------------------- | ------------------------ | ----------------------------------------------------------------------------------------- |
| Personal info → Email address               | Yes       | Yes      | No                    | Developer communications | Only if the user leaves one with feedback; used once to say it's done, then deleted       |
| App activity → Other user-generated content | Yes       | Yes      | No                    | App functionality        | What the user writes in feedback                                                          |
| App activity → App interactions             | Yes       | Yes      | No                    | Analytics                | The opt-in anonymous daily count: transfer counts and data sent, no ID                    |
| App info and performance → Crash logs       | Yes       | Yes      | No                    | Analytics                | Sent only when the user taps Send report after a crash                                    |
| App info and performance → Diagnostics      | Yes       | Yes      | No                    | Analytics                | App and OS version, how transfers connected, error codes; shown and removable in the form |

Files, names and photos still go only to devices the user chooses, end-to-end encrypted, and the relays (n0 for iroh, the public Magic Wormhole servers) forward data they can't read.

### Content rating (IARC questionnaire)

- Category: **All other app types** (utility / productivity / communication).
- Violence, sexuality, language, controlled substances, gambling: **No** to all.
- **Does the app let users interact or exchange content?** Yes: users send files to people they choose.
- Shares the user's current physical location with others: **No** (Waft uses Wi-Fi and optional Bluetooth discovery without requesting coordinates).
- Digital purchases: **No**.

Expect a rating of Everyone or Teen.

### Foreground service declaration

Android 14+ asks why the app uses foreground services (App content → Foreground service permissions):

| Type              | What to write                                                                                                                                                                                                                                                                                                              |
| ----------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `connectedDevice` | Keeps Waft reachable by the user's paired devices, and visible in Nearby when the user set it to be visible to everyone, while it is in the background, so they can send it files. It runs only after the user pairs a device or turns on Nearby visibility, and its ongoing notification says "Waft is ready to receive". |
| `dataSync`        | Keeps a file transfer the user started running when the screen turns off or they switch apps, until the transfer finishes.                                                                                                                                                                                                 |

If Play asks for a video, record the phone showing "Waft is ready to receive" in the notification shade, and a transfer continuing after the screen locks.

### Permissions

`ACCESS_LOCAL_NETWORK` and `CHANGE_WIFI_MULTICAST_STATE` find devices on the same Wi-Fi. `CAMERA` scans a pairing code only after a tap. Frames stay on the phone and are discarded.

Bluetooth discovery is optional and runs only while Waft is in view. Android 12 and later ask for permission to scan, advertise and connect. Android 13 and later ask for Nearby devices to host or join a temporary Wi-Fi network. `CHANGE_NETWORK_STATE` lets Waft select that network for its own traffic.

Older Android versions require location permission for these radio operations. It applies to Wi-Fi on Android 8 through 12 and to Bluetooth discovery on Android 10 and 11. The manifest caps both location permissions at API 32. Waft does not request coordinates, derive a location from nearby devices or ask for background location.

## Tester invite

```
I'm testing Waft, a free app for sending files to your own devices and to
people nearby. Directly, privately, no account. Google needs 12 people to
keep it installed for 14 days before it can go public.

1. Join the test: <opt-in link from Play Console>
2. Install Waft from the Play Store page that opens.
3. Keep it installed for two weeks. Sending a file or two now and then helps.

Thanks!
```
