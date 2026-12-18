//! Release proof against a separate program. Set PEERDROP to the pinned CLI.

use std::io::Write;
use std::process::{Command, Stdio};

use sha2::{Digest, Sha256};

use super::{AppAccess, Device, Link, Path, files_in, noise, token_link, v2};

fn digests(folder: &Path) -> Vec<(String, [u8; 32])> {
    files_in(folder)
        .into_iter()
        .map(|(name, bytes)| (name, Sha256::digest(bytes).into()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires PEERDROP pointing to the standalone command"]
async fn peerdrop_cli_round_trip() {
    let cli = std::env::var_os("PEERDROP").expect("set PEERDROP to the CLI executable");
    let waft = Device::start("Alpha").await;
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let inbox = dir.path().join("inbox");
    let fetched = dir.path().join("fetched");
    std::fs::create_dir_all(source.join("Trip/day 1")).unwrap();
    std::fs::create_dir(&inbox).unwrap();
    std::fs::write(source.join("Trip/day 1/photo.bin"), noise(3_000_000)).unwrap();
    std::fs::write(source.join("Trip/notes.txt"), b"hello").unwrap();
    let expected = digests(&source);
    assert_eq!(expected.len(), 2);

    // Give the CLI the secret through stdin, never in process arguments or logs.
    let run = |args: &[&str], mut link: Link| {
        // Use Waft's listening port even on runners without a private LAN address.
        let port = link.addrs.iter().find(|a| a.is_ipv4()).unwrap().port();
        link.addrs = vec![([127, 0, 0, 1], port).into()];
        link.relays.clear();
        let mut child = Command::new(&cli)
            .current_dir(dir.path())
            .args(args)
            .args([
                "--home",
                "cli",
                "--local",
                "--attempts",
                "1",
                "--timeout",
                "60s",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{}", v2::link::expose(&link)).unwrap();
        let status = child.wait().unwrap();
        assert!(
            status.success(),
            "peerdrop {} failed with {status}",
            args[0]
        );
    };
    let send = AppAccess::Send {
        folder: Some(inbox.to_string_lossy().into_owned()),
    };
    let (_, push) = token_link(&waft, send, false).await;
    run(&["send", "source/Trip", "--to", "-"], push);
    assert_eq!(digests(&inbox), expected);

    let fetch = AppAccess::Fetch {
        path: inbox.join("Trip").to_string_lossy().into_owned(),
    };
    let (_, pull) = token_link(&waft, fetch, false).await;
    run(&["fetch", "--from", "-", "--into", "fetched"], pull);
    assert_eq!(digests(&fetched), expected);
    waft.core.shutdown().await;
}
