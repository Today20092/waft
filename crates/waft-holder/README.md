# Invite friends to a Waft holder

To install the holder with Docker, read [Run waft-holder on a server](../../docs/headless-holder.md).

Use `waft-holder init` privately to pair your own phone. Anyone with that link can join My devices. It always works once within ten minutes.

Stop the holder before switching commands. Use the same data folder and `--config <file>` for each command. By default the holder refuses to issue friend links and only holds for My devices.

To hold for friends, edit the settings file that `init` wrote.

```toml
allow_contacts = true
invite_minutes = 10
invite_reusable = false
```

Run `waft-holder invite` and share the printed link privately. The holder keeps running after the link expires. Anyone with the link can pair as a Person without further confirmation. Set `invite_reusable = true` to let several friends use the same link before it expires. Stopping the holder invalidates the link.

New friends stay on the holder. They do not join My devices, receive its device list or automatically add their other devices. Each new device needs an invitation. Friends can send to offline devices through the holder. The same storage limit and retention period apply to everyone. Allowing contacts enables holding for all Person contacts, including those synced from My devices.

Run `waft-holder contacts` to see each Person's device ID and name. `waft-holder contacts remove <id>` says what removing one would delete. Add `--force` to forget them and delete sends held from or for that device, which can't be undone. Add `--json` for a program: errors then carry a `reason` and the `next` command. Remove each device separately. Removing an existing synced contact also forgets it on My devices. Start the holder again with `waft-holder run` to serve existing contacts without issuing a link.

To run a relay on the holder, read [Run your own relay](../../docs/holder-relay.md).

To hold for people you don't know, read [Volunteer](../../docs/headless-holder.md#volunteer-hold-for-strangers).

The environment variables `WAFT_HOLDER_ALLOW_CONTACTS`, `WAFT_HOLDER_INVITE_MINUTES` and `WAFT_HOLDER_INVITE_REUSABLE` override the file. Use a positive whole number of minutes.
