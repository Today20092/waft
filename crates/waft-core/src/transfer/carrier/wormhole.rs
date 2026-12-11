//! The Wormhole adapter: sends to whoever types a code, and receives from a
//! code, in any Magic Wormhole app.

use tokio::sync::mpsc;

use super::{End, Ended, Reporter, Step};
use crate::Inner;
use crate::transfer::{Content, Pushed};
use crate::wormhole::{Incoming, OutFile};

impl Inner {
    /// Sends `content` to whoever types a new code, reported as
    /// [`Step::WormholeCode`].
    pub(in crate::transfer) async fn send_wormhole(
        &self,
        content: &Content,
        report: &Reporter,
    ) -> Ended {
        use crate::wormhole::Step as Send;
        let files = self
            .stored_files(content)
            .await?
            .into_iter()
            .map(|(name, hash, size)| OutFile { name, hash, size })
            .collect();
        let mut on = |step| match step {
            Send::Code(code) => {
                report.report(Step::WormholeCode(code));
                report.report(Step::Waiting);
            }
            Send::Connecting => report.report(Step::Connecting),
            Send::Sending(route) => {
                report.report(Step::Transferring);
                report.report(Step::Route(route));
            }
            Send::Progress { done, total } => report.report(Step::Progress { done, total }),
        };
        let ours = crate::net::own_ips(&self.node.endpoint);
        let delivered = self
            .wormhole
            .send(self.node.blobs.serving(), files, &ours, &mut on)
            .await?;
        Ok(if delivered { End::Done } else { End::Declined })
    }

    /// Accepts a Wormhole offer, pushing its files to `to`. Never returns:
    /// the receive ends when its files are saved, or with the failure pushed.
    pub(in crate::transfer) async fn accept_wormhole(
        &self,
        incoming: Incoming,
        to: mpsc::Sender<Pushed>,
        report: &Reporter,
    ) {
        let route = |route| report.report(Step::Route(route));
        let ours = crate::net::own_ips(&self.node.endpoint);
        if let Err(error) = incoming
            .accept(self.node.blobs.inbox(), &to, &ours, route)
            .await
        {
            let _ = to.send(Pushed::Failed(error)).await;
        }
        std::future::pending::<()>().await;
    }
}
