//! How `health`, `status` and `prune` reach the running holder: one JSON line
//! each way over loopback. Only that holder opens the store, so a command
//! never works on it from outside. The port and two tokens are in a file only
//! the holder's user can read: one proves the question, the other the answer.
//! So another user of the machine can't ask, nor answer once the holder stopped.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use waft_core::{ContactKind, Core, HeldFor, Platform, Pruned, Volunteering};

use crate::platform::HolderPlatform;

/// The secret's name: the port, the asker's token and the holder's, with
/// spaces between.
const SECRET: &str = "control";
/// The longest question. The holder's answers are short too.
const MAX_LINE: u64 = 4096;
/// `prune --all` may have many files to delete.
const WAIT: Duration = Duration::from_secs(60);
/// How long a caller has to show the token, and how many may be at it at once:
/// anyone on the machine can connect, and the holder needs its file handles.
const TOKEN_WAIT: Duration = Duration::from_secs(5);
const MAX_CALLERS: usize = 32;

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
    /// What strangers use of each limit. The numbers above leave them out.
    pub volunteer: Volunteering,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contacts {
    pub my_devices: usize,
    pub people: usize,
}

/// A question or an answer, with the token of who says it.
#[derive(Serialize, Deserialize)]
struct Line<T> {
    token: String,
    says: T,
}

pub struct Control {
    listener: TcpListener,
    /// The asker's, then the holder's.
    tokens: [String; 2],
}

fn random_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut bytes)
        .map_err(|_| "no random numbers from the system")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

impl Control {
    pub async fn open(platform: &HolderPlatform) -> Result<Self, String> {
        let err = |e: &dyn std::fmt::Display| format!("the status port: {e}");
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| err(&e))?;
        let port = listener.local_addr().map_err(|e| err(&e))?.port();
        let tokens = [random_token()?, random_token()?];
        platform
            .store_secret(SECRET, format!("{port} {}", tokens.join(" ")).as_bytes())
            .map_err(|e| err(&e))?;
        Ok(Self { listener, tokens })
    }

    /// Answers until dropped.
    pub async fn serve(self, core: Arc<Core>) {
        let tokens = Arc::new(self.tokens);
        let callers = Arc::new(Semaphore::new(MAX_CALLERS));
        loop {
            // Never closed, so never an error.
            let Ok(caller) = callers.clone().acquire_owned().await else {
                return;
            };
            let Ok((stream, _)) = self.listener.accept().await else {
                // Out of file handles, say: not a loop that eats the CPU.
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            };
            let (core, tokens) = (core.clone(), tokens.clone());
            tokio::spawn(async move {
                let _ = tokio::time::timeout(WAIT, reply(stream, &tokens, &core)).await;
                drop(caller);
            });
        }
    }
}

async fn reply(
    mut stream: TcpStream,
    [asker, holder]: &[String; 2],
    core: &Core,
) -> std::io::Result<()> {
    let mut line = String::new();
    let (read, mut write) = stream.split();
    let mut read = BufReader::new(read.take(MAX_LINE));
    tokio::time::timeout(TOKEN_WAIT, read.read_line(&mut line)).await??;
    // Whoever doesn't know the token hears nothing.
    let Some(question) = serde_json::from_str::<Line<Ask>>(&line)
        .ok()
        .filter(|q| q.token == *asker)
    else {
        return Ok(());
    };
    let answer = Line {
        token: holder.clone(),
        says: answer(core, question.says).await,
    };
    write.write_all(&serde_json::to_vec(&answer)?).await
}

