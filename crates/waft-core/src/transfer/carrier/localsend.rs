//! The LocalSend adapter: sends with a LocalSend device's upload API. Its
//! receives arrive through LocalSend's server as pushed files.

use tokio::sync::watch;

use super::{End, Ended, Reporter, Step, cancelled};
use crate::Inner;
use crate::localsend::{OutFile, Peer};
use crate::platform::lock;
use crate::transfer::{Content, Route, cut_short, item_of_each, stopped_short};

impl Inner {
    /// Sends `content` to a LocalSend device.
    pub(in crate::transfer) async fn send_localsend(
        &self,
        content: &Content,
        peer: Peer,
        cancel: &watch::Receiver<bool>,
        report: &Reporter,
    ) -> Ended {
        use crate::localsend::Step as Upload;
        report.report(Step::Connecting);
        let files = self.stored_files(content).await?;
        let items = item_of_each(files.iter().map(|(name, ..)| name.as_str()));
        // The files their device said it has: a cancel doesn't take those back.
        let taken = std::sync::Mutex::new(Vec::new());
        let files = files
            .into_iter()
            .map(|(name, hash, size)| OutFile { name, hash, size })
            .collect();
        let me = self.localsend_info(None);
        let upload =
            self.localsend.upload(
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
                    Upload::Taken(file) => lock(&taken).push(file),
                },
            );
        let mut cancel = cancel.clone();
        tokio::select! {
            biased;
            delivered = upload => match delivered {
                Ok(true) => Ok(End::Done),
                Ok(false) => Ok(End::Declined),
                // What it had taken by then is said to be there.
                Err(error) => Err(cut_short(error, &items, &lock(&taken))),
            },
            // Dropping the upload tells the device.
            () = cancelled(&mut cancel) => {
                report.unless_all_sent(Err(stopped_short(&items, &lock(&taken))))
            }
        }
    }
}
