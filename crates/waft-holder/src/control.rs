//! How `health`, `status` and `prune` reach the running holder: one JSON line
//! each way over loopback. Only that holder opens the store, so a command
//! never works on it from outside. The port and a token are in a file only the
//! holder's user can read, so another user of the machine can't ask.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use waft_core::{ContactKind, Core, Platform, Pruned};

use crate::platform::HolderPlatform;

/// The secret's name: the port and the token, with a space between.
const SECRET: &str = "control";
/// The longest question. The holder's answers are short too.
const MAX_LINE: u64 = 4096;
/// `prune --all` may have many files to delete.
const WAIT: Duration = Duration::from_secs(60);

#[derive(Debug, Serialize, Deserialize)]
pub enum Ask {
    Status,
    /// `force` confirms `all`.
    Prune {
        all: bool,
        force: bool,
    },
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub enum Answer {
    Status(Status),
    Pruned(Pruned),
    /// Nothing was deleted: this is what `prune --all --force` would delete.
    NotConfirmed {
        sends: usize,
        bytes: u64,
    },
    Failed(String),
}

/// What `status --json` prints: numbers only, never a name.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub version: String,
    pub held_sends: usize,
    pub used_bytes: u64,
    pub limit_bytes: u64,
    /// Free on the disk that held sends are on, if the system says.
    pub free_bytes: Option<u64>,
    /// The chosen folder isn't there (an unplugged drive): holding is paused.
    pub held_folder_missing: bool,
    pub contacts: Contacts,
    pub last_delivery_ms: Option<u64>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contacts {
    pub my_devices: usize,
    pub people: usize,
}

#[derive(Serialize, Deserialize)]
struct Question {
    token: String,
    ask: Ask,
}

pub struct Control {
    listener: TcpListener,
    token: String,
}

impl Control {
    pub async fn open(platform: &HolderPlatform) -> Result<Self, String> {
        let err = |e: &dyn std::fmt::Display| format!("the status port: {e}");
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| err(&e))?;
        let port = listener.local_addr().map_err(|e| err(&e))?.port();
        let mut bytes = [0u8; 32];
        rustls::crypto::ring::default_provider()
            .secure_random
            .fill(&mut bytes)
            .map_err(|_| "no random numbers from the system")?;
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        platform
            .store_secret(SECRET, format!("{port} {token}").as_bytes())
            .map_err(|e| err(&e))?;
        Ok(Self { listener, token })
    }

    /// Answers until dropped.
    pub async fn serve(self, core: Arc<Core>) {
        let token: Arc<str> = self.token.into();
        loop {
            let Ok((stream, _)) = self.listener.accept().await else {
                // Out of file handles, say: not a loop that eats the CPU.
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            };
            let (core, token) = (core.clone(), token.clone());
            tokio::spawn(async move {
                let _ = tokio::time::timeout(WAIT, reply(stream, &token, &core)).await;
            });
        }
    }
}

async fn reply(mut stream: TcpStream, token: &str, core: &Core) -> std::io::Result<()> {
    let mut line = String::new();
    let (read, mut write) = stream.split();
    BufReader::new(read.take(MAX_LINE))
        .read_line(&mut line)
        .await?;
    // Whoever doesn't know the token hears nothing.
    let Some(question) = serde_json::from_str::<Question>(&line)
        .ok()
        .filter(|q| q.token == token)
    else {
        return Ok(());
    };
    let answer = answer(core, question.ask).await;
    write.write_all(&serde_json::to_vec(&answer)?).await
}

async fn answer(core: &Core, ask: Ask) -> Answer {
    match ask {
        Ask::Status => {
            let (held, contacts) = (core.holding().await, core.contacts());
            let count = |kind| contacts.iter().filter(|c| c.kind == kind).count();
            Answer::Status(Status {
                version: env!("CARGO_PKG_VERSION").into(),
                held_sends: held.items.len(),
                used_bytes: held.used_bytes,
                limit_bytes: core.settings().hold_limit_bytes,
                free_bytes: held.max_limit_bytes,
                held_folder_missing: held.folder_missing,
                contacts: Contacts {
                    my_devices: count(ContactKind::MyDevice),
                    people: count(ContactKind::Person),
                },
                last_delivery_ms: core.last_held_delivery(),
            })
        }
        Ask::Prune {
            all: true,
            force: false,
        } => {
            let held = core.holding().await;
            Answer::NotConfirmed {
                sends: held.items.len(),
                bytes: held.used_bytes,
            }
        }
        Ask::Prune { all, .. } => match core.prune_held(all).await {
            Ok(pruned) => {
                log::info!("pruned {pruned:?}");
                Answer::Pruned(pruned)
            }
            Err(e) => Answer::Failed(e.to_string()),
        },
    }
}

