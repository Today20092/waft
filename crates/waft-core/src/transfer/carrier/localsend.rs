//! The LocalSend adapter: sends with a LocalSend device's upload API. Its
//! receives arrive through LocalSend's server as pushed files.

use super::{End, Ended, Reporter, Step};
use crate::Inner;
use crate::localsend::{OutFile, Peer};
use crate::transfer::{Content, Route};

impl Inner {
    /// Sends `content` to a LocalSend device.
    pub(in crate::transfer) async fn send_localsend(
        &self,
        content: &Content,
        peer: Peer,
        report: &Reporter,
    ) -> Ended {
        use crate::localsend::Step as Upload;
        report.report(Step::Connecting);
        let files = self
            .stored_files(content)
            .await?
            .into_iter()
            .map(|(name, hash, size)| OutFile { name, hash, size })
            .collect();
        let me = self.localsend_info(None);
        let delivered = self
            .localsend
            .upload(
                &me,
                &peer,
                self.node.blobs.serving(),
                files,
                |step| match step {
                    Upload::Waiting => report.report(Step::Waiting),
                    Upload::Sending => {
                        report.report(Step::Transferring);
                        report.report(Step::Route(Route::Local));
                    }
                    Upload::Progress { done, total } => {
                        report.report(Step::Progress { done, total })
                    }
                },
            )
            .await?;
        Ok(if delivered { End::Done } else { End::Declined })
    }
}
