# Send with Waft from the command line (Mac)

Waft for Mac can be used from Terminal, scripts, Shortcuts and apps such as Raycast. They ask the Waft that is already running, so a send comes from you, and is in Waft's History.

This isn't the [`peerdrop`](https://github.com/Today20092/peerdrop) command, which is a separate device. Why it works this way: [ADR 0023](adr/0023-other-apps-send-through-a-command.md).

## Turn it on

It is off at first. In Waft, open **Settings > App access** and turn on **Let other apps send with Waft**. From then on, every program you run can see your devices and contacts and send files to them.

The command is inside the app:

```sh
/Applications/Waft.app/Contents/MacOS/waft devices
```

To type only `waft`, link it into a folder on your `PATH`:

```sh
sudo ln -s /Applications/Waft.app/Contents/MacOS/waft /usr/local/bin/waft
```

## Commands

```sh
waft devices                               # your devices, then your contacts
waft send --to "Pixel 8" photo.jpg Trip/   # files and folders
echo "See you at 5" | waft send --to Sam - # text
waft send --to "Pixel 8" --clipboard       # what you last copied
```

- `--to` takes a name, in upper or lower case, or an `id` from `waft devices --json`. Use the id in scripts: names can change, and two contacts can share one.
- Put `--` before a file whose name starts with `-`.
- If Waft isn't running, it starts in the menu bar, without its window.
- `--clipboard` refuses what a password manager marked as secret.

The command ends when the send has started or is waiting, not when it has arrived. Waft's notifications and History say how it went.

## Exit codes

| Code | Meaning                                                  |
| ---- | -------------------------------------------------------- |
| 0    | Listed, or sending now                                   |
| 1    | Failed: the message says why                             |
| 2    | Wrong command                                            |
| 3    | The device is offline: the send waits until it is online |
| 4    | **Let other apps send with Waft** is off                 |

## `--json`

One line on standard output, for errors too. It holds one of these three keys. New keys and new error codes can be added later, so ignore those you don't know.

```json
{
	"devices": [
		{ "id": "4f1c…", "name": "Pixel 8", "kind": "myDevice", "online": true }
	]
}
```

```json
{
	"sent": {
		"to": {
			"id": "4f1c…",
			"name": "Pixel 8",
			"kind": "myDevice",
			"online": false
		},
		"queued": true
	}
}
```

```json
{
	"error": {
		"code": "unknownDevice",
		"message": "You have no device or contact called “Pixle”. …"
	}
}
```

- `kind` is `myDevice` for your own device, or `person`.
- `queued` is `true` when the send waits for the device to come online.
- Errors about which device also carry `matches` (the devices with that name, or with a name like it) and `next`: commands that help, `ready` when they run as printed.
- If Waft closes before it answers a `send`, the send may have started. Look in History before you run it again: a second run sends again.
- `message` is for people. Programs should read `code`: `turnedOff`, `wrongCommand`, `notRunning`, `unknownDevice`, `severalDevices`, `missingFile`, `nothingToSend`, `secret` or `failed`.
