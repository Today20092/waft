//! The scenarios `pnpm bench` times and counts, and the soak test.

use super::*;

/// Connections each step opens, summed over both devices. Every new QUIC
/// connection costs a handshake (at least one round trip), so these counts are
/// what `pnpm bench counts` holds to a budget (bench/budgets.json).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "pnpm bench counts runs it"]
async fn bench_counts() {
    let opened = |devices: &[&Device]| -> u64 {
        devices
            .iter()
            .map(|d| {
                d.core
                    .inner
                    .node
                    .endpoint
                    .metrics()
                    .socket
                    .num_conns_opened
                    .get()
            })
            .sum()
    };
    let mut a = Device::start("Alpha").await;
    let mut b = Device::start("Bravo").await;
    // Nearby asks a device it finds for its name, over one more connection. It
    // finds none where a network blocks mDNS, so it stays out of the count.
    for d in [&a, &b] {
        let node = &d.core.inner.node;
        for mdns in [&node.mdns, &node.peerdrop_mdns] {
            mdns.off.store(true, std::sync::atomic::Ordering::SeqCst);
            mdns.stop();
        }
    }
    pair(&mut a, &b).await;
    // Pairing ends with a shared-devices exchange that `pair` doesn't wait for:
    // let it go quiet, so its activity counts here and not in the send.
    poll_gap(Duration::from_millis(300)).await;
    let pair_conns = opened(&[&a, &b]);

    a.accept_from(&b.id());
    let item = b.file("hello.txt", b"hello");
    let sent = b
        .core
        .send_one(vec![item], Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let got = a.incoming().await;
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    let send_conns = opened(&[&a, &b]) - pair_conns;

    println!(
        "BENCH {}",
        serde_json::json!({
            "counts.pair.connections": pair_conns,
            "counts.send.connections": send_conns,
            "counts.pair.messages": 0u64,
            "counts.send.messages": 0u64,
        })
    );
    a.core.shutdown().await;
    b.core.shutdown().await;
}

/// A bench size from the environment, or `default`.
fn bench_env(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// A small seeded generator: a soak failure prints its seed, and the same seed
/// runs the same schedule again.
struct Schedule(u64);

impl Schedule {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

/// Soak (#325): Alpha, its own holder Hotel and its Contact Romeo go off, come
/// back and restart in a seeded random order while Alpha keeps sending. The
/// relay is down throughout (`net::relay_mode` names a closed port). Presence
/// settles between steps, but a hand-off or a delivery may still be under way
/// when the next step stops a device. In the end every send has arrived exactly
/// once, and Alpha's row for it is proven: delivered, not on a holder's word.
/// Alpha's daily count has each send that went through its Outbox once. Sizes:
/// SOAK_SEED (325), SOAK_ROUNDS (24; History keeps 500 rows, so at most about
/// 900).
#[tokio::test(flavor = "multi_thread")]
async fn soak_every_send_arrives_once_through_restarts_and_a_holder() {
    const NAMES: [&str; 3] = ["Alpha", "Hotel", "Romeo"];
    let seed = bench_env("SOAK_SEED", 325) as u64;
    let rounds = bench_env("SOAK_ROUNDS", 24);
    let mut schedule = Schedule(seed);

    let (mut a, h, r) = holder_and_offline_contact().await;
    share_counts(&a);
    let ids = [a.id(), h.id(), r.id()];
    // Each send's name, its bytes, and its Transfer if it went direct.
    let mut sent: Vec<(String, Vec<u8>, Option<TransferId>)> = Vec::new();
    // Whatever the schedule does, one send goes through the holder.
    let first = b"held before the schedule starts".to_vec();
    send_held(&mut a, &ids[2], "soak-first.txt", &first).await;
    sent.push(("soak-first.txt".into(), first, None));
    let mut devices = [Some(a), Some(h), Some(r)];
    let mut on = [true, true, false];
    let mut steps = vec![format!("seed {seed}")];

    // Alpha and each of the others agree on who is online; Hotel and Romeo
    // aren't Contacts, so the holder finds Romeo on its own tick.
    async fn settle(devices: &[Option<Device>; 3], ids: &[ContactId; 3], on: &[bool; 3]) {
        for (x, y) in [(0, 1), (1, 0), (0, 2), (2, 0)] {
            if on[x] {
                let d = devices[x].as_ref().unwrap();
                d.until(|core| contact_of(core, &ids[y]).is_some_and(|c| c.online == on[y]))
                    .await;
            }
        }
    }

    for round in 0..rounds {
        // Half the steps send; the rest stop, start or restart one device.
        let step = schedule.below(8);
        if step < 4 {
            if !on[0] {
                devices[0] = Some(devices[0].take().unwrap().restart().await);
                on[0] = true;
                settle(&devices, &ids, &on).await;
            }
            let a = devices[0].as_ref().unwrap();
            let name = format!("soak-{round}.txt");
            let body = format!("soak send {round} of seed {seed}").into_bytes();
            let went = a
                .core
                .send(
                    vec![a.file(&name, &body)],
                    vec![Recipient::Contact { id: ids[2].clone() }],
                )
                .await
                .unwrap();
            steps.push(format!("{round}: send {name} (Romeo on: {})", on[2]));
            // A direct send is a Transfer, not an Outbox entry: let it end, or
            // fall back to the Outbox, before a device stops under it.
            if let Some(id) = &went.transfer {
                a.until(|core| !core.inner.transfers.is_running(id)).await;
            }
            sent.push((name, body, went.transfer));
            continue;
        }
        let i = schedule.below(3) as usize;
        let d = devices[i].take().unwrap();
        // Step 4 or 5 flips the device; 6 or 7 restarts it (starts it if off).
        if step < 6 && on[i] {
            d.core.shutdown().await;
            devices[i] = Some(d);
            on[i] = false;
            steps.push(format!("{round}: {} off", NAMES[i]));
        } else {
            devices[i] = Some(d.restart().await);
            steps.push(format!(
                "{round}: {} (re)starts, was on: {}",
                NAMES[i], on[i]
            ));
            on[i] = true;
        }
        settle(&devices, &ids, &on).await;
    }

    // Everyone is back: the Outbox empties by itself.
    for i in 0..3 {
        if !on[i] {
            devices[i] = Some(devices[i].take().unwrap().restart().await);
            on[i] = true;
        }
    }
    settle(&devices, &ids, &on).await;
    let [a, h, r] = devices.map(Option::unwrap);
    let log = steps.join("\n");
    let all_here = |d: &Device| {
        sent.iter()
            .all(|(name, ..)| d.downloads_dir().join(name).exists())
    };
    let done = tokio::time::timeout(3 * WAIT, async {
        // A stale entry waits for a person: it will never arrive by itself.
        let stuck = |core: &Core| core.outbox().iter().any(|e| e.state == OutboxState::Stale);
        // Done when nothing waits at Alpha, Romeo has it all and Hotel
        // keeps no copy that it could still deliver a second time.
        let settled =
            || a.core.outbox().is_empty() && all_here(&r) && h.core.inner.held.list().is_empty();
        while !settled() && !stuck(&a.core) {
            poll_gap(Duration::from_millis(50)).await;
        }
    });
    if done.await.is_err() || !a.core.outbox().is_empty() {
        let missing: Vec<_> = sent
            .iter()
            .filter(|(name, ..)| !r.downloads_dir().join(name).exists())
            .map(|(name, ..)| name)
            .collect();
        let rows: Vec<_> = a
            .core
            .history()
            .into_iter()
            .filter(|row| row.items.iter().any(|i| missing.contains(&&i.name)))
            .map(|row| (row.items[0].name.clone(), row.outcome, row.results))
            .collect();
        panic!(
            "Romeo never got {missing:?}.\n{log}\nAlpha's rows for them: {rows:#?}\nAlpha's Outbox: {:#?}\nHotel still holds: {:#?}",
            a.core.outbox(),
            h.core.inner.held.list()
        );
    }

    // A second arrival would land beside the first under another name.
    let landed = std::fs::read_dir(r.downloads_dir()).unwrap().count();
    assert_eq!(landed, sent.len(), "a send arrived twice\n{log}");
    // A lost final reply can leave a saved send unconfirmed until the
    // automatic delivery check finishes. It must still end confirmed.
    a.until(|core| {
        !core.history().iter().any(|row| {
            row.direction == Direction::Send
                && row.results.values().any(RecipientResult::unconfirmed)
        })
    })
    .await;
    let (sender_rows, recipient_rows) = (a.core.history(), r.core.history());
    let named = |rows: &[HistoryEntry], name: &str, direction: Direction| -> Vec<HistoryEntry> {
        (rows.iter())
            .filter(|row| row.direction == direction && row.items[0].name == name)
            .cloned()
            .collect()
    };
    for (name, body, _) in &sent {
        assert_eq!(&r.downloaded(name), body, "{name}\n{log}");
        // Romeo took it once: a repeat of the same bytes would leave no
        // second file, only a second row.
        let got = named(&recipient_rows, name, Direction::Receive);
        let saved = got
            .iter()
            .filter(|row| row.outcome == TransferOutcome::Completed);
        assert_eq!(saved.count(), 1, "{name} at Romeo\n{log}\n{got:#?}");
        // Alpha has one row for it, proven, even just after Romeo restarts.
        let rows = named(&sender_rows, name, Direction::Send);
        let [row] = &rows[..] else {
            panic!("one row for {name} at Alpha\n{log}\n{rows:#?}")
        };
        let proven = row.outcome == TransferOutcome::Completed && !row.unverified;
        assert!(proven, "{name} at Alpha\n{log}\n{row:#?}");
    }
    // A send that went direct is in the count only if it fell back to the Outbox.
    let queued = sent.iter().filter(|(.., direct)| direct.is_none()).count();
    a.until(|core| core.usage_preview().delivered_7d as usize >= queued)
        .await;
    let count = a.core.usage_preview();
    assert!(
        (queued..=sent.len()).contains(&(count.delivered_7d as usize)),
        "{queued} of {} sends were queued\n{log}\n{count:#?}",
        sent.len()
    );
    assert_eq!(count.undelivered, 0, "{log}");
    assert!(count.via_holder >= 1, "{log}\n{count:#?}");
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
}

/// `pnpm bench net`, held sends: Alpha hands `items` to its own holder for
/// Romeo, who is off, then Romeo comes back. Milliseconds until the holder has
/// it, from Romeo's start until Romeo has it, from Romeo's start until
/// Alpha's Outbox closes it on Romeo's receipt, and from the holder's offer
/// until Romeo has it (the bytes alone, without the wait for the holder).
async fn timed_held(name: &str, mib: usize) -> (f64, f64, f64, f64) {
    let ms = |since: std::time::Instant| since.elapsed().as_secs_f64() * 1000.0;
    let (mut a, h, r) = holder_and_offline_contact().await;
    let r_id = r.id();
    let item = match mib {
        0 => a.file(name, b"hello"),
        mib => a.big_file(name, mib),
    };
    let started = std::time::Instant::now();
    hold_items(&mut a, &r_id, vec![item]).await;
    let hand_off = ms(started);

    let started = std::time::Instant::now();
    let mut r = r.restart().await;
    let got = r.incoming().await;
    let offered = std::time::Instant::now();
    assert_eq!(r.finished(&got).await, TransferOutcome::Completed);
    let (deliver, fetch) = (ms(started), ms(offered));
    assert_eq!(held_ended(&a, &r_id).await, TransferOutcome::Completed);
    let receipt = ms(started);
    for d in [a, h, r] {
        d.core.shutdown().await;
    }
    (hand_off, deliver, receipt, fetch)
}

/// Timings for `pnpm bench net`: each run starts two fresh devices on this host
/// and times finding each other over mDNS, pairing, a tiny send, a big send and
/// a send of many small files (each also split into import, wire, save and
/// confirm), and a restart until a tiny send gets through again. Prints every
/// sample; the script takes medians.
/// Then a tiny and a big send through a holder to a recipient who is off
/// (`timed_held`).
/// Sizes: BENCH_RUNS (3), BENCH_SEND_MIB (256), BENCH_FILES (10000),
/// BENCH_HELD_MIB (64).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "pnpm bench net runs it"]
async fn bench_timings() {
    use std::time::Instant;
    let (runs, mib, count) = (
        bench_env("BENCH_RUNS", 3),
        bench_env("BENCH_SEND_MIB", 256),
        bench_env("BENCH_FILES", 10_000),
    );
    let held_mib = bench_env("BENCH_HELD_MIB", 64);
    let ms = |since: Instant| since.elapsed().as_secs_f64() * 1000.0;
    let mut samples: std::collections::BTreeMap<String, Vec<f64>> = Default::default();
    let mut push = |metric: &str, value: f64| {
        samples.entry(metric.to_owned()).or_default().push(value);
    };
    for _ in 0..runs {
        let mut a = Device::start("Alpha").await;
        let mut b = Device::start("Bravo").await;

        // Over real mDNS, not a lookup: multicast may not reach on some hosts
        // (CI runners), and then the sample is missing rather than wrong.
        let started = Instant::now();
        for device in [&a, &b] {
            device
                .core
                .set_discoverability(Discoverability::Everyone)
                .unwrap();
        }
        let b_id = b.id().0;
        while started.elapsed() < Duration::from_secs(15) {
            if a.core.nearby().iter().any(|d| d.id == b_id) {
                push("net.discovery.ms", ms(started));
                break;
            }
            poll_gap(Duration::from_millis(10)).await;
        }

        let started = Instant::now();
        pair(&mut a, &b).await;
        push("net.pair.ms", ms(started));
        a.accept_from(&b.id());

        let tiny = vec![b.file("tiny.txt", b"hello")];
        push("net.tiny_send.ms", timed_send(&mut a, &mut b, tiny).await);
        let big = vec![b.big_file("big.bin", mib)];
        let big = timed_phases(&mut a, &mut b, big).await;
        push("net.big_send.mib_per_s", mib as f64 / (big.total / 1000.0));
        let many = (0..count)
            .map(|i| b.file(&format!("f{i}.txt"), &[b'x'; 1024]))
            .collect();
        let many = timed_phases(&mut a, &mut b, many).await;
        push("net.many_files.ms", many.total);
        for (name, phases) in [("big_send", big), ("many_files", many)] {
            push(&format!("net.{name}.import.ms"), phases.import);
            push(&format!("net.{name}.wire.ms"), phases.wire);
            push(&format!("net.{name}.save.ms"), phases.save);
            push(&format!("net.{name}.confirm.ms"), phases.confirm);
        }

        // Only Bravo restarts, as in after_a_restart_contacts_reconnect_over_mdns_and_send.
        // It finds Alpha again over mDNS: where multicast doesn't reach, no sample.
        let started = Instant::now();
        let mut b = b.restart().await;
        let a_id = a.id();
        let online = |b: &Device| b.core.contacts().iter().any(|c| c.id == a_id && c.online);
        while !online(&b) && started.elapsed() < Duration::from_secs(15) {
            poll_gap(Duration::from_millis(10)).await;
        }
        if online(&b) {
            let tiny = vec![b.file("again.txt", b"hello")];
            timed_send(&mut a, &mut b, tiny).await;
            push("net.reconnect.ms", ms(started));
        }

        a.core.shutdown().await;
        b.core.shutdown().await;

        let (hand_off, deliver, receipt, _) = timed_held("held.txt", 0).await;
        push("net.held.hand_off.ms", hand_off);
        push("net.held.deliver.ms", deliver);
        push("net.held.receipt.ms", receipt);
        let (hand_off, _, _, fetch) = timed_held("held.bin", held_mib).await;
        let per_s = |ms: f64| held_mib as f64 / (ms / 1000.0);
        push("net.held.big_hand_off.mib_per_s", per_s(hand_off));
        push("net.held.big_deliver.mib_per_s", per_s(fetch));
    }
    push("net.peak_memory.bytes", peak_memory() as f64);
    println!("BENCH {}", serde_json::json!(samples));
}

/// A picked folder writes one file at a time, even when v2 fills eight streams.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "two large sends over a simulated 50 ms link"]
async fn a_picked_folder_drains_two_full_offers_on_a_far_link() {
    let memory = memory_transport::Memory::with_link(Duration::from_millis(25), 0);
    let hook: net::EndpointHook = Arc::new(move |builder, id| memory.only_transport(builder, id));
    let mut a = net::ENDPOINT_HOOK
        .scope(hook.clone(), Device::start("Alpha"))
        .await;
    let mut b = net::ENDPOINT_HOOK.scope(hook, Device::start("Bravo")).await;
    meet(&a, &b);
    a.accept_from(&b.id());
    save_to_tree(&a, "content://tree/Waft");
    let mut bytes = vec![0; 10 * MIB];
    let mut random = blake3::Hasher::new().finalize_xof();
    for round in 0..2 {
        let items = (0..10)
            .map(|i| {
                random.fill(&mut bytes);
                b.file(&format!("{round}-{i}.bin"), &bytes)
            })
            .collect();
        timed_send(&mut a, &mut b, items).await;
    }
    assert_eq!(std::fs::read_dir(a.downloads_dir()).unwrap().count(), 20);
}

/// Timings for `pnpm bench wan`: two devices that reach each other only over
/// the in-memory transport with a set round trip (and loss), then only through
/// a relay on this host. Each times a tiny send and a big send's speed, offline.
/// Sizes: BENCH_RUNS (3), BENCH_WAN_MIB (32; at most 1 on the lossy link,
/// which runs near 0.14 MiB/s, as loss-based congestion control predicts).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "pnpm bench wan runs it"]
async fn bench_wan() {
    // Windows wakes timers every 15.6 ms by default, which would add up to
    // that to each delayed datagram; 1 ms keeps the round trip as set.
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::Media::timeBeginPeriod(1);
    }
    let (runs, wan_mib) = (bench_env("BENCH_RUNS", 3), bench_env("BENCH_WAN_MIB", 32));
    let (relay_map, relay_url, _relay) = iroh::test_utils::run_relay_server().await.unwrap();
    let relayed: net::EndpointHook = Arc::new(move |builder, _id| {
        builder
            .clear_ip_transports()
            .relay_mode(iroh::RelayMode::Custom(relay_map.clone()))
            .ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify())
            .clear_address_lookup()
            .address_lookup(memory_transport::AtRelay(relay_url.clone()))
    });
    // (name, one-way delay in ms, lose every n-th datagram, most MiB to send)
    let links = [
        ("rtt50", 25, 0, usize::MAX),
        ("rtt100", 50, 0, usize::MAX),
        ("rtt100_loss1", 50, 100, 1),
    ];
    let mut samples: std::collections::BTreeMap<String, Vec<f64>> = Default::default();
    for _ in 0..runs {
        let mut hooks: Vec<(&str, usize, net::EndpointHook)> = links
            .iter()
            .map(|&(name, delay, drop_every, most)| {
                let memory =
                    memory_transport::Memory::with_link(Duration::from_millis(delay), drop_every);
                let hook: net::EndpointHook =
                    Arc::new(move |builder, id| memory.only_transport(builder, id));
                (name, wan_mib.min(most), hook)
            })
            .collect();
        hooks.push(("relay", wan_mib, relayed.clone()));
        for (name, mib, hook) in hooks {
            let mut a = net::ENDPOINT_HOOK
                .scope(hook.clone(), Device::start("Alpha"))
                .await;
            let mut b = net::ENDPOINT_HOOK.scope(hook, Device::start("Bravo")).await;
            meet(&a, &b);
            a.accept_from(&b.id());
            let tiny = vec![b.file("tiny.txt", b"hello")];
            let took = timed_send(&mut a, &mut b, tiny).await;
            samples
                .entry(format!("wan.{name}.tiny_send.ms"))
                .or_default()
                .push(took);
            let big = vec![b.big_file("big.bin", mib)];
            let took = timed_send(&mut a, &mut b, big).await;
            samples
                .entry(format!("wan.{name}.big_send.mib_per_s"))
                .or_default()
                .push(mib as f64 / (took / 1000.0));
            if name == "relay" {
                let row = b.core.history().into_iter().next().unwrap();
                assert_eq!(row.route, Some(Route::Relay), "the relay carried it");
            }
            a.core.shutdown().await;
            b.core.shutdown().await;
        }
    }
    println!("BENCH {}", serde_json::json!(samples));
}

/// Milliseconds for `b` to send `items` to `a`, which accepts it, until both finish.
async fn timed_send(a: &mut Device, b: &mut Device, items: Vec<SendItem>) -> f64 {
    timed_phases(a, b, items).await.total
}

/// Where one send's time goes, in milliseconds.
struct Phases {
    /// The sender reads and hashes the files (`send_one` returns).
    import: f64,
    /// The offer, its answer and the bytes, until the receiver has them all.
    wire: f64,
    /// The receiver moves the files into its folder and finishes.
    save: f64,
    /// The sender hears that the files arrived and finishes too.
    confirm: f64,
    /// Until both ends finish.
    total: f64,
}

async fn timed_phases(a: &mut Device, b: &mut Device, items: Vec<SendItem>) -> Phases {
    let ms = |since: std::time::Instant| since.elapsed().as_secs_f64() * 1000.0;
    let started = std::time::Instant::now();
    let sent = b
        .core
        .send_one(items, Recipient::Contact { id: a.id() })
        .await
        .unwrap();
    let import = ms(started);
    let got = a.incoming().await;
    // The fetch ends with a last report of every byte.
    a.wait(|e| match e {
        CoreEvent::Transfer(TransferEvent {
            id,
            change: TransferChange::Progress { done, total, .. },
        }) if *id == got && done == total => Some(()),
        _ => None,
    })
    .await;
    let fetched = ms(started);
    assert_eq!(a.finished(&got).await, TransferOutcome::Completed);
    let saved = ms(started);
    assert_eq!(b.finished(&sent).await, TransferOutcome::Completed);
    let total = ms(started);
    Phases {
        import,
        wire: fetched - import,
        save: saved - fetched,
        confirm: total - saved,
        total,
    }
}

/// The most memory this process has held, in bytes.
fn peak_memory() -> u64 {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size);
        counters.PeakWorkingSetSize as u64
    }
    #[cfg(unix)]
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        // Linux reports kilobytes, macOS bytes.
        let max = usage.ru_maxrss as u64;
        if cfg!(target_os = "macos") {
            max
        } else {
            max * 1024
        }
    }
}
