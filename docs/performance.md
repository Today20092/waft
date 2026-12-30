# Performance

How to measure Waft's size, connections and speed, and how to prove that a change makes them
better. One command does it all: `pnpm bench` (`scripts/bench.mjs`; `pnpm bench --help` lists the flags).

## Jobs

| You want to                                             | Run                                                                                   |
| ------------------------------------------------------- | ------------------------------------------------------------------------------------- |
| Check a change didn't make Waft bigger or chattier      | `pnpm bench` (one group: `pnpm bench web`)                                            |
| Measure how fast finding, pairing and sending are now   | `pnpm bench net counts` (it builds what it needs; a cold build takes several minutes) |
| Find out why something grew                             | the command its `over` message names                                                  |
| Prove a change makes finding, pairing or sending faster | `pnpm bench net counts --compare origin/main`                                         |
| Find out if a slow send is the disk or the network      | `pnpm bench net`, then read its `.import`, `.wire` and `.save` metrics                |
| Measure a send through a holder                         | `pnpm bench net`, then read its `net.held.*` metrics                                  |
| Check no send is lost while devices come and go         | `cargo test -p waft-core soak_` (another schedule: `SOAK_SEED=<n> SOAK_ROUNDS=40`)    |
| Measure sends over a far-off link or through a relay    | `pnpm bench wan` (offline: a simulated 50 or 100 ms round trip, and a local relay)    |
| Prove a change makes the app start faster               | `pnpm build:web`, then `pnpm bench start` on each commit                              |
| Keep growth that is worth its cost                      | `pnpm bench <group> --accept "<reason>"`, commit the budget                           |

Every PR also gets a **Bench** comment (`.github/workflows/bench.yml`): web, counts and net,
measured on the PR and on its base, side by side. A PR that leaves the core as it is gets no
timings: they could only show noise.

## What is measured

| Group     | Metrics                                                                                                                           | Kind   | CI                   |
| --------- | --------------------------------------------------------------------------------------------------------------------------------- | ------ | -------------------- |
| `web`     | JS loaded at start, all JS, CSS (brotli), all assets                                                                              | size   | `ui` job             |
| `wasm`    | release browser core, raw and brotli                                                                                              | size   | `transfer` job       |
| `desktop` | dmg, AppImage, deb, Windows setup                                                                                                 | size   | `package.yml`        |
| `android` | APK (debug in CI, release locally)                                                                                                | size   | `android` job        |
| `holder`  | `waft-holder`'s Docker image, unpacked, and its idle memory (resident, 20 s after it starts), for the machine's architecture      | size   | `holder-image` job   |
| `counts`  | QUIC connections, to pair and to send one file                                                                                    | budget | `rust` job (Linux)   |
| `net`     | time to find a device over mDNS, pair, send a tiny file; big-file speed; 10,000 small files; a send through a holder; peak memory | trend  | Bench comment        |
| `wan`     | tiny send and big-file speed at a 50 and 100 ms round trip, at 100 ms with 1% loss, and through a relay                           | trend  | none: run it locally |
| `start`   | cold start to a working core (web, in Chromium); to a loaded page (desktop)                                                       | trend  | none: run it locally |

