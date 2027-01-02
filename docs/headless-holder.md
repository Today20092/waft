# Run waft-holder on a server or Raspberry Pi

`waft-holder` is Waft with no screen. It runs on a machine that is always on and keeps sends for your devices that are off, then delivers them when they come back. It can't open what it holds, or see file names.

This guide uses Docker. An agent can follow it from top to bottom: each step says what you must see before you go on.

## What you need

- A 64-bit machine that is always on: x86_64, or arm64 such as a Raspberry Pi with a 64-bit system.
- [Docker Engine](https://docs.docker.com/engine/install/) with Compose. `docker compose version` must print a version.
- Git, and Waft on a phone or computer of yours.
- Free disk space for held sends: up to 10 GB, unless you change the limit.

You don't need to open a port, unless you also [run a relay](holder-relay.md). The machine must be able to reach the internet.

## 1. Get the image

There is no published image yet, so you build it. The build needs about 10 GB of disk and 4 GB of memory.

```sh
git clone https://github.com/Today20092/waft.git
cd waft/crates/waft-holder
docker compose build
```

Run every `docker compose` command below in this folder, `waft/crates/waft-holder`.

If the machine is too small to build on, build on another one of the same kind (x86_64 or arm64) and copy the image over:

```sh
docker save waft-holder | gzip | ssh <machine> 'gunzip | docker load'
```

**Check:** `docker image inspect -f '{{.Architecture}}' waft-holder` prints `amd64` or `arm64`.

## 2. Pair it with your phone

```sh
docker compose run --rm waft-holder init
```

It prints a link and waits. Only a person can do the next part:

1. Open the link on a device that has Waft, within 10 minutes, and tap **Pair**. If Waft says that the device didn't answer, tap **Try again**.
2. In Waft, open **People**, tap **Waft holder** and then **It’s mine**.

The link works once. Anyone who opens it can add the holder to their own devices, so don't share it, and keep it out of logs and chats.

**Check:** the command ends by itself and prints `Holding sends for …`. If it ends with `no device joined in time`, run it again.

## 3. Start it

```sh
docker compose up -d --wait
docker compose exec waft-holder waft-holder status
```

**Check:** the first command says `Healthy`, and the second prints `Contacts: 1 of my devices` or more. The holder starts again by itself after a restart of the machine.

## Look at it

| Command, after `docker compose exec waft-holder` | What it does                                                                     |
| ------------------------------------------------ | -------------------------------------------------------------------------------- |
| `waft-holder status`                             | Space used and free, sends held, contacts, last delivery. Numbers only, no names |
| `waft-holder status --json`                      | The same for a program. Sizes are in bytes, times in milliseconds since 1970     |
| `waft-holder health`                             | Ends with 0 if the holder works, 1 if not. Docker runs it every 30 seconds       |
| `waft-holder prune`                              | Deletes expired sends and leftover data now. The holder also does this by itself |
| `waft-holder prune --all`                        | Deletes nothing. Says what `--force` would delete, and ends with 1               |
| `waft-holder prune --all --force`                | Deletes every held send, for good. Each sender hears that the holder removed it  |

`status`, `health` and `prune` ask the running holder, so they are safe while it works. With `--json`, an error is one line on stderr with a `reason` and the `next` command.

`health` doesn't check the internet connection. `docker compose logs` shows what the holder logs.

## Change the settings

`init` wrote every setting, with its default, to `waft-holder.toml` in the volume. Each one also has an environment variable, which beats the file. In Docker the variables are easier. Put them in a new file, `compose.override.yaml`, next to `compose.yaml`. Compose reads it by itself, and Git leaves it alone when you upgrade:

```yaml
services:
  waft-holder:
    environment:
      WAFT_HOLDER_DEVICE_NAME: Home server
      WAFT_HOLDER_HOLD_LIMIT_GB: "50"
      WAFT_HOLDER_HOLD_KEEP_DAYS: "14"
```

Then run `docker compose up -d --wait` again. To see the values you set, run `docker compose config`. To see every setting with its default:

```sh
docker run --rm --network none -v waft-holder_data:/data:ro alpine:3.25@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e cat /data/waft-holder.toml
```

Leave `WAFT_HOLDER_DATA_DIR` as it is: the volume is at `/data`.

To hold for friends too, read [Invite friends](../crates/waft-holder/README.md). To let it pass files along for your devices while the usual relays are down, read [Run your own relay](holder-relay.md).

`init`, `invite` and `contacts` need the holder to be stopped. Run them with `docker compose stop` first, then `docker compose run --rm waft-holder contacts`, then `docker compose up -d --wait`. `contacts` lists friends only, not your own devices.

## Volunteer: hold for strangers

Volunteer mode lets people you don't know leave sends here, so theirs also arrive when one side is offline. It is off unless you turn it on.

What to know first:

- You can't read what you hold, and neither can Waft. You can only limit it.
- Your own devices and contacts keep their room. Strangers have a budget of their own, and nothing of yours is dropped or refused for them. On a shared disk, the holder also keeps free what your own sends may still need, plus 1 GB.
- Someone who isn't your contact counts as a stranger here, also when they send to one of your devices.
- A new identity costs a sender nothing, so the limits for one sender only slow a determined one. The total space and the data cap protect you.
- By default the data cap stops only new sends. Held sends still go out, and a recipient who keeps cutting off is offered them again, so uploads can pass the cap until those sends expire. If your data costs money, set `volunteer_cap_pauses_deliveries` to `true`.
- Recipients and senders can see your holder's internet address, as with any direct connection.

Every limit has a default. This turns it on with some of them changed, in `compose.override.yaml`:

```yaml
services:
  waft-holder:
    environment:
      WAFT_HOLDER_VOLUNTEER: "true"
      WAFT_HOLDER_VOLUNTEER_LIMIT_GB: "20"
      WAFT_HOLDER_VOLUNTEER_MONTH_GB: "200"
```

| Setting in `waft-holder.toml`                           | Default    | What it limits                                                              |
| ------------------------------------------------------- | ---------- | --------------------------------------------------------------------------- |
| `volunteer`                                             | `false`    | Volunteer mode. Off takes nothing new; held sends still go out until expiry |
| `volunteer_pause`                                       | `false`    | Take nothing new, but keep delivering                                       |
| `volunteer_dir`                                         | with yours | The folder for strangers' sends                                             |
| `volunteer_limit_gb`                                    | 5          | Space for all strangers together                                            |
| `volunteer_max_send_mb`                                 | 1024       | The largest single send                                                     |
| `volunteer_sender_limit_mb`                             | 1024       | Space for one sender                                                        |
| `volunteer_max_sends`                                   | 100        | Sends held at once                                                          |
| `volunteer_keep_hours`                                  | 72         | Hours a send is kept, at most 720                                           |
| `volunteer_day_gb`, `volunteer_month_gb`                | 10, 100    | File data in and out together. At the cap it takes no new sends             |
| `volunteer_cap_pauses_deliveries`                       | `false`    | At the cap, also hold back deliveries until the next day or month           |
| `volunteer_upload_mb_per_second`, `…download…`          | 5, 5       | Speed for all strangers together, in MB (not Mbit) a second                 |
| `volunteer_senders_per_day`                             | 50         | Different senders a day                                                     |
| `volunteer_sends_per_sender`, `volunteer_sender_day_mb` | 10, 2048   | Sends and data of one sender a day                                          |
| `volunteer_transfers`                                   | 4          | Transfers at the same time                                                  |
| `volunteer_hours`                                       | all day    | The hours it takes sends, such as `"22-6"`                                  |
| `volunteer_allow`                                       | none       | Device IDs free of the hours and the limits for people, not of the others   |
| `volunteer_refuse`                                      | none       | Device IDs it never holds from or for                                       |

Hours, days and months are in UTC. The data cap counts files, not the small messages around them.

A running holder reads a changed `waft-holder.toml` within a few seconds, so you can tune the limits without a restart. A file with a mistake changes nothing, and the log says why. Environment variables beat the file and are read only at the start. A lower limit never deletes what is held already. To do that, run `waft-holder prune --all --force`, which also deletes your own held sends.

`waft-holder status` shows what strangers use of each limit, and why it takes nothing new when that is so: paused, full, at the data cap, outside its hours or its folder is missing. A sender hears only that the holder is full or refuses, and Waft tries its next holder.

## Upgrade

[Make a backup](#back-up-and-restore) first: an older version may not read what a newer one wrote.

```sh
git pull
docker compose build
docker compose up -d --wait
```

Held sends, contacts and settings stay in the volume.

**Check:** `status` shows the same contacts as before.

## Back up and restore

The volume holds the device key, contacts, settings and held sends. Whoever has a backup can act as your holder, so keep it private. These commands save it in a folder that only you can open:

```sh
mkdir -m 700 -p ~/waft-backup
docker compose stop
docker run --rm --network none -v waft-holder_data:/data:ro -v ~/waft-backup:/backup alpine:3.25@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e tar czf /backup/waft-holder.tar.gz -C /data .
docker compose up -d --wait
```

If you made a `compose.override.yaml`, copy it too, because it isn't in the volume: `cp compose.override.yaml ~/waft-backup/`.

**Check:** `ls -l ~/waft-backup` shows `waft-holder.tar.gz`, and it isn't empty.

To restore, on this machine or a new one that has the image and the backup in `~/waft-backup`. `down -v` deletes what the holder has now, so do the check above first. On a new machine, also copy `compose.override.yaml` back into this folder before the last command:

```sh
docker compose down -v
docker run --rm --network none -v waft-holder_data:/data -v ~/waft-backup:/backup:ro alpine:3.25@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e tar xzpf /backup/waft-holder.tar.gz -C /data
docker compose up -d --wait
```

Compose warns that the volume `already exists but was not created by Docker Compose`. That is expected after a restore.

**Check:** `status` shows the same contacts as before.

Never run two holders from one backup at the same time: they would be the same device.

## Remove it

1. In Waft, open **People**, then the holder, and tap **Remove contact**.
2. Delete the container, the volume and the image. Sends still held are lost:

   ```sh
   docker compose down -v
   docker image rm waft-holder
   ```

3. Delete your backups, which still hold the device key: `rm -rf ~/waft-backup`.

## If something is wrong

| You see                                        | Do this                                                                                                                        |
| ---------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------ |
| `another waft-holder is running with /data`    | Run `docker compose stop` first                                                                                                |
| `no running holder answers here`               | Use `docker compose exec`, not `run`. If it still fails, read `docker compose logs`                                            |
| `Permission denied` for a file in `/data`      | The container's user is 65532. With a folder of your own in place of the volume, run `sudo chown -R 65532:65532 <folder>`      |
| Devices on the same network connect by a relay | Docker's own network hides the holder from them. On Linux, set `network_mode: host` for the service in `compose.override.yaml` |

## How the container is locked down

It runs as user 65532, never as root, with a read-only root filesystem, no Linux capabilities, and one volume at `/data`. The image has one program and no shell. `scripts/smoke-holder.sh` checks this on every change, on both kinds of machine.
