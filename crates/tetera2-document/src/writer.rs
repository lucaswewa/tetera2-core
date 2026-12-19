//! The writer: one task, which applies transactions in the order they come, and the handle to it.

use std::sync::Arc;

use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot, watch};

use crate::Snapshot;
use crate::recent::{Recent, Seen, WINDOW};
use crate::transaction::{Applied, Refusal, Transaction};

/// How many transactions may wait for the writer. Past it, [`Document::apply`] waits for room,
/// and [`Document::try_apply`] refuses with [`Refusal::Busy`].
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

    /// Applies `transaction` after those sent before it: its change, or why it was refused.
    ///
    /// - **When it answers,** the snapshot it made is published: [`Document::snapshot`] gives it,
    ///   or a later one.
    /// - **Once it's sent,** a transaction is applied, even if its caller stops waiting for the
    ///   answer. It's sent once there's room in the queue ([`QUEUE`]).
    /// - **Sent again,** while the writer remembers it ([`WINDOW`]), it's answered as it was the
    ///   first time, and changes nothing ([`Applied::repeat`]).
    pub async fn apply(&self, transaction: Transaction) -> Result<Applied, Refusal> {
        let (request, answered) = Request::new(transaction);
        self.requests
            .send(request)
            .await
            .map_err(|_| Refusal::Stopped)?;
        answered.await.map_err(|_| Refusal::Stopped)?
    }

    /// Applies `transaction` as [`Document::apply`] does, unless the queue is full: then it's
    /// refused with [`Refusal::Busy`], unsent, rather than waiting for room. A client's command
    /// is sent this way, so that a flood of them is refused rather than kept waiting.
    pub async fn try_apply(&self, transaction: Transaction) -> Result<Applied, Refusal> {
        let (request, answered) = Request::new(transaction);
        self.requests
            .try_send(request)
            .map_err(|error| match error {
                TrySendError::Full(_) => Refusal::Busy,
                TrySendError::Closed(_) => Refusal::Stopped,
            })?;
        answered.await.map_err(|_| Refusal::Stopped)?
    }
}

impl Request {
    /// A request for `transaction`, and where its answer comes.
    fn new(transaction: Transaction) -> (Request, oneshot::Receiver<Result<Applied, Refusal>>) {
        let (answer, answered) = oneshot::channel();
        let request = Request {
            transaction,
            answer,
        };
        (request, answered)
    }
}

/// The writer: applies each transaction to the latest snapshot, publishes the snapshot it makes,
/// then answers. It's the only code that makes a version.
///
/// It remembers the commands it applied last, by session and id ([`WINDOW`]): one sent again is
/// answered as it was the first time, and makes no version; an id sent again with other edits is
/// refused. As it's the only code that applies a transaction, a command sent twice at once is
/// still applied once: the second waits in the queue behind the first.
async fn write(mut queued: mpsc::Receiver<Request>, publish: watch::Sender<Arc<Snapshot>>) {
    let mut latest = Arc::clone(&publish.borrow());
    let mut recent = Recent::new(WINDOW);
    while let Some(Request {
        transaction,
        answer,
    }) = queued.recv().await
    {
        let answered = match recent.find(&transaction) {
            Some(Seen::Same(change)) => Ok(Applied {
                change,
                repeat: true,
            }),
            Some(Seen::Other(version)) => Err(Refusal::Reused { version }),
            None => match latest.after(&transaction) {
                Ok((snapshot, change)) => {
                    latest = Arc::new(snapshot);
                    // Before the answer, so that whoever it answers can read the version.
                    publish.send_replace(Arc::clone(&latest));
                    let change = Arc::new(change);
                    recent.remember(transaction, Arc::clone(&change));
                    Ok(Applied {
                        change,
                        repeat: false,
                    })
                }
                Err(refusal) => Err(refusal),
            },
        };
        // Its caller may have stopped waiting: what it sent stands all the same.
        let _ = answer.send(answered);
    }
}
