# Run your own relay with waft-holder

When two devices can't link directly, a relay passes their encrypted files along. Waft uses the relays of n0, the makers of its networking library. A relay of your own takes over while those can't be reached. [ADR 0028](adr/0028-own-relays-stand-in.md) says why it works this way.

The relay is off until you set its domain. It can't read what it passes along.

## What you need

- A [waft-holder](headless-holder.md) that is paired with your phone, on a Linux machine.
- An address that your devices can reach from where they are. For most people that is a public internet address.
- A domain name that leads to it, such as `relay.example.org`: an A record, and an AAAA record if the machine has IPv6. Don't put a proxy such as Cloudflare's in front.
- These two ports, open in the firewall and forwarded by your router. They can't be changed:

| Port     | For                                                                                                              |
| -------- | ---------------------------------------------------------------------------------------------------------------- |
| TCP 443  | The relay, and the check that Let's Encrypt does before it gives a certificate                                   |
| UDP 7842 | QUIC address discovery: a device learns its own public address here, which helps two devices to link up directly |

If a web server already uses port 443, run the relay on another machine or address.

## Turn it on

1. Set the domain and publish the ports, in `compose.override.yaml` next to `compose.yaml`:

   ```yaml
   services:
     waft-holder:
       ports:
         - "443:443"
         - "7842:7842/udp"
       environment:
         WAFT_HOLDER_RELAY_DOMAIN: relay.example.org
   ```

2. Start the holder again: `docker compose up -d --wait`.
3. Read `docker compose logs`.

   **Check:** it says `relay running at https://relay.example.org`, and within a few minutes `the relay has its certificate`. If a port is taken, the holder doesn't start, and Docker or the log names the port.

4. Open `https://relay.example.org/ping` in a browser.

   **Check:** you see an empty page and no certificate warning.

5. In Waft, open **Settings**, then **Advanced**, and add `https://relay.example.org`. All your devices get it.

If your holder has `network_mode: host`, leave out `ports`, and let programs that aren't root use port 443: `sudo sysctl net.ipv4.ip_unprivileged_port_start=443`, and the same line in a file in `/etc/sysctl.d` to keep it.

Without Docker, put `relay_domain = "relay.example.org"` in `waft-holder.toml` and let the program use port 443. With systemd, that is `AmbientCapabilities=CAP_NET_BIND_SERVICE` under `[Service]`.

## Settings

Each one also has an environment variable: `WAFT_HOLDER_` and the name in capitals. A change needs a restart of the holder.

| Setting                   | Default         | What it does                                                                         |
| ------------------------- | --------------- | ------------------------------------------------------------------------------------ |
| `relay_domain`            | none            | The name that leads to this machine. Without it there is no relay                    |
| `relay_for`               | `"my-devices"`  | Who may use it: your own devices, or with `"contacts"` also everyone you paired with |
| `relay_month_gb`          | 100             | Data in a calendar month (UTC), in and out together. A file counts twice             |
| `relay_cert`, `relay_key` | Let's Encrypt's | Your own certificate chain and its key, as PEM files                                 |

The speed is limited too: 4 MiB a second in and out together, and 2 MiB a second from one device.

## Who gets in

The relay lets in the holder itself and your own devices. It checks each device's key. Remove a device from My devices, or block a contact, and the relay cuts it off within seconds of the holder hearing of it. Even with `relay_for = "contacts"`, a removed device must rejoin My devices to use the relay again.

While n0's relays are down, a contact can't reach you through a relay that is only for your devices. With `relay_for = "contacts"` they can, and your machine then carries their traffic with you. People who are new to you still need n0's relays.

## Limit who can reach the port

A stranger can't use the relay, but can knock. What they send before they are refused counts towards `relay_month_gb`. Somebody who keeps at it can use up the month, and then the relay is closed until the next one. The log says so: `the relay reached its data limit`.

If the holder can't read an existing `relay-usage.json`, it stops at startup to protect the count. Check the file permissions or restore the file from a backup. Removing it resets the count to zero.

Pick what fits you:

- **Your devices are everywhere, such as phones on mobile data.** Their addresses change, so the port must stay open to all. Choose a `relay_month_gb` that your connection can afford. If strangers used it up, stop the holder, delete `relay-usage.json` from its data folder and start it again: the count begins at zero.
- **Your devices come from a few fixed networks.** Allow only those to TCP 443 and UDP 7842 in the firewall of your router or hosting company. A firewall on the machine itself, such as `ufw`, doesn't filter the ports that Docker publishes.
- **Your devices share a private network, such as a VPN.** Point the domain to the machine's address there, and publish the ports on that address only: `"100.64.0.5:443:443"` and `"100.64.0.5:7842:7842/udp"`.

For the last two, Let's Encrypt can't reach the port to check the name. Bring your own certificate.

## The certificate

Without more settings, the holder gets a certificate from Let's Encrypt, renews it and keeps it in `relay-certificate` in its data folder. By using this you accept [Let's Encrypt's terms](https://letsencrypt.org/repository/).

To use your own, get one that browsers trust. A DNS check, such as `certbot` offers, works without an open port. Set `relay_cert` to the file with the whole chain and `relay_key` to its key. In Docker, mount their folder and let user 65532 read the key:

```yaml
services:
  waft-holder:
    volumes:
      - ./certificate:/certificate:ro
    environment:
      WAFT_HOLDER_RELAY_CERT: /certificate/fullchain.pem
      WAFT_HOLDER_RELAY_KEY: /certificate/privkey.pem
```

The holder reads the files when it starts, so restart it each time they are renewed.

## Turn it off

Remove the address in Waft under **Settings**, **Advanced**. Then remove the relay's lines from `compose.override.yaml`, run `docker compose up -d --wait`, and close the ports.
