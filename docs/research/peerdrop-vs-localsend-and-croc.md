# PeerDrop compared with LocalSend and croc, as of 2026-12-13

Question: what does PeerDrop let people do, why would somebody use it, and how does it compare with LocalSend and croc?

Checked 2026-12-13 against PeerDrop in [Waft 0.15.0][waft-rel] (commit `26edc57a`), LocalSend [1.19.1][ls-rel] (`e81861cb`) with [protocol v2.2][ls-spec] (`62bd3406`), and croc [11.7.2][croc-rel] (`b58e88b7`). Star counts and dates come from the GitHub API on that day. Builds on [p2p-transfer-protocols-landscape.md](p2p-transfer-protocols-landscape.md), which covers the wider field, and on [ADR 0019](../adr/0019-open-transfer-protocol.md). Claims reused from there were checked again. Opinion is marked **Judgement**.

## Short answer

PeerDrop lets one **program** send files to another, or fetch them, on a local network or over the internet, without an account. Its strong points are for work that nobody is watching:

- A link can allow **one thing only**: sending into one folder, or fetching one share. It can expire, run out after a number of uses, or be revoked.
- The sender gets a clear answer for **each file**: saved, failed, skipped, or unconfirmed.
- A retry goes on where it stopped and does **not** make a second copy.

For people sending files by hand, it is not the best choice today. **LocalSend** is better between phones and computers in one room. **croc** is better for a quick send between two terminals, and it can also store files for later. Both have years of use and far more users. PeerDrop was [frozen as version 1][spec-v1] on the day this was written. No other project is known to use it.

