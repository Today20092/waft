//! The `waft/control/1` wire format: one request per bi-stream; each message is a
//! big-endian `u32` length, then that many bytes of JSON.

use iroh::EndpointAddr;
use iroh::endpoint::{RecvStream, SendStream};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::transfer::{ItemSummary, TransferId};

/// Big enough for a ~256px profile photo as a data URL.
const MAX_MESSAGE: usize = 1 << 20;

/// What a device tells others about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Profile {
    pub name: String,
    pub photo: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Request {
    /// Presence and profile exchange. Answered with [`Reply::Hello`] or [`Reply::Refused`].
    Hello(Profile),
    /// Start pairing. Answered with `Hello`, then both sides send `Paired` with their answer.
    Pair {
        token: Option<String>,
        profile: Profile,
    },
    /// Asked of a short-code rendezvous endpoint: where is the device behind this code?
    Locate,
    /// Files waiting to be fetched over iroh-blobs. Answered with `Accepted` or
    /// `Refused`, then `Progress`… and `Done` or `Failed`.
    Offer(OfferMsg),
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct OfferMsg {
    pub transfer: TransferId,
    pub items: Vec<ItemSummary>,
    /// The collection's root hash.
    pub root: String,
    /// The sender's addresses, for when the warm route fails.
    pub addr: EndpointAddr,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Reply {
    Hello(Profile),
    Refused,
    Paired { accepted: bool },
    Located(EndpointAddr),
    Accepted,
    Progress { done: u64 },
    Done,
    Failed { reason: String },
}

pub(crate) async fn write<T: Serialize>(send: &mut SendStream, msg: &T) -> Result<()> {
    let body = serde_json::to_vec(msg).map_err(CoreError::network)?;
    let len = u32::try_from(body.len()).map_err(CoreError::network)?;
    send.write_all(&len.to_be_bytes())
        .await
        .map_err(CoreError::network)?;
    send.write_all(&body).await.map_err(CoreError::network)
}

pub(crate) async fn read<T: DeserializeOwned>(recv: &mut RecvStream) -> Result<T> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len)
        .await
        .map_err(CoreError::network)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_MESSAGE {
        return Err(CoreError::network("control message too large"));
    }
    let mut body = vec![0; len];
    recv.read_exact(&mut body)
        .await
        .map_err(CoreError::network)?;
    serde_json::from_slice(&body).map_err(CoreError::network)
}