A **size** or **budget** metric has a ceiling in `bench/budgets.json`: 10% over its baseline for sizes, the
baseline itself for counts. A **trend** metric never fails; it is a median. One trend has a ceiling, set
by hand: past `net.held.deliver.ms`'s, a run says `over`, because a held send waits on a timer again
(as in #682). `--accept` leaves it alone. `--compare` says whether
it changed, as [below](#did-a-timing-change).

## Budgets

Sizes never fail CI. Each run shows them against their budget, marks one past it `over`, and on
`main` warns from 95% of it, so someone can find the cause in time.

Connection and message counts do fail: a PR that adds a connection or a message fails the `rust`
job until it raises the budget with `pnpm bench counts --accept "<reason>"` and commits
`bench/budgets.json`. The reason shows in the PR diff. No label or person is needed.

## Nightly run and optimiser

- `node scripts/bench-nightly.mjs` measures `origin/main` in its own worktree
  (`~/.cache/waft-nightly`), adds a line to `~/.cache/waft-bench/history.jsonl`, and opens an
  issue titled `Bench regression: <metric>` when a timing's last 3 nights are 25% worse than the 7
  before them. It skips the night while cargo or rustc runs (`--force` overrides), and deletes its
  build output afterwards. `WAFT_NIGHTLY_REF=<ref>` tries another commit without touching the
  history. A Windows scheduled task on the owner's PC runs it; a full run took 5.5 minutes on 2026-12-07.
- The optimiser is a scheduled agent that follows `.claude/skills/waft-optimise/SKILL.md`: one
  measured fix per PR, at most 2 a week, auto-merge on after `ponytail-review` passes.

## Did a timing change?

`--compare` builds both commits, then runs them in turns, 9 times each (`BENCH_RUNS`), so a slow
minute on the machine hits both. It calls a timing **slower** or **faster** only when at least 90%
of all pairs of runs, one from each side, agree, and the medians are 5% and 2 ms apart
(`verdict` in `scripts/bench.mjs`). Anything else is **no clear change**, whatever the medians say.

- "No clear change" doesn't prove that nothing changed: a small change, or one in a metric that
  swings a lot (discovery), stays hidden. For those, raise `BENCH_RUNS` on an idle PC.
- When no file the timings are built from differs, `net` and `wan` are skipped. `--same-code` runs
  them anyway, to see how much this machine swings.

Checked on CI's runners on 2026-12-24 (#774). The rule before it read a change over 20%, on medians
of 3 runs, as real:

| Compared                                        | Rule before        | This rule   |
| ----------------------------------------------- | ------------------ | ----------- |
| The same code, in 88 old Bench comments         | 65 raised an alarm |             |
| The same code, 10 new comparisons               | 10 raised an alarm | none did    |
| 100 ms added to the end of a receive, 3 of them |                    | 3 caught it |

By resampling those runs, it catches a big send that is 15% slower in about 9 of 10 comparisons.
`net.reconnect.ms` and `net.many_files.ms` can hide even a 50% change: read the parts of
`net.many_files` instead.

## Reading a timing

- `net` runs two Cores in one process on one host, in the `perf` profile (release speed, quick
  link). It shows what the code costs, not what a real network adds. Each sample is a fresh pair
  of devices; the value is the median of `BENCH_RUNS` (default 3, or 9 a side with `--compare`).
- `net.big_send` and `net.many_files` are also split into four parts, which add up to the
  total: `.import.ms` (before the offer: the sender lists the files, and reads and hashes them
  only for a link, a code or LocalSend), `.wire.ms` (the offer, the answer
  and the bytes, until the receiver has them all), `.save.ms` (the receiver moves the files
  into its folder and finishes) and `.confirm.ms` (the sender hears so and finishes too). A slow `.import` or `.save` is the disk or antivirus; a slow
  `.wire` is the protocol.
- `net.reconnect.ms` is one device restarting until a tiny send to its contact completes. Like
  discovery, it finds the contact over mDNS, so where multicast doesn't reach it is missing.
- `net.held.*` is a send to a Contact who is off, through the sender's own holder (ADR 0013), on
  three fresh devices. `.hand_off.ms` runs from Send until the holder has the sealed copy: how
  long the sender must stay open. `.deliver.ms` runs from the recipient's start until it has the
  file, and `.receipt.ms` until the sender's Outbox closes the send on the recipient's receipt.
  Those are for a tiny file. For `BENCH_HELD_MIB` (64), `.big_hand_off.mib_per_s` is the first
  leg's speed, and `.big_deliver.mib_per_s` the second's, from the holder's offer until the
  recipient has the file. The test looks for each end every 50 ms, so a time under about
  200 ms is good to within 50 ms only. The test build shortens the holder's one-minute tick, so
  these show the protocol's cost, not the wait a real recipient who isn't a Contact of the holder
  adds.
- The soak test (`soak_every_send_arrives_once_through_restarts_and_a_holder`) is a pass or fail,
  not a timing: a sender, its holder and a recipient stop, start and restart in a seeded random
  order while sends go out and the relay is down, and every send must arrive exactly once with a
  receipt, and be in the sender's daily count once if it went through the Outbox. It runs with
  the other tests on one seed. A failure prints its seed and steps; it may depend on timing, so
  run that seed several times.
- `wan` runs the same pair of Cores over the in-memory transport in `tests_network.rs`, which
  delays each datagram by half the round trip and can drop every n-th one, then through iroh's
  test relay on 127.0.0.1 with no direct path. It needs no network. Its tiny send counts round
  trips: at 100 ms, 790 ms is about 8. `BENCH_WAN_MIB` (32) sets the big send; the lossy link
  sends at most 1 MiB, since 1% loss holds it near 0.8 MiB/s (0.14 before BBR, #418). A 32 MiB
  send is mostly the climb out of slow start, so it understates the windows' gain on a long send. On Windows the bench sets 1 ms
  timers (`timeBeginPeriod`); the default 15.6 ms tick would add up to that to each delay.
- Compare numbers from one machine only. On 2026-12-07 CI's Linux runner sent 256 MiB at 308 MiB/s
  and 10,000 files in 2.5 s; the owner's Windows PC took 80 MiB/s and 21 s for the same code.
  That gap is itself worth chasing (file system or antivirus cost on Windows).
- `net.discovery.ms` uses real mDNS multicast. Where multicast doesn't reach (some CI runners), the
  metric is missing, not zero.
- `net` sizes come from `BENCH_RUNS` (default 3), `BENCH_SEND_MIB` (256) and `BENCH_FILES` (10,000). Quicker while you iterate: `BENCH_RUNS=1 BENCH_SEND_MIB=64 BENCH_FILES=1000`.
  `wan` takes `BENCH_RUNS` and `BENCH_WAN_MIB` (32); with `BENCH_RUNS=1` it takes about 70 s.
- `start.desktop.ms` uses the newest `release/waft(.exe)` in the target dirs. Build it from your
  commit first (`pnpm tauri build --no-bundle`): an older binary without the start hook never
  reports ready.
- A counts change is a protocol change: each extra connection or message a step waits on costs
  at least one round trip.

## Sends start at once (2026-12-22, #740)

One Windows 11 PC with other work running, `perf` profile, old and new code in turn, 4 runs
each of 256 MiB and 1,000 files. Medians:

| Metric                     | Before | After |
| -------------------------- | ------ | ----- |
| `net.big_send.import.ms`   | 310    | 1     |
| `net.many_files.import.ms` | 1,125  | 65    |
| `net.pair.ms`              | 351    | 36    |
| `net.tiny_send.ms`         | 72     | 37    |
| `net.discovery.ms`         | 184    | 90    |
| `net.big_send.mib_per_s`   | 68     | 82    |

The `.import` gain is Waft's: a first send to a contact is offered unread. The pairing,
tiny send and discovery gains came with the PeerDrop pin `13484177`. A big send is still
mostly `.wire`: PeerDrop's `windows` benchmark, with no files or protocol, reached about
107 MiB/s over loopback on this PC, so little is left to win there on Windows.

With a holder that takes sends right away, a 256 MiB offer reached the recipient after 358 ms
before #758 and 54 ms after it (medians of 12, in tests that look every 50 ms).

## Numbers on 2026-12-07

One Windows 11 PC, idle, `perf` profile, 3 runs:

| Metric                   | Median                             |
| ------------------------ | ---------------------------------- |
| `net.discovery.ms`       | 324 ms                             |
| `net.pair.ms`            | 17 ms                              |
| `net.tiny_send.ms`       | 11 ms                              |
| `net.big_send.mib_per_s` | 80 MiB/s                           |
| `net.many_files.ms`      | 21,080 ms                          |
| `net.peak_memory.bytes`  | 68 MiB                             |
| `start.web.ms`           | 408 ms                             |
| `start.desktop.ms`       | 610 ms                             |
| counts: pair / send      | 2 / 4 connections, 11 / 4 messages |

An earlier run the same day, with a build going at the same time, gave discovery 674 ms and
10,000 files 33 s: timings swing that much when the PC is busy.

Worth a look: a 256 MiB send between two devices on one host runs at about 80 MiB/s, and 10,000
1 KB files take about 21 s (2 ms a file).

On 2026-12-09 (#422), timing inside one 256 MiB send on this PC: the sender's import took 0.17 s,
moving the file out 0.01 s, and the receive 2.2 to 2.6 s. In the receive, the store's disk writes
took 0.54 to 0.67 s (0.28 s after #422 batched them), and the rest was waiting for the next piece
from the connection. So the gap is in the network path (QUIC, hashing, the sender's reads), not
the receiver's disk.

## Numbers on 2026-12-09

The same PC, `perf` profile, 1 run, `BENCH_SEND_MIB=32 BENCH_FILES=1000`, `BENCH_WAN_MIB=32`:

| Metric                                  | Value                 |
| --------------------------------------- | --------------------- |
| `net.big_send` import / wire / save     | 37 / 336 / 15 ms      |
| `net.many_files` import / wire / save   | 399 / 503 / 1,825 ms  |
| `net.reconnect.ms`                      | 92 ms                 |
| `wan.rtt50` tiny send / big send        | 422 ms / 12.7 MiB/s   |
| `wan.rtt100` tiny send / big send       | 790 ms / 7.1 MiB/s    |
| `wan.rtt100_loss1` tiny send / big send | 791 ms / 0.1 MiB/s    |
| `wan.relay` tiny send / big send        | 1,017 ms / 25.6 MiB/s |

Worth a look: two thirds of the 1,000-file send is the receiver saving them; a tiny send takes
about 8 round trips; 1% loss cuts a 100 ms link from 7 MiB/s to 0.1 MiB/s; and the first send
through a relay waits about a second.

### QUIC windows, BBR and 0-RTT (#418)

`net.rs` `transport()` raised the flow-control windows from noq's 1.25 MB to 16 MiB a stream and
32 MiB a connection (8 and 16 MiB on phones and in the browser), and swapped CUBIC for BBR. The
same PC, 1 run, `pnpm bench wan --compare origin/main`, a busy PC:

| Metric                      | origin/main | Windows (CUBIC) | Windows + BBR |
| --------------------------- | ----------- | --------------- | ------------- |
| `wan.rtt50` big send        | 13.9-14.4   | 26.2            | 24.5-27.1     |
| `wan.rtt100` big send       | 7.3-7.4     | 14.9            | 15.6-16.1     |
| `wan.rtt100_loss1` big send | 0.1         | 0.2             | 0.8           |
| `wan.relay` big send        | 23.6-24.7   | 20.4            | 25.2-25.6     |

(MiB/s; ranges are separate runs.) Tiny sends didn't change: they wait on round trips, not
bandwidth. On loopback, two rounds of `pnpm bench net` (3 runs each, `BENCH_FILES=1000`) put
BBR and CUBIC, with either window, all in 63-137 MiB/s, and peak memory in 61-66 MB: noise.

A blob download that has to dial again (the offer's check connection closed) now sends its
request in 0-RTT when an earlier blob connection to that device left a session ticket, a round
trip sooner; a refused 0-RTT attempt asks again once the handshake ends. The guest list still
decides: a resumed session names its client from the ticket, so an uninvited or revoked guest
is refused on 0-RTT too (`a_resumed_guest_fetches_in_0rtt_behind_the_guest_list`).
`waft/control/1` stays 1-RTT, as its requests change state.

## Numbers on 2026-12-19: a send through a holder

The first `net.held.*` numbers (#325), on the owner's Windows PC, three runs each, with the
default `BENCH_HELD_MIB=64`. "Before" is the first run of the new metrics; "after" has the
hand-off read its sealed copy in whole chunk groups, not through `blobs().reader`, which reads
1 KiB at a time. The second "after" run repeats it with smaller direct sends.

| Metric                            | Before    | After             | The same send, direct |
| --------------------------------- | --------- | ----------------- | --------------------- |
| `net.held.hand_off.ms`            | 112 ms    | 56 ms, 123 ms     | 39 to 45 ms           |
| `net.held.big_hand_off.mib_per_s` | 5.3 MiB/s | 44.9, 43.3 MiB/s  | 71 to 78 MiB/s        |
| `net.held.deliver.ms`             | 28,942 ms | 28,999, 28,939 ms |                       |
| `net.held.receipt.ms`             | 28,996 ms | 29,051, 28,995 ms |                       |
| `net.held.big_deliver.mib_per_s`  |           | 106.9 MiB/s       | 71 to 78 MiB/s        |

- The hand-off of a big send is about 8 times faster. That is the time a sender has to stay
  open. A direct timing of the holder's pull alone went from 20.5 s to 0.7 s for 64 MiB; the
  rest of the hand-off is reading and sealing the file.
- A held send reaches a recipient who came back right after the hand-off only after about 29 s,
  whatever its size, with the holder's tick at 5 s in this build (#682).
  `net.held.big_deliver.mib_per_s` starts at the holder's offer, so it leaves that wait out; the
  first run still counted it and has no comparable number.

On 2026-12-21 (#682) a device that comes back calls a holder it knows of but never met, instead of
waiting for the holder's next look. That look backs off to 10 minutes in the shipped app. Between
two real machines on one network, a Windows PC (sender and recipient) and a Linux PC (holder), with
a 5 KB file, the sender closed and debug builds, one run each:

| Recipient was away | 0.16.1 | After |
| ------------------ | ------ | ----- |
| 3 s                |        | 1.0 s |
| 15 s               | 15.7 s | 1.1 s |
| 95 s               | 14.1 s | 1.4 s |

The time runs from the recipient's start until its History shows the file.

On 2026-12-24 (#325), on a busy Windows PC, 5 runs with `BENCH_HELD_MIB=16`, `net.held.deliver.ms` was
87 ms and `net.held.receipt.ms` 140 ms, against 29 s before #682 was fixed. The ceiling is 2,000 ms:
far above a slow machine, and below the holder's 5 s tick in this build.

## The website (2026-12-24)

usewaft.app before and after, a local copy of each build in Chromium with the API and analytics
replaced by local files, runs in turn. Phone: 1.6 Mbps, 150 ms round trip, CPU slowed 4 times.
Medians of 5, and the range:

| Phone                                | Before                 | After                  |
| ------------------------------------ | ---------------------- | ---------------------- |
| Home, first and largest paint        | 1,472 ms (1,300-1,776) | 1,044 ms (1,000-1,060) |
| Home, main thread blocked            | 752 ms (569-1,039)     | 273 ms (204-319)       |
| Home again, first paint              | 584 ms (556-680)       | 360 ms (328-376)       |
| Home, then How it works: first paint | 752 ms (620-836)       | 428 ms (364-472)       |
| Ideas, first paint                   | 1,032 ms (952-1,184)   | 848 ms (756-932)       |
| Stats, first paint                   | 988 ms (960-1,168)     | 768 ms (660-816)       |
| Stats, numbers shown                 | 1,934 ms (1,838-2,202) | 1,151 ms (1,011-1,284) |

How it works opened first, the home page on a computer, and scrolling showed no clear change.

- Styles are in the page: as files they cost a round trip before the first paint. They add 5 to
  10 KB to each page, still faster on a second page.
- The home page's script measured the page before the first paint, which made the browser lay it
  out twice.
- `/_astro/*` is cached for a year; it was checked with the server on every load.
- The Stats page loads its chart library (42 KB) beside the numbers, not before them, and draws
  each chart in its own task.
- The font preload stays. Without it a phone paints about 0.5 s sooner, but in the fallback font,
  and with Android's Roboto the Stats page then moved (CLS 0.19).

What is left: the first layout, mostly shaping text in the variable font (about half a second on
that slow phone), and the Ideas board, which moves the page (CLS 0.38) when its cards arrive.

## Delivery rate in the field

usewaft.app/stats shows how many real sends arrive, and how fast: of the sends that went through the
Outbox and were settled in the last 7 days, the share the recipient confirmed within a minute, an
hour, 24 hours and 7 days. The numbers come from the anonymous daily count of people who share it
(ADR 0008, which says what counts and what is left out). Read them with care:

- **They read high.** A lost or wiped phone never reports, so its undelivered sends are missing.
- They are measured at the sender. A send whose receipt waits for the sender to come back online
  counts from when the sender hears, which can be later than it arrived.
- Sends that go straight through never enter the Outbox and aren't in them.

## Not measured here

Real networks and phones: a real LAN against a real relay, a phone on a VPN, Android cold start.
`wan` only simulates distance and loss, with no bandwidth limit, jitter or reordering. Record real
ones by hand in the Performance table of `docs/testing/transfer-matrix.md`, with the date.

## Agent check

On 2026-12-07 a fresh agent, given only this repo and the task "prove how fast Waft is at
connecting", found `pnpm bench net counts` through `AGENTS.md` and this page, and finished in 11
tool calls with no failed command. Its notes changed this page: the "measure now" row (it had taken
`--compare` for the only way), and the `net` defaults stated in one place.
