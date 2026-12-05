# Play Store listing

Paste these into Play Console → Grow → Store presence → Main store listing. Voice and positioning come from `docs/brand/BRAND.md`: never "AirDrop for …", no hype words.

## App name (30 max)

```
Waft: Send Files Directly
```

## Short description (80 max)

```
Send files to your devices and the people near you. Directly, no account.
```

## Full description (4000 max)

```
Waft sends files to your devices and the people near you. Directly, privately, with no account.

YOUR DEVICES, ANYWHERE
Pair your phone, laptop and tablet once. After that, send between them from anywhere: at home, at work or on mobile data.

THE PEOPLE NEAR YOU
People on the same Wi-Fi show up in Nearby. Tap one, pick your files, and they arrive after they accept.

A LINK FOR EVERYONE ELSE
Share a link or a QR code. Someone without Waft opens it in their browser and the files come straight from your phone.

DIRECT AND PRIVATE
Files go from one device to the other, encrypted end to end. There is no account, no cloud copy, no ads and no tracking. When two devices can't reach each other directly, the encrypted data passes through a relay that can't read it.

WORKS WITH WHAT YOU HAVE
Waft runs on Android, Windows, macOS and Linux, and in any modern browser. It can also send to LocalSend devices on your network and use Magic Wormhole codes.

BUILT FOR REAL FILES
Send whole folders, large videos and many files at once. Transfers keep going with the screen off, and an interrupted file picks up where it stopped when you send it again.

Free and open source: github.com/Today20092/waft
```

## Graphics

| Asset                       | File                            |
| --------------------------- | ------------------------------- |
| App icon, 512 × 512         | `graphics/icon-512.png`         |
| Feature graphic, 1024 × 500 | `graphics/feature-1024x500.png` |
| Phone screenshots (2–8)     | `screenshots/`, in this order   |

Phone screenshots are 1080 × 1920, 24-bit PNG (Play refuses transparency). Each is a real capture of the app at phone size, from sandboxed instances with sample names and files, on the brand gradient with a headline outlined in Plus Jakarta Sans ExtraBold:

| File               | Headline                                  | Screen                  |
| ------------------ | ----------------------------------------- | ----------------------- |
| `01-send.png`      | Send to your own devices and friends      | Send, two recipients    |
| `02-nearby.png`    | People on your Wi-Fi show up on their own | Add a contact → Nearby  |
| `03-accept.png`    | Nothing arrives until you accept          | An incoming request     |
| `04-big-files.png` | Big files go straight to the other device | Sending, one at 38%     |
| `05-link.png`      | No app? Send them a link instead          | Share a link (dummy QR) |

The share-link QR holds a dummy link: a real one carries the sending PC's IP addresses.

## Store settings

| Field          | Value                                              |
| -------------- | -------------------------------------------------- |
| App or game    | App                                                |
| Category       | Tools                                              |
| Tags           | File transfer, File sharing                        |
| Website        | https://usewaft.app                                |
| Privacy policy | https://usewaft.app/privacy                        |
| Email          | hello@usewaft.app (required, shown on the listing) |
