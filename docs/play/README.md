# Google Play

Everything for #17 that doesn't need the Play Console account. The store text is in [`listing.md`](listing.md), the images in `graphics/` and `screenshots/`.

## Owner steps, in order

1. **Developer account.** Sign up at play.google.com/console with a personal account: a one-time $25 fee and identity verification, which can take a few days.
2. **Create the app.** Name `Waft`, default language English (United States), App, Free.
3. **App signing: use Waft's own key.** App integrity → App signing → "Use existing app signing key from Java keystore". Download the encryption public key into `C:\Users\User\.config\waft-signing\` as `encryption_public_key.pem`, run `bash export-for-play.sh` there, and upload the `waft-play-key.zip` it makes. Play then signs with the same key as the APK on GitHub, so people can switch between the two without reinstalling, and `site/public/.well-known/assetlinks.json` stays correct. Skip the separate upload key: the release workflow already signs the AAB with this key.
4. **First upload by hand.** Testing → Internal testing → Create release, and upload `Waft_<version>_android.aab` from the newest GitHub release. Play only accepts API uploads once an app has one release.
5. **Fill in the forms** with the answers below, and the listing from `listing.md`.
6. **Let the release workflow upload.** Setup → API access: create a Google Cloud service account, then in Users and permissions give it "Release to testing tracks" for Waft only. Create a JSON key for it and save it as the repo secret `PLAY_SERVICE_ACCOUNT_JSON` (`gh secret set PLAY_SERVICE_ACCOUNT_JSON < key.json`), then delete the file. From then on, Cut release sends the AAB to the internal track as a draft. After the app's first review, change `status: draft` to `completed` in `release.yml`.
7. **Closed test: 12 testers for 14 days.** Personal accounts must run one before Production unlocks. Testing → Closed testing → create a track, add the testers' Google accounts (or a Google Group), and share the opt-in link with the message below. The 14 days count only while at least 12 testers stay opted in.
8. **Apply for production** from the Dashboard once the 14 days pass, then roll out.

## Answers for the Play Console forms

Checked against the code on 2026-12-02. If the app changes what it sends or to whom, update these and `site/src/pages/privacy.astro` together.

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

- **Does your app collect or share any of the required user data types?** No.
  - Files, names and photos go only to devices the user chooses, encrypted end to end. Google doesn't count end-to-end encrypted data as collected.
  - The relay servers (n0 for iroh; the public Magic Wormhole servers) forward data they can't read and don't keep it.
  - The developer runs no server that receives user data, and the app has no analytics or crash reporting.
- **Is all user data encrypted in transit?** Yes.
- **Do you provide a way for users to request that their data is deleted?** Not applicable: nothing is stored off the device, and uninstalling Waft removes everything it kept.

### Content rating (IARC questionnaire)

- Category: **All other app types** (utility / productivity / communication).
- Violence, sexuality, language, controlled substances, gambling: **No** to all.
- **Does the app let users interact or exchange content?** Yes: users send files to people they choose.
- Shares the user's current physical location with others: **No** (Nearby uses the local network, not location).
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

No restricted permissions (no SMS, call log, location or all-files access). `ACCESS_LOCAL_NETWORK` and `CHANGE_WIFI_MULTICAST_STATE` find devices on the same Wi-Fi.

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