async fn answer(core: &Core, ask: Ask) -> Answer {
    match ask {
        Ask::Status => {
            let (held, contacts) = (core.holding().await, core.contacts());
            let count = |kind| contacts.iter().filter(|c| c.kind == kind).count();
            Answer::Status(Status {
                version: env!("CARGO_PKG_VERSION").into(),
                held_sends: (held.items.iter())
                    .filter(|h| h.group != HeldFor::Strangers)
                    .count(),
                used_bytes: held.used_bytes,
                limit_bytes: core.settings().hold_limit_bytes,
                free_bytes: held.max_limit_bytes,
                held_folder_missing: held.folder_missing,
                contacts: Contacts {
                    my_devices: count(ContactKind::MyDevice),
                    people: count(ContactKind::Person),
                },
                last_delivery_ms: core.last_held_delivery(),
                volunteer: core.volunteering(),
            })
        }
        Ask::Prune {
            all: true,
            force: false,
        } => {
            let held = core.holding().await;
            Answer::NotConfirmed {
                sends: held.items.len(),
                bytes: held.items.iter().map(|h| h.size).sum(),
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
    let mut parts = secret.split(' ');
    let port: u16 = parts.next()?.parse().ok()?;
    let (token, holder) = (parts.next()?.to_owned(), parts.next()?);
    let question = serde_json::to_string(&Line { token, says: ask }).ok()?;
    let talk = async {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
        stream.write_all(format!("{question}\n").as_bytes()).await?;
        let mut answer = Vec::new();
        stream.take(MAX_LINE).read_to_end(&mut answer).await?;
        std::io::Result::Ok(answer)
    };
    let answer = tokio::time::timeout(WAIT, talk).await.ok()?.ok()?;
    // A stopped holder's port may be another program's by now.
    serde_json::from_slice::<Line<Answer>>(&answer)
        .ok()
        .filter(|a| a.token == holder)
        .map(|a| a.says)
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
        let gb = 1_u64 << 30;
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
                "volunteer": {
                    "state": "off",
                    "heldSends": 0, "maxSends": 100,
                    "usedBytes": 0, "limitBytes": 5 * gb,
                    "dayBytes": 0, "dayLimitBytes": 10 * gb,
                    "monthBytes": 0, "monthLimitBytes": 100 * gb,
                    "sendersToday": 0, "sendersPerDay": 50,
                    "transfers": 0, "maxTransfers": 4,
                },
            })
        );

        // Another program on the machine doesn't know the token.
        let secret = dir.path().join("control.secret");
        let known = std::fs::read_to_string(&secret).unwrap();
        let parts: Vec<_> = known.split(' ').collect();
        std::fs::write(&secret, format!("{} guess {}", parts[0], parts[2])).unwrap();
        let forced = Ask::Prune {
            all: true,
            force: true,
        };
        assert_eq!(ask(dir.path(), forced).await, None);
        assert_eq!(core.holding().await.items.len(), 1);
        core.shutdown().await;
    }

    /// Another program took the port after the holder stopped or crashed.
    #[tokio::test]
    async fn an_answer_without_the_holders_token_is_not_believed() {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        std::fs::write(
            dir.path().join("control.secret"),
            format!("{port} asker holder"),
        )
        .unwrap();
        let server = tokio::spawn(async move {
            // It hears the asker's token, never the holder's.
            for token in ["asker", "holder"] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut line = String::new();
                BufReader::new(&mut stream)
                    .read_line(&mut line)
                    .await
                    .unwrap();
                assert!(line.contains("asker") && !line.contains("holder"));
                let says = Answer::Pruned(Pruned::default());
                let answer = Line {
                    token: token.into(),
                    says,
                };
                let answer = serde_json::to_vec(&answer).unwrap();
                stream.write_all(&answer).await.unwrap();
            }
        });
        let nothing = Answer::Pruned(Pruned::default());
        assert_eq!(ask(dir.path(), Ask::Status).await, None);
        assert_eq!(ask(dir.path(), Ask::Status).await, Some(nothing));
        server.await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn silent_callers_are_few_and_soon_hung_up_on() {
        let dir = tempfile::tempdir().unwrap();
        let core = holder(dir.path()).await;
        let secret = std::fs::read_to_string(dir.path().join("control.secret")).unwrap();
        let port: u16 = secret.split(' ').next().unwrap().parse().unwrap();
        let mut silent = Vec::new();
        for _ in 0..MAX_CALLERS {
            silent.push(TcpStream::connect(("127.0.0.1", port)).await.unwrap());
        }
        // Every place is taken: this one waits until they are hung up on.
        let asked = std::time::Instant::now();
        assert!(ask(dir.path(), Ask::Status).await.is_some());
        let waited = asked.elapsed();
        assert!(waited > TOKEN_WAIT / 2 && waited < WAIT / 2, "{waited:?}");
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