/// Asks the holder running on `data_dir`; `None` when none answers.
pub async fn ask(data_dir: &Path, ask: Ask) -> Option<Answer> {
    let secret = std::fs::read_to_string(data_dir.join(format!("{SECRET}.secret"))).ok()?;
    let (port, token) = secret.split_once(' ')?;
    let port: u16 = port.parse().ok()?;
    let token = token.into();
    let question = serde_json::to_string(&Question { token, ask }).ok()?;
    let talk = async {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
        stream.write_all(format!("{question}\n").as_bytes()).await?;
        let mut answer = Vec::new();
        stream.take(MAX_LINE).read_to_end(&mut answer).await?;
        std::io::Result::Ok(answer)
    };
    let answer = tokio::time::timeout(WAIT, talk).await.ok()?.ok()?;
    serde_json::from_slice(&answer).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use waft_core::{HeadlessInvite, MemoryStorage, Storage};

    /// A holder with one send held for a device, on a store of its own.
    async fn holder(dir: &Path) -> Arc<Core> {
        let platform = Arc::new(HolderPlatform {
            invite: HeadlessInvite::Closed,
            name: "Holder".into(),
            held_dir: dir.into(),
            data_dir: dir.into(),
        });
        let storage = Arc::new(MemoryStorage::default());
        let key = [7u8; 16];
        let folder = dir.join("blobs/held").join("07".repeat(16));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("0"), b"sealed").unwrap();
        let held = serde_json::json!([{
            "id": "a".repeat(64), "fromDevice": "phone", "forDevice": "laptop", "size": 6,
            "expiresAtMs": 9_000_000_000_000_000_u64, "group": "myDevices",
            "files": { "key": key, "sizes": [6] },
        }]);
        storage.save("held", &held.to_string()).unwrap();
        let contacts = serde_json::json!([{
            "id": "b".repeat(64), "name": "Sam", "kind": "person", "blocked": false,
            "pairedAtMs": 1, "online": false,
        }]);
        storage.save("contacts", &contacts.to_string()).unwrap();
        let core = Arc::new(Core::start(platform.clone(), storage).await.unwrap());
        let control = Control::open(&platform).await.unwrap();
        tokio::spawn(control.serve(core.clone()));
        core
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_running_holder_says_its_status_without_names() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(ask(dir.path(), Ask::Status).await, None, "none runs");
        let core = holder(dir.path()).await;

        let Some(Answer::Status(status)) = ask(dir.path(), Ask::Status).await else {
            panic!("no status");
        };
        let mut json = serde_json::to_value(&status).unwrap();
        assert!(json["freeBytes"].take().as_u64().unwrap() > 0);
        assert_eq!(
            json,
            serde_json::json!({
                "version": env!("CARGO_PKG_VERSION"),
                "heldSends": 1,
                "usedBytes": 6,
                "limitBytes": 10_u64 << 30,
                "freeBytes": null,
                "heldFolderMissing": false,
                "contacts": { "myDevices": 0, "people": 1 },
                "lastDeliveryMs": null,
            })
        );

        // Another program on the machine doesn't know the token.
        let secret = dir.path().join("control.secret");
        let known = std::fs::read_to_string(&secret).unwrap();
        let port = known.split_once(' ').unwrap().0;
        std::fs::write(&secret, format!("{port} guess")).unwrap();
        let forced = Ask::Prune {
            all: true,
            force: true,
        };
        assert_eq!(ask(dir.path(), forced).await, None);
        assert_eq!(core.holding().await.items.len(), 1);
        core.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn prune_all_deletes_nothing_until_confirmed() {
        let dir = tempfile::tempdir().unwrap();
        let core = holder(dir.path()).await;
        let data = dir.path().join("blobs/held").join("07".repeat(16));
        let prune = |all, force| ask(dir.path(), Ask::Prune { all, force });

        // Nothing expired: a plain prune leaves it, `--force` or not.
        for force in [false, true] {
            let nothing = Answer::Pruned(Pruned::default());
            assert_eq!(prune(false, force).await, Some(nothing));
        }
        let refused = Answer::NotConfirmed { sends: 1, bytes: 6 };
        assert_eq!(prune(true, false).await, Some(refused));
        assert_eq!(core.holding().await.items.len(), 1);
        assert!(data.join("0").exists());

        let gone = Pruned {
            sends: 1,
            bytes: 6,
            leftovers: 0,
        };
        assert_eq!(prune(true, true).await, Some(Answer::Pruned(gone)));
        assert!(core.holding().await.items.is_empty());
        assert!(!data.exists());
        core.shutdown().await;
    }
}
