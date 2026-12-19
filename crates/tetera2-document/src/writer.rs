//! The writer: one task, which applies transactions in the order they come, and the handle to it.

use std::sync::Arc;

use tokio::sync::{mpsc, oneshot, watch};

use crate::Snapshot;
use crate::transaction::{Applied, Refusal, Transaction};

/// How many transactions may wait for the writer before [`Document::apply`] waits for room. C2.3
/// refuses a command past a bound of its own, with `busy`, rather than waiting.
pub const QUEUE: usize = 256;

/// The document: a handle to its writer, and to the snapshot it published last.
///
/// Clones are handles to the same document, for each task that reads or writes. The writer stops
/// once every handle is gone, after it has applied what was sent.
#[derive(Debug, Clone)]
pub struct Document {
    requests: mpsc::Sender<Request>,
    published: watch::Receiver<Arc<Snapshot>>,
}

/// A transaction for the writer, and where to answer.
#[derive(Debug)]
struct Request {
    transaction: Transaction,
    answer: oneshot::Sender<Result<Applied, Refusal>>,
}

impl Document {
    /// A new document, empty at version 0, and its writer, a task on the current Tokio runtime.
    ///
    /// # Panics
    ///
    /// Outside a Tokio runtime, as `tokio::spawn` does.
    pub fn start() -> Document {
        let (requests, queued) = mpsc::channel(QUEUE);
        let (publish, published) = watch::channel(Arc::new(Snapshot::empty()));
        tokio::spawn(write(queued, publish));
        Document {
            requests,
            published,
        }
    }

    /// The snapshot of the latest version.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&self.published.borrow())
    }

    /// Applies `transaction` after those sent before it: the snapshot it made, and its change,
    /// or why it was refused.
    ///
    /// - **When it answers,** the snapshot it made is published: [`Document::snapshot`] gives it,
    ///   or a later one.
    /// - **Once it's sent,** a transaction is applied, even if its caller stops waiting for the
    ///   answer. It's sent once there's room in the queue ([`QUEUE`]).
    pub async fn apply(&self, transaction: Transaction) -> Result<Applied, Refusal> {
        let (answer, answered) = oneshot::channel();
        let request = Request {
            transaction,
            answer,
        };
        self.requests
            .send(request)
            .await
            .map_err(|_| Refusal::Stopped)?;
        answered.await.map_err(|_| Refusal::Stopped)?
    }
}

/// The writer: applies each transaction to the latest snapshot, publishes the snapshot it makes,
/// then answers. It's the only code that makes a version.
async fn write(mut queued: mpsc::Receiver<Request>, publish: watch::Sender<Arc<Snapshot>>) {
    let mut latest = Arc::clone(&publish.borrow());
    while let Some(Request {
        transaction,
        answer,
    }) = queued.recv().await
    {
        let answered = match latest.after(transaction) {
            Ok((snapshot, change)) => {
                latest = Arc::new(snapshot);
                // Before the answer, so that whoever it answers can read the version.
                publish.send_replace(Arc::clone(&latest));
                Ok(Applied {
                    snapshot: Arc::clone(&latest),
                    change,
                })
            }
            Err(refusal) => Err(refusal),
        };
        // Its caller may have stopped waiting: what it sent stands all the same.
        let _ = answer.send(answered);
    }
}
