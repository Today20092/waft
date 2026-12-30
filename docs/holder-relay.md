# Run your own relay with waft-holder

When two devices can't link directly, a relay passes their encrypted files along. Waft uses the relays of n0, the makers of its networking library. Your own relay takes over when those can't be reached. Why it works this way: [ADR 0028](adr/0028-own-relays-stand-in.md).

The relay is off until you set a domain. It can't read what it passes along.

## What you need

- A machine that is always on, with an address the internet can reach. These steps are for Linux.
- A domain name that points to it, such as `relay.example.org`: an A record, and an AAAA record if it has IPv6. Don't put a proxy such as Cloudflare's in front.
- These ports, open in the firewall and forwarded by the router:

| Port     | For                                                                                 |
| -------- | ----------------------------------------------------------------------------------- |
| TCP 443  | The relay, and the check Let's Encrypt does for the certificate                     |
| TCP 80   | How a device notices a Wi-Fi sign-in page                                           |
| UDP 7842 | QUIC address discovery: a device learns its own public address, to link up directly |

The ports can't be changed. If a web server already uses 80 or 443, use another machine or address.

## Turn it on

1. Pair the holder with your phone first, if you haven't: `waft-holder init`.
2. In the holder's config file, set the domain:

   ```toml
   relay_domain = "relay.example.org"
   ```

3. Let the program use ports under 1024. With systemd, add this to its service:

   ```ini
   [Service]
   AmbientCapabilities=CAP_NET_BIND_SERVICE
   ```

   In a container, publish the ports: `-p 80:80 -p 443:443 -p 7842:7842/udp`.

4. Start it with `waft-holder run`. The log says `relay running at https://relay.example.org`. If a port is taken or not allowed, it stops and says so.
5. Open `https://relay.example.org/healthz` in a browser. It must load without a certificate warning. The first certificate can take a minute.
6. In Waft, open Settings, then Advanced, and add `https://relay.example.org`. All your devices get it.

## The certificate

Without more settings, the holder gets a certificate from Let's Encrypt, renews it, and keeps it in `relay-certificate` in its data folder. By using it you accept [Let's Encrypt's terms](https://letsencrypt.org/repository/).

To use your own certificate, give both files as PEM. The first must hold the whole chain:

```toml
relay_cert = "/etc/ssl/relay.pem"
relay_key = "/etc/ssl/relay.key"
```

Restart the holder after you renew them: it reads them at the start.

## Who may use it

| `relay_for`                  | Lets in                                                      |
| ---------------------------- | ------------------------------------------------------------ |
| `"my-devices"` (the default) | The holder and your own devices                              |
| `"contacts"`                 | Those, and every contact the holder knows and hasn't blocked |

With the default, contacts can't reach you through your relay while n0's relays are down. `"contacts"` lets them, and your relay then carries their traffic with you. New people who open your invite link, and people who use your links, still need n0's relays.

For a relay open to everybody, use `peerdrop relay run` from [PeerDrop](https://github.com/Today20092/peerdrop). It limits speed and volume.

Each setting has an environment variable: `WAFT_HOLDER_RELAY_DOMAIN`, `WAFT_HOLDER_RELAY_FOR`, `WAFT_HOLDER_RELAY_CERT` and `WAFT_HOLDER_RELAY_KEY`.
