//! The writer: one task, which applies transactions in the order they come, and the handle to it.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot, watch};

use crate::journal::{Journal, JournalError, Replay};
use crate::recent::{Recent, Seen, WINDOW};
use crate::retained::{self, Batch, Retained};
use crate::transaction::{Applied, Edit, JobStep, Refusal, Transaction};
use crate::{Change, Snapshot, Version};

/// How many transactions may wait for the writer. Past it, [`Document::apply`] waits for room,
/// and [`Document::try_apply`] refuses with [`Refusal::Busy`].
pub const QUEUE: usize = 256;

/// The document: a handle to its writer, and to what it published last.
///
/// Clones are handles to the same document, for each task that reads or writes. The writer stops
/// once every handle is gone, after it has applied what was sent.
#[derive(Debug, Clone)]
pub struct Document {
    requests: mpsc::Sender<Request>,
    published: watch::Receiver<Published>,
}

/// What the writer publishes after each transaction: the snapshot of the latest version, and the
/// changes retained up to it. One value, so that a reader finds the two at one version.
#[derive(Debug)]
struct Published {
    snapshot: Arc<Snapshot>,
    retained: Retained,
}

/// A reader of the document as it changes, for a client that follows it.
///
/// Each follower waits on its own: [`Follower::changed`] waits for a transaction applied after
/// what it last read. It doesn't keep the writer running.
#[derive(Debug, Clone)]
pub struct Follower {
    published: watch::Receiver<Published>,
}

/// A transaction for the writer, and where to answer.
#[derive(Debug)]
struct Request {
    transaction: Transaction,
    answer: oneshot::Sender<Result<Applied, Refusal>>,
}

impl Document {
    /// A new document, empty at version 0, kept in memory alone, and its writer, a task on the
    /// current Tokio runtime. Nothing of it is kept once it stops.
    ///
    /// # Panics
    ///
    /// Outside a Tokio runtime, as `tokio::spawn` does.
    pub fn start() -> Document {
        Document::spawn(
            Snapshot::empty(),
            Recent::new(WINDOW),
            Retained::new(),
            None,
        )
    }

    /// The document kept in the journal at `path`, made if it isn't there, and its writer, a
    /// task on the current Tokio runtime.
    ///
    /// - **The journal is replayed first,** on the calling thread, before this returns: each
    ///   line applied in order, to make the version it says, and remembered in the window
    ///   ([`WINDOW`]). So a command sent again after a restart is still answered as it was, and
    ///   the last changes are retained ([`RETAINED`](crate::RETAINED)) for the clients that
    ///   resume.
    /// - **A torn last line,** which a stop mid-write leaves, is reported ([`Replay::torn`]) and
    ///   cut off: its command was never acknowledged. Any other bad line refuses the whole
    ///   journal ([`JournalError::Damaged`]).
    /// - **Then each transaction applied is on disk before it's answered:** its line written and
    ///   flushed, then its snapshot published, then the answer sent. If the journal can't be
    ///   written, the writer applies nothing more ([`Refusal::Journal`]).
    /// - **The journal is this process's alone** while the document is open: another may read
    ///   it, but not open it to write.
    ///
    /// # Panics
    ///
    /// Outside a Tokio runtime, as `tokio::spawn` does.
    pub fn open(path: &Path) -> Result<(Document, Replay), JournalError> {
        let (journal, replayed) = Journal::open(path)?;
        let document = Document::spawn(
            replayed.snapshot,
            replayed.recent,
            replayed.retained,
            Some(journal),
        );
        Ok((document, replayed.report))
    }

    /// The document at `snapshot`, with the window `recent` and the changes `retained`, and its
    /// writer, which keeps what it applies in `journal`, if there is one.
    fn spawn(
        snapshot: Snapshot,
        recent: Recent,
        retained: Retained,
        journal: Option<Journal>,
    ) -> Document {
        let (requests, queued) = mpsc::channel(QUEUE);
        let latest = Arc::new(snapshot);
        let (publish, published) = watch::channel(Published {
            snapshot: Arc::clone(&latest),
            retained,
        });
        let writer = Writer {
            latest,
            recent,
            journal,
            publish,
        };
        tokio::spawn(write(queued, writer));
        Document {
            requests,
            published,
        }
    }