"No server" needs care. No server stores the files or makes accounts. But by default the `peerdrop` command and Waft use relay and lookup servers run by n0, the company behind iroh ([details](#does-peerdrop-really-use-no-server)).

## What PeerDrop allows

PeerDrop is a set of messages, not an app. One side offers files (push) or asks for them (fetch). The other accepts, takes the bytes, checks each whole file, and reports a result for each item ([spec §3.2 and §3.3](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v1.md)). You can use it through the [`peerdrop` command](https://github.com/Today20092/peerdrop/blob/main/crates/peerdrop-cli/README.md), the [Rust library](https://github.com/Today20092/peerdrop/tree/main/crates/peerdrop), Waft, or your own program.

Four concrete uses:

1. **A build server delivers to your computer.** You run `peerdrop serve` and make a link for one folder that lasts a week. The server can add files there. It cannot read the folder or write anywhere else.
2. **A nightly backup or export.** If the line drops, `peerdrop retry` goes on. If only the final answer was lost, `peerdrop check` asks "did it arrive?" and sends nothing.
3. **An AI agent hands you files in Waft.** You choose a folder under **Settings > App access**, and whether Waft asks each time. You can remove the access later, even during a transfer.
4. **A one-time download for another program.** `peerdrop token create --share ./album --uses 1` makes a link that works for one delivery. A cut-off fetch can go on without using up a second one.

In all four, the program that gave out the link must be **running and reachable** at the moment of the transfer. PeerDrop has no mailbox: the spec [leaves store-and-forward out on purpose](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v1.md).

## When to choose which

| Situation                                                           | Choose                                     | Why                                                                                                                                    |
| ------------------------------------------------------------------- | ------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------- |
| People with phones and computers on one Wi-Fi                       | **LocalSend**                              | Apps in the [usual stores for all five systems][ls-readme], and nothing leaves the network                                             |
| A network with no internet at all                                   | **LocalSend**                              | Built for it. PeerDrop has `--local`, but two separate computers on one network are [not tested yet](../testing/transfer-matrix.md)    |
| One quick send between two terminals anywhere                       | **croc**                                   | `croc send file`, then a three-word code. [Easy to install][croc-readme], and the other person can use a browser                       |
| The other person is offline now                                     | **croc**                                   | [`croc store`][croc-store] keeps an encrypted copy on a server for later                                                               |
| You must run every server yourself                                  | **croc** or **LocalSend**                  | croc has a [relay and a web server to host][croc-readme]. LocalSend needs none. The `peerdrop` command has no option for another relay |
| A script or agent sends again and again to one folder               | **PeerDrop**                               | Permission for one folder, with an end date, and JSON answers                                                                          |
| You must know if each file was saved, and never get two copies      | **PeerDrop**                               | The only one of the three whose protocol defines this                                                                                  |
| You are adding file transfer to your own program, over the internet | **PeerDrop**, if you accept that it is new | A free written spec with test files. croc has no written spec. LocalSend's is for one local network                                    |

The last column is **Judgement**, based on the table below.

## Comparison

"Protocol" is what the rules or the wire format define. "Today" is what the shipping programs do.

|                             | PeerDrop                                                                                                                                                                                                                | LocalSend                                                                                                                                         | croc                                                                                                                                                                                                 |
| --------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Reach**                   | **Protocol:** local and internet. **Today:** both, [tested directly across two networks and through a relay](../testing/transfer-matrix.md)                                                                             | **Protocol:** [local network][ls-spec]. **Today:** local only. Internet code (WebRTC) is in the app but [switched off][ls-webrtc]                 | **Today:** local and internet                                                                                                                                                                        |
| **Servers**                 | **Protocol:** none required. **Today:** n0's public relays and lookup by default, unless you pass `--local`                                                                                                             | None                                                                                                                                              | [Public croc relays][croc-relays] by default. Large transfers can also use [Tailcat and its DERP relays](#is-crocs-tailcattransport-active). `--local` avoids them. You can host your own croc relay |
| **Encryption**              | **Protocol:** the transport must encrypt and prove both peers. **Today:** iroh, [encrypted end to end, also through a relay][iroh-relays]                                                                               | **Protocol:** HTTPS, with plain HTTP allowed. **Today:** HTTPS [on by default][ls-prefs]. Browser links use [plain HTTP][ls-spec]                 | AES-GCM with a key made from the code ([PAKE][croc-readme]). Newer clients add an [experimental, unaudited][croc-pq] post-quantum step                                                               |
| **Who is the other side?**  | The link holds the receiver's public key, so the sender reaches the right device. The receiver learns that the sender holds the link, not who they are                                                                  | A certificate fingerprint. The app [pins it when it sends][ls-send] and accepts favourites [only with a proven certificate][ls-recv]              | Whoever knows the code. `--confirm` lets two people compare two words                                                                                                                                |
| **Account**                 | No                                                                                                                                                                                                                      | No                                                                                                                                                | No                                                                                                                                                                                                   |
| **How they connect**        | Link, QR code or local discovery. Short codes and pairing are [reserved, not part of version 1](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v1.md)                                          | Automatic local discovery, or an IP address                                                                                                       | A three-word code, a web link or a QR code                                                                                                                                                           |
| **Both present at once?**   | Yes                                                                                                                                                                                                                     | Yes                                                                                                                                               | Yes for a normal send. No with [`croc store`][croc-store] (the public server's software defaults to 1 GiB for a transfer)                                                                            |
| **Unattended use**          | **Protocol:** links with the policy `auto_accept` or `ask`. **Today:** `peerdrop serve` and Waft's App access                                                                                                           | **Protocol:** an optional PIN. **Today:** ["Quick Save"][ls-prefs] for everyone or for favourites. The [CLI can send][ls-readme] without a prompt | Flags such as `--yes` and a code you choose. Each receive still needs a live sender                                                                                                                  |
| **Limited permission**      | **Protocol:** one folder or one share, with optional expiry, number of uses and revoking. The command's links last 24 hours unless you say otherwise                                                                    | Not in the protocol. Removing a favourite ends its automatic yes. No folder or time limit found                                                   | Not for live sends. A stored link has a download limit, an expiry and `--revoke`, for download only                                                                                                  |
| **Proof of delivery**       | **Protocol:** a result for each item after the save, and a later "did it arrive?" question                                                                                                                              | **Protocol:** an HTTP answer for each file. **Today:** the app [answers after its save step][ls-server]. There is no way to ask later             | **Today:** the receiver hashes the finished file, [asks again if it differs][croc-preflight], and then says "finished". There is no way to ask later                                                 |
| **Retry and duplicates**    | **Protocol:** a delivery keeps its id over retries, so a saved file is not saved again. Very old deliveries can be forgotten                                                                                            | Retry of a failed file [within the session][ls-server]. A new send is a new transfer                                                              | [Up to 10 reconnects][croc-go]. A file that is already there with the same hash is skipped                                                                                                           |
| **Resume after a cut**      | **Protocol:** optional, from a byte position, and the old part is checked. **Today:** yes on computers. Waft on phones and in the browser [starts the cut file again](../protocol/README.md)                            | No. The file starts again ([open proposal][ls-resume])                                                                                            | Yes. It [looks for the missing parts][croc-go] in the file                                                                                                                                           |
| **Whole-file check**        | **Protocol:** always, BLAKE3                                                                                                                                                                                            | **Protocol:** optional SHA-256. **Today:** the receiver checks it, but senders [leave it out by default][ls-prefs]                                | Always, with [xxHash by default][croc-cli]. That finds damage. Protection from tampering comes from the encryption                                                                                   |
| **Browser**                 | By link, both ways, in Waft's web app. Always through a relay, and slow on the public one                                                                                                                               | The app can open a local web page for download or [upload][ls-upload]. A separate [web app][ls-web] exists, but the 1.19.1 app does not join it   | [Both ways with the command line][croc-readme], at getcroc.com                                                                                                                                       |
| **Platforms**               | Command and library: Windows, macOS, Linux. Waft: those, Android (tested on an emulator only) and browsers. No iPhone app                                                                                               | [Windows, macOS, Linux, Android, iOS, Fire OS][ls-readme]                                                                                         | [Windows, macOS, Linux, BSDs, Termux][croc-readme], browsers, and an unofficial Apple app                                                                                                            |
| **Install**                 | Waft has installers. The command needs Rust and `cargo install --git`. It is not on crates.io and [the release][waft-rel] has no ready program                                                                          | App stores, package managers, installers                                                                                                          | Package managers, one-line installer, or nothing (browser)                                                                                                                                           |
| **Written spec**            | [Yes](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v1.md), with [test files](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/conformance.md). Free: CC0, or MIT OR Apache-2.0 | [Yes][ls-spec], one page. The repository has no licence file. Version 3 is [two diagrams][ls-v3]                                                  | No. The code is the spec, MIT. A request to [document the protocol][croc-290] was closed                                                                                                             |
| **Other implementations**   | A Rust one and a [Python one](https://github.com/Today20092/peerdrop/blob/main/interop/python/README.md), both from this repository                                                                                     | Several by other people, such as [Go][ls-go] and [Rust][ls-rs]. [More in the landscape](p2p-transfer-protocols-landscape.md)                      | Go and the project's own TypeScript web client. No independent one found                                                                                                                             |
| **Maturity**                | Version 1 since 2026-12-13. Waft's repository dates from 2026-12-01 and has 1 star                                                                                                                                      | Since December 2022, about 103,700 stars                                                                                                          | Since October 2017, about 41,200 stars                                                                                                                                                               |
| **Outside security review** | None found                                                                                                                                                                                                              | No full audit found. [Advisories][ls-adv] show outside reports and fixes                                                                          | One: [SUSE's review of 9.6.5 in 2023][croc-suse] found several problems. No full review of version 11 found                                                                                          |

### Does PeerDrop really use no server?

Not by default. The wording is true of the protocol and too strong for the programs.

- **The protocol** asks only for an encrypted connection. It sets [zero _required_ central servers](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v1.md) as its goal, and that holds: with `--local`, the [library turns relays and lookup off][pd-node].
- **The command's default** is iroh's `N0` setting ([`node.rs`][pd-node]). In iroh 1.6.0 that means four [relays run by n0][iroh-defaults], plus publishing to and reading from [n0's lookup server `dns.iroh.link`][iroh-presets]. The public record holds the device's key and relay, [not its IP addresses][iroh-sec].
- **Waft** [does the same][waft-net], and on computers and phones it falls back to the BitTorrent lookup network when n0's lookup fails.
- **What the relay does.** It helps two devices find a direct path. n0 says a direct path works in [about 9 of 10 network conditions][iroh-nat]. If there is none, all bytes go through the relay. They stay encrypted, but the relay [sees IP addresses, times and amounts][iroh-sec].
- **A browser never gets a direct path**, so it always needs a relay ([spec §4.4](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v1.md)).
- **The public relays carry no promise.** n0 calls them suitable for [development and hobby use only][iroh-public], limits their speed, gives no uptime guarantee, and advises against them for sensitive data.

An honest short form: "No account, and no server that keeps your files. A relay may pass on encrypted data when two devices can't connect directly."

### Is croc's `tailcattransport` active?

Yes. The landscape file left this open. In 11.7.2 it is compiled into the normal builds for [Linux, Windows, macOS, FreeBSD and OpenBSD][croc-tc-build], and `--transport auto` is [the default][croc-cli].

In `auto`, though, a sender uses it only when the transfer is [128 MiB or larger][croc-tc-size] and the other side supports it. Smaller transfers use croc's own relay path. Tailcat can connect the two directly over WireGuard. It starts through Tailscale's DERP relays and [falls back to croc's relay][croc-readme] if it fails. Its list of relays comes from [`tailcat.dev`][croc-derp]. The README describes `auto` without naming the size limit. In the code, the feature is still named [`experimental-tailcat-v1`][croc-tc-size].

### Speed

No primary source compares the three. These numbers come from different tests, so **do not rank the tools by them**.

| Tool                                                    | Measurement                                                                       | Source                                           |
| ------------------------------------------------------- | --------------------------------------------------------------------------------- | ------------------------------------------------ |
| PeerDrop, browser, n0's public relay                    | About 40 KB/s, 2 MB each way                                                      | [Transfer matrix](../testing/transfer-matrix.md) |
| PeerDrop, browser, relay on the same PC without a limit | About 8 MB/s, 300 MB                                                              | [Transfer matrix](../testing/transfer-matrix.md) |
| PeerDrop library, one PC talking to itself              | 10 MB in 2 to 3 s                                                                 | [Comment in `node.rs`][pd-node]                  |
| croc, Mac to a server in Toronto                        | 317.5 MB in 8.52 s, about 37 MB/s. An unreleased build, measured by croc's author | [croc's benchmark][croc-bench]                   |
| LocalSend                                               | None found                                                                        |                                                  |

The first two rows matter most: the public relay is the limit, and at 40 KB/s, 100 MB takes about 40 minutes. No speed was published for a direct PeerDrop transfer between two computers.

## PeerDrop's weaknesses today

1. **It is brand new.** Version 1 is hours old. Both implementations come from one repository, so nobody outside has tested whether the spec is clear. Without other apps, an open protocol has little to connect to.
2. **No outside security review.** It has its own token proof, path rules and retry rules. They have [many tests](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/conformance.md), but tests by the same project are not a review.
3. **Its default relays are not meant for real products.** See above. The `peerdrop` command offers only n0's relays or none. A Rust program can use its own relay by building its own iroh endpoint.
4. **The command is hard to install.** It needs the Rust toolchain and a long build. LocalSend and croc install in one step.
5. **The browser is slow** on the public relay.
6. **Both sides must be online.** croc has an answer to this. PeerDrop leaves it out.
7. **A link is long and secret.** You can't read it out over the phone like a croc code. Whoever copies it can use it until it ends. The receiver can't tell two holders of one link apart by name.
8. **Phones are not proven.** Real Android phones and two computers on one local network [have not been run](../testing/transfer-matrix.md). There is no iPhone app.
9. **"No second copy" has limits.** The receiver forgets old deliveries ([500 of them, or 30 days](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v1.md)), and a crash between saving and noting it leaves the answer "unknown". The command then asks before it risks a copy.

## Wording in other files to correct

Nothing was changed there.

- "No server" or "no server in between", without a mention of relays: [the website page](../../site/src/pages/peerdrop.md), the [README](../../README.md), the [command's README](https://github.com/Today20092/peerdrop/blob/main/crates/peerdrop-cli/README.md), its [skill](https://github.com/Today20092/peerdrop/blob/main/crates/peerdrop-cli/skill/SKILL.md), and the library's description in `lib.rs` and `Cargo.toml`. The website page names a relay only for browsers. Waft's [privacy page](../../site/src/pages/privacy.md) does explain both servers.
- [docs/protocol/README.md](../protocol/README.md) says "yes" for iOS in its table. The text below it says nobody has tried it, and there is no iPhone app.
- [The landscape file](p2p-transfer-protocols-landscape.md) is out of date in three places:
  - It reads as if LocalSend's WebRTC works in the app. Version 1.19.1 has it [switched off][ls-webrtc].
  - It calls LocalSend's browser support download-only and its identity weak. The app now also takes uploads by link and pins certificates.
  - It describes croc as relay plus local network. croc now also connects directly, through Tailcat.

## Not verified

- **No transfer was run for this file.** PeerDrop results come from the repository's own records. LocalSend and croc behaviour comes from reading their code and documents.
- **Who else uses PeerDrop.** A GitHub code search for its protocol name found nothing, but it did not find Waft either, so it proves little.
- **Security reviews.** "None found" means none in the projects' repositories, advisories and documents. A private one could exist. Whether every problem from SUSE's 2023 review is fixed was not checked one by one.
- **n0's "9 of 10" figure** is n0's own, without published data on that page.
- **Limits on the public services.** The real speed limit of n0's relays, and the limits that getcroc.com sets for stored files, are not known. The 1 GiB above is the software's default.
- **The Python implementation's iroh version.** It pins the `iroh` package at 1.2.0. Several [iroh advisories][iroh-adv] were fixed in the Rust crate after that (up to 1.6.0, which Waft uses). Whether the Python package's numbers match the crate's was not checked.
- **LocalSend's web app** was not tried against any other version of the app.

[waft-rel]: https://github.com/Today20092/waft/releases/tag/v0.15.0
[spec-v1]: https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v1.md#7-version-1-and-later
[pd-node]: https://github.com/Today20092/waft/blob/26edc57a5e3966f38890c1c845be765e6273617b/crates/peerdrop/src/node.rs
[waft-net]: https://github.com/Today20092/waft/blob/26edc57a5e3966f38890c1c845be765e6273617b/crates/waft-core/src/net/dht.rs
[iroh-defaults]: https://github.com/n0-computer/iroh/blob/v1.6.0/iroh/src/defaults.rs
[iroh-presets]: https://github.com/n0-computer/iroh/blob/v1.6.0/iroh/src/endpoint/presets.rs
[iroh-relays]: https://docs.iroh.computer/concepts/relays
[iroh-nat]: https://docs.iroh.computer/concepts/nat-traversal
[iroh-public]: https://docs.iroh.computer/iroh-services/relays/public
[iroh-sec]: https://docs.iroh.computer/concepts/security-privacy
[iroh-adv]: https://github.com/n0-computer/iroh/security/advisories
[ls-rel]: https://github.com/localsend/localsend/releases/tag/v1.19.1
[ls-readme]: https://github.com/localsend/localsend/blob/v1.19.1/README.md
[ls-spec]: https://github.com/localsend/protocol/blob/62bd3406ec80d62f2ed46269cdc06c4dcc391083/README.md
[ls-v3]: https://github.com/localsend/protocol/tree/62bd3406ec80d62f2ed46269cdc06c4dcc391083/v3
[ls-webrtc]: https://github.com/localsend/localsend/blob/v1.19.1/app/lib/provider/network/webrtc/signaling_provider.dart#L21-L22
[ls-prefs]: https://github.com/localsend/localsend/blob/v1.19.1/app/lib/provider/persistence_provider.dart
[ls-send]: https://github.com/localsend/localsend/blob/v1.19.1/app/lib/provider/network/send_provider.dart#L95
[ls-recv]: https://github.com/localsend/localsend/blob/v1.19.1/app/lib/provider/network/server/controller/receive_controller.dart
[ls-server]: https://github.com/localsend/localsend/blob/v1.19.1/packages/core/src/http/server/v2.rs
[ls-upload]: https://github.com/localsend/localsend/blob/v1.19.1/app/assets/i18n/en.json#L315
[ls-resume]: https://github.com/localsend/protocol/issues/31
[ls-web]: https://github.com/localsend/web
[ls-go]: https://github.com/meowrain/localsend-go
[ls-rs]: https://github.com/zpp0196/localsend-rs
[ls-adv]: https://github.com/localsend/localsend/security/advisories
[croc-rel]: https://github.com/schollz/croc/releases/tag/v11.7.2
[croc-readme]: https://github.com/schollz/croc/blob/v11.7.2/README.md
[croc-store]: https://github.com/schollz/croc/blob/v11.7.2/src/docs/STORED_TRANSFERS.md
[croc-relays]: https://github.com/schollz/croc/blob/v11.7.2/src/publicrelay/publicrelay.go
[croc-pq]: https://github.com/schollz/croc/blob/v11.7.2/src/pakekey/PQ.md
[croc-go]: https://github.com/schollz/croc/blob/v11.7.2/src/croc/croc.go
[croc-preflight]: https://github.com/schollz/croc/blob/v11.7.2/src/croc/receive_preflight.go
[croc-cli]: https://github.com/schollz/croc/blob/v11.7.2/src/cli/cli.go
[croc-tc-build]: https://github.com/schollz/croc/blob/v11.7.2/src/tailcattransport/endpoint_supported.go
[croc-tc-size]: https://github.com/schollz/croc/blob/v11.7.2/src/croc/tailcat_negotiation.go
[croc-derp]: https://github.com/schollz/croc/blob/v11.7.2/internal/tailcat/tailcat.go
[croc-bench]: https://github.com/schollz/croc/blob/v11.7.2/src/docs/CLI_AUDIO_BENCHMARK.md
[croc-290]: https://github.com/schollz/croc/issues/290
[croc-suse]: https://www.openwall.com/lists/oss-security/2023/09/08/2
