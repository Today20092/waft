# Performance

How to measure Waft's size, connections and speed, and how to prove that a change makes them
better. One command does it all: `pnpm bench` (`scripts/bench.mjs`; its header lists the flags).

## Jobs

| You want to                                             | Run                                                                                   |
| ------------------------------------------------------- | ------------------------------------------------------------------------------------- |
| Check a change didn't make Waft bigger or chattier      | `pnpm bench` (one group: `pnpm bench web`)                                            |
| Measure how fast finding, pairing and sending are now   | `pnpm bench net counts` (it builds what it needs; a cold build takes several minutes) |
| Find out why something grew                             | the command its `over` message names                                                  |
| Prove a change makes finding, pairing or sending faster | `pnpm bench net counts --compare origin/main`                                         |
| Prove a change makes the app start faster               | `pnpm build:web`, then `pnpm bench start` on each commit                              |
| Keep growth that is worth its cost                      | `pnpm bench <group> --accept "<reason>"`, commit the budget                           |

Every PR also gets a **Bench** comment (`.github/workflows/bench.yml`): web, counts and net,
measured on the PR and on its base, side by side.

## What is measured

| Group     | Metrics                                                                                                  | Kind   | CI                   |
| --------- | -------------------------------------------------------------------------------------------------------- | ------ | -------------------- |
| `web`     | JS loaded at start, all JS, CSS (brotli), all assets                                                     | budget | `ui` job             |
| `wasm`    | release browser core, raw and brotli                                                                     | budget | `transfer` job       |
| `desktop` | dmg, AppImage, deb, Windows setup                                                                        | budget | `package.yml`        |
| `android` | APK (debug in CI, release locally)                                                                       | budget | `android` job        |
| `counts`  | QUIC connections and control messages, to pair and to send one file                                      | budget | `rust` job (Linux)   |
| `net`     | time to find a device over mDNS, pair, send a tiny file; big-file speed; 10,000 small files; peak memory | trend  | Bench comment        |
| `start`   | cold start to a working core (web, in Chromium); to a loaded page (desktop)                              | trend  | none: run it locally |

A **budget** metric fails CI when it passes its budget in `bench/budgets.json`: sizes may grow 5%
over their baseline, counts not at all. A **trend** metric never fails; it is a median, compared
with the base commit.

## Reading a timing

- `net` runs two Cores in one process on one host, in the `perf` profile (release speed, quick
  link). It shows what the code costs, not what a real network adds. Each sample is a fresh pair
  of devices; the value is the median of `BENCH_RUNS` (default 3).
- On a shared CI runner a change under about 20% is noise. On one PC, idle, about 10%.
- `net.discovery.ms` uses real mDNS multicast. Where multicast doesn't reach (some CI runners), the
  metric is missing, not zero.
- `net` sizes come from `BENCH_RUNS` (default 3), `BENCH_SEND_MIB` (256) and `BENCH_FILES` (10,000). Quicker while you iterate: `BENCH_RUNS=1 BENCH_SEND_MIB=64 BENCH_FILES=1000`.
- `start.desktop.ms` uses the newest `release/waft(.exe)` in the target dirs. Build it from your
  commit first (`pnpm tauri build --no-bundle`): an older binary without the start hook never
  reports ready.
- A counts change is a protocol change: each extra connection or message a step waits on costs
  at least one round trip.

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

## Not measured here

Real networks and phones: LAN against relay, a phone on a VPN, Android cold start. Record those
by hand in the Performance table of `docs/testing/transfer-matrix.md`, with the date.

## Agent check

On 2026-12-07 a fresh agent, given only this repo and the task "prove how fast Waft is at
connecting", found `pnpm bench net counts` through `AGENTS.md` and this page, and finished in 11
tool calls with no failed command. Its notes changed this page: the "measure now" row (it had taken
`--compare` for the only way), and the `net` defaults stated in one place.