    /// The snapshot of the latest version.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        Arc::clone(&self.published.borrow().snapshot)
    }

    /// A follower of the document, which has read nothing yet.
    pub fn follow(&self) -> Follower {
        Follower {
            published: self.published.clone(),
        }
    }

    /// Applies `transaction` after those sent before it: its change, or why it was refused.
    ///
    /// - **When it answers,** the snapshot it made is published: [`Document::snapshot`] gives it,
    ///   or a later one. A document with a journal has written its line to disk before that
    ///   ([`Document::open`]).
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

    /// Starts the job that `transaction`, a command, asks for, and runs `work` until it's done:
    /// at once, the start's acknowledgement, whose [`Applied::job`] names the job.
    ///
    /// - **Its start** is the command's transaction, as [`JobStep::Start`] with what the command
    ///   asks of it, `asked`, sent as [`Document::try_apply`] sends it. Its change names the job, running, for every client
    ///   that follows the document.
    /// - **Its finish** is a transaction of its own, once `work` ends, under the command's
    ///   names: the edits `work` gives, as [`JobStep::Complete`], or why it failed, as
    ///   [`JobStep::Fail`], which changes nothing. Edits that the document refuses fail it, and
    ///   so does a panic. The finish waits for room in the queue rather than being refused.
    /// - **Sent again,** while the writer remembers it, the command is answered as it was the
    ///   first time, and `work` isn't run again.
    /// - **If the core stops** before the job finishes, it fails when the document is opened
    ///   again ([`STOPPED`](crate::STOPPED)).
    pub async fn run_job<W>(
        &self,
        mut transaction: Transaction,
        asked: serde_json::Value,
        work: W,
    ) -> Result<Applied, Refusal>
    where
        W: Future<Output = Result<Vec<Edit>, String>> + Send + 'static,
    {
        transaction.job = Some(JobStep::Start(asked));
        let started = self.try_apply(transaction).await?;
        if !started.repeat {
            let (document, change) = (self.clone(), Arc::clone(&started.change));
            tokio::spawn(async move {
                // In a task of its own, so that a panic fails the job rather than leaving it
                // running.
                let outcome = tokio::spawn(work)
                    .await
                    .unwrap_or_else(|_| Err("the job panicked".into()));
                document.finish(&change, outcome).await;
            });
        }
        Ok(started)
    }

    /// Sends the finish of the job that `started` started, based on its version: `outcome`'s
    /// edits, or its failure. If the document refuses the edits, the job fails with the reason.
    /// A failure is refused only by a writer that has stopped, or whose journal can't be
    /// written: then the job fails when the document is opened again.
    async fn finish(&self, started: &Change, outcome: Result<Vec<Edit>, String>) {
        let id = started.job.as_ref().expect("a job's start names it").id;
        let finish = |edits, job| Transaction {
            session: started.session.clone(),
            command: started.command.clone(),
            base: started.version,
            edits,
            job: Some(job),
        };
        let reason = match outcome {
            Ok(edits) => match self.apply(finish(edits, JobStep::Complete { id })).await {
                Ok(_) => return,
                Err(refusal) => refusal.to_string(),
            },
            Err(reason) => reason,
        };
        let _ = self
            .apply(finish(Vec::new(), JobStep::Fail { id, reason }))
            .await;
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

impl Follower {
    /// The snapshot of the latest version.
    pub fn snapshot(&mut self) -> Arc<Snapshot> {
        Arc::clone(&self.published.borrow_and_update().snapshot)
    }

    /// The changes after `version`, up to the latest, if they're all retained
    /// ([`RETAINED`](crate::RETAINED)): none if `version` is the latest. `None` if some of them
    /// are no longer, or if the document never made `version`.
    pub fn after(&mut self, version: Version) -> Option<Batch> {
        let published = self.published.borrow_and_update();
        published
            .retained
            .after(version, published.snapshot.version())
    }

    /// Whether a client that has the changes up to `version` has fallen behind: some of those
    /// after it are no longer retained, or the document never made `version`.
    pub fn behind(&mut self, version: Version) -> bool {
        let published = self.published.borrow_and_update();
        !published
            .retained
            .has_after(version, published.snapshot.version())
    }

    /// Waits for a transaction applied after the version this follower last read: `false` once
    /// the writer has stopped, as no transaction will come.
    pub async fn changed(&mut self) -> bool {
        self.published.changed().await.is_ok()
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

/// The writer: answers each transaction in the order they come. It's the only code that makes a
/// version.
async fn write(mut queued: mpsc::Receiver<Request>, mut writer: Writer) {
    while let Some(Request {
        transaction,
        answer,
    }) = queued.recv().await
    {
        let answered = writer.answer(transaction).await;
        // Its caller may have stopped waiting: what it sent stands all the same.
        let _ = answer.send(answered);
    }
}

/// What the writer keeps between transactions.
struct Writer {
    latest: Arc<Snapshot>,
    recent: Recent,
    /// Where it keeps each transaction it applies: none for a document in memory alone.
    journal: Option<Journal>,
    publish: watch::Sender<Published>,
}

impl Writer {
    /// Applies `transaction` to the latest snapshot: on disk, then published, then answered.
    ///
    /// It remembers the commands it applied last, by session and id ([`WINDOW`]): one sent
    /// again is answered as it was the first time, and makes no version; an id sent again with
    /// other edits is refused. As it's the only code that applies a transaction, a command sent
    /// twice at once is still applied once: the second waits in the queue behind the first.
    ///
    /// A job's finish is the core's own, under the names of the command that started the job:
    /// the window neither finds it nor remembers it.
    async fn answer(&mut self, transaction: Transaction) -> Result<Applied, Refusal> {
        let command = transaction.is_command();
        match command.then(|| self.recent.find(&transaction)).flatten() {
            Some(Seen::Same(change)) => {
                return Ok(Applied {
                    change,
                    repeat: true,
                });
            }
            Some(Seen::Other(version)) => return Err(Refusal::Reused { version }),
            None => {}
        }
        let (snapshot, change) = self.latest.after(&transaction)?;
        // On disk before it's published or answered: an acknowledged version is replayed after
        // any stop, and no reader sees a version that might not be.
        if let Some(journal) = &mut self.journal {
            journal.append(&transaction, snapshot.version()).await?;
        }
        self.latest = Arc::new(snapshot);
        let change = Arc::new(change);
        // Before the answer, so that whoever it answers can read the version, and with its
        // change, which those who follow the document are sent.
        let json = retained::json(&change);
        self.publish.send_modify(|published| {
            published.snapshot = Arc::clone(&self.latest);
            published.retained.push(change.version, json);
        });
        if command {
            self.recent.remember(transaction, Arc::clone(&change));
        }
        Ok(Applied {
            change,
            repeat: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::path::PathBuf;

    use super::*;
    use crate::{Data, Edit, IDENTITY, Material, Version};

    /// A folder of the test's own, removed at its end.
    struct Folder(PathBuf);

    impl Folder {
        fn new(test: &str) -> Folder {
            let folder = std::env::temp_dir().join(format!(
                "tetera2-document-test-{test}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).unwrap();
            Folder(folder)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn added(command: &str) -> Transaction {
        Transaction {
            session: "s1".into(),
            command: command.into(),
            base: Version::new(0).unwrap(),
            edits: vec![Edit::Add {
                kind: "mesh".into(),
                transform: IDENTITY,
                material: Material {
                    color: [0.5; 3],
                    opacity: 1.0,
                },
                data: Data::new(),
            }],
            job: None,
        }
    }

    #[tokio::test]
    async fn a_journal_that_cant_be_written_stops_the_writer_and_publishes_nothing() {
        let folder = Folder::new("unwritable");
        let path = folder.0.join("journal.jsonl");
        std::fs::write(&path, b"").unwrap();
        // Opened to read alone, the file refuses each write.
        let file = File::open(&path).unwrap();
        // A command applied before, as a replay leaves it: its line is on disk.
        let before = added("k1");
        let (snapshot, change) = Snapshot::empty().after(&before).unwrap();
        let mut recent = Recent::new(WINDOW);
        recent.remember(before.clone(), Arc::new(change));
        let journal = Journal::new(file, &path);
        let document = Document::spawn(snapshot, recent, Retained::new(), Some(journal));

        let refused = document.apply(added("k2")).await.unwrap_err();
        let Refusal::Journal { reason } = &refused else {
            panic!("{refused:?}");
        };
        assert!(reason.contains("journal.jsonl"), "{reason}");
        assert_eq!(document.snapshot().version().get(), 1, "nothing published");

        // Nothing more is applied, but what was is still answered.
        let next = document.apply(added("k3")).await;
        assert!(matches!(next, Err(Refusal::Journal { .. })), "{next:?}");
        let again = document.apply(before).await.unwrap();
        assert!(again.repeat);
        assert_eq!(again.version().get(), 1);
        assert_eq!(std::fs::read(&path).unwrap(), b"", "nothing written");
    }
}
