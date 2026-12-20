//! The journal: each transaction the writer applied, one JSON line each, in order, and on disk
//! before the writer answers (tetera2's ADR-0002: a command is journaled). Replaying it rebuilds
//! the document.

use std::collections::VecDeque;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Seek, SeekFrom, Write};
use std::mem;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};

use crate::recent::{Recent, WINDOW};
use crate::retained::{self, RETAINED, Retained};
use crate::transaction::{Edit, JobStep, Refusal, Transaction};
use crate::{Change, Snapshot, Version};

/// Windows' `FILE_SHARE_READ`: while the journal is open, another process may read it, but not
/// write it, rename it or delete it. So two cores can't append to one journal.
const SHARE_READ: u32 = 0x1;

/// Windows' `ERROR_SHARING_VIOLATION`: another process has the file open.
const SHARING_VIOLATION: i32 = 32;

/// Why a job that was running when the core stopped failed: nothing runs it once the document
/// is opened again ([`Replay::stopped`]).
pub const STOPPED: &str = "the core stopped before the job finished";

/// A line of the journal, as the writer writes it: a transaction it applied, and the version
/// that made.
#[derive(Serialize)]
struct Written<'a> {
    version: Version,
    session: &'a str,
    command: &'a str,
    base: Version,
    edits: &'a [Edit],
    #[serde(skip_serializing_if = "Option::is_none")]
    job: Option<&'a JobStep>,
}

/// A line of the journal, as replay reads it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    version: Version,
    session: String,
    command: String,
    base: Version,
    edits: Vec<Edit>,
    /// Absent from a line that's no job's, as from every line before C2.7.
    #[serde(default)]
    job: Option<JobStep>,
}

/// What replaying a journal found ([`crate::Document::open`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Replay {
    /// The journal's whole lines replayed: each a command, or a job's finish.
    pub commands: u64,
    /// The length in bytes of a torn last line, if the journal had one: what a stop in the
    /// middle of writing a line leaves. Its command was never acknowledged, so it's dropped,
    /// and the journal is cut back to the end of the line before it.
    pub torn: Option<u64>,
    /// The jobs that were running when the core stopped. Nothing runs them now, so each failed
    /// as the journal was replayed ([`STOPPED`]): its failure is the journal's next line, and
    /// the document's next version.
    pub stopped: usize,
}

/// Why a journal couldn't be opened. Then nothing is replayed, and no document is started.
#[derive(Debug)]
pub enum JournalError {
    /// It couldn't be read or written, or it's open in another process.
    Io(io::Error),
    /// A line is damaged: it isn't a transaction, or the document refuses it where it is, or it
    /// doesn't make the version it says. Only a torn last line is let pass, as [`Replay::torn`].
    Damaged {
        /// Its number, from 1.
        line: u64,
        /// What's wrong with it.
        reason: String,
    },
}

impl fmt::Display for JournalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JournalError::Io(error) if error.raw_os_error() == Some(SHARING_VIOLATION) => write!(
                f,
                "another process has it open, such as a core on the same data root: {error}"
            ),
            JournalError::Io(error) => write!(f, "{error}"),
            JournalError::Damaged { line, reason } => write!(f, "line {line} is damaged: {reason}"),
        }
    }
}

impl std::error::Error for JournalError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            JournalError::Io(error) => Some(error),
            JournalError::Damaged { .. } => None,
        }
    }
}

/// What replaying a journal made: the document at its last line, the window of the commands
/// applied last, and the changes retained, as the writer had them.
pub(crate) struct Replayed {
    pub(crate) snapshot: Snapshot,
    pub(crate) recent: Recent,
    pub(crate) retained: Retained,
    pub(crate) report: Replay,
    /// The lines of the stopped jobs' failures, to append.
    failures: Vec<Vec<u8>>,
}

/// The journal, open for this process alone, at its end.
#[derive(Debug)]
pub(crate) struct Journal {
    state: State,
    path: PathBuf,
}

#[derive(Debug)]
enum State {
    /// Lines can be appended to it.
    Open(File),
    /// A write failed, or didn't finish: why. What's on disk after it isn't known, so nothing
    /// more is written.
    Failed(String),
}

impl Journal {
    /// The journal at `path`, made if it isn't there, replayed. A torn last line is cut off,
    /// and the stopped jobs' failures appended.
    pub(crate) fn open(path: &Path) -> Result<(Journal, Replayed), JournalError> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .share_mode(SHARE_READ)
            .open(path)
            .map_err(JournalError::Io)?;
        let (replayed, whole) = replay(&file)?;
        if replayed.report.torn.is_some() {
            file.set_len(whole).map_err(JournalError::Io)?;
            file.sync_data().map_err(JournalError::Io)?;
        }
        file.seek(SeekFrom::Start(whole))
            .map_err(JournalError::Io)?;
        // After the replayed lines, and where the writer's lines go next.
        if !replayed.failures.is_empty() {
            file.write_all(&replayed.failures.concat())
                .and_then(|()| file.sync_data())
                .map_err(JournalError::Io)?;
        }
        Ok((Journal::new(file, path), replayed))
    }

    /// The journal in `file`, at `path`, appended to at the file's position.
    pub(crate) fn new(file: File, path: &Path) -> Journal {
        Journal {
            state: State::Open(file),
            path: path.to_owned(),
        }
    }

    /// Appends the line of `transaction`, which made `version`, and waits until it's on disk:
    /// written, then flushed through Windows' caches, on a thread for blocking work rather than
    /// the runtime's. Once a write fails, every later line is refused too.
    pub(crate) async fn append(
        &mut self,
        transaction: &Transaction,
        version: Version,
    ) -> Result<(), Refusal> {
        let line = line_of(transaction, version).map_err(|e| Refusal::Journal {
            reason: format!("can't write its line: {e}"),
        })?;
        let interrupted = State::Failed("a write didn't finish".into());
        let mut file = match mem::replace(&mut self.state, interrupted) {
            State::Open(file) => file,
            State::Failed(reason) => {
                self.state = State::Failed(reason.clone());
                return Err(Refusal::Journal { reason });
            }
        };
        let done = tokio::task::spawn_blocking(move || {
            let written = file.write_all(&line).and_then(|()| file.sync_data());
            (file, written)
        })
        .await;
        let failure = match done {
            Ok((file, Ok(()))) => {
                self.state = State::Open(file);
                return Ok(());
            }
            Ok((_, Err(error))) => error.to_string(),
            Err(error) => format!("the write didn't finish: {error}"),
        };
        let reason = format!("{}: {failure}", self.path.display());
        self.state = State::Failed(reason.clone());
        Err(Refusal::Journal { reason })
    }
}

/// The line of `transaction`, which made `version`, with its newline.
fn line_of(transaction: &Transaction, version: Version) -> serde_json::Result<Vec<u8>> {
    let written = Written {
        version,
        session: &transaction.session,
        command: &transaction.command,
        base: transaction.base,
        edits: &transaction.edits,
        job: transaction.job.as_ref(),
    };
    let mut line = serde_json::to_vec(&written)?;
    line.push(b'\n');
    Ok(line)
}

/// Replays the journal in `file`, from its start: what it made, and the length of its whole
/// lines, before any torn one.
///
/// Each line is a transaction, applied in order to the snapshot the lines before it made, and
/// remembered in the window as the writer remembered it; the last changes are retained. A torn
/// last line is reported: one
/// without its newline, or one that isn't JSON, as a stop mid-write leaves. Any other bad line
/// is damage, and nothing is replayed. Then each job still running fails ([`STOPPED`]).
fn replay(file: &File) -> Result<(Replayed, u64), JournalError> {
    let mut reader = BufReader::new(file);
    let mut snapshot = Snapshot::empty();
    let mut recent = Recent::new(WINDOW);
    // The last changes, made into JSON only at the end: the others aren't retained.
    let mut latest: VecDeque<Arc<Change>> = VecDeque::with_capacity(RETAINED + 1);
    let (mut commands, mut whole, mut torn) = (0, 0, None);
    let mut line = vec![];
    loop {
        line.clear();
        let length = reader
            .read_until(b'\n', &mut line)
            .map_err(JournalError::Io)?;
        if length == 0 {
            break;
        }
        let last = reader.fill_buf().map_err(JournalError::Io)?.is_empty();
        let damaged = |reason: String| JournalError::Damaged {
            line: commands + 1,
            reason,
        };
        let Some(text) = line.strip_suffix(b"\n") else {
            torn = Some(length as u64);
            break;
        };
        let read: Read = match serde_json::from_slice(text) {
            Ok(read) => read,
            // A stop mid-write can also leave a last line that ends but isn't JSON, when its
            // sectors reached the disk out of order. JSON that isn't a line is damage, even last:
            // a newer core's line, say, which this one mustn't cut off. So the line is read again
            // as any JSON at all: serde_json's errors can't tell the two apart, as it calls a
            // value of the wrong shape a syntax error too. It reads any depth without recursing.
            Err(_) if last && serde_json::from_slice::<IgnoredAny>(text).is_err() => {
                torn = Some(length as u64);
                break;
            }
            Err(error) => return Err(damaged(error.to_string())),
        };
        let transaction = Transaction {
            session: read.session,
            command: read.command,
            base: read.base,
            edits: read.edits,
            job: read.job,
        };
        // Without the writer's copy of each version: no one reads them.
        let (next, change) = snapshot
            .into_after(&transaction)
            .map_err(|refusal| damaged(format!("the document refuses it: {refusal}")))?;
        if next.version() != read.version {
            return Err(damaged(format!(
                "it makes version {}, where it says {}",
                next.version(),
                read.version
            )));
        }
        snapshot = next;
        let change = Arc::new(change);
        latest.push_back(Arc::clone(&change));
        if latest.len() > RETAINED {
            latest.pop_front();
        }
        if transaction.is_command() {
            recent.remember(transaction, change);
        }
        commands += 1;
        whole += length as u64;
    }
    let mut failures = vec![];
    let stopped: Vec<_> = snapshot.jobs().map(|(id, r)| (id, r.clone())).collect();
    for (id, running) in stopped {
        let failed = Transaction {
            session: running.session,
            command: running.command,
            base: running.started,
            edits: vec![],
            job: Some(JobStep::Fail {
                id,
                reason: STOPPED.into(),
            }),
        };
        // Refused only past the last version, when the document can apply nothing more.
        let Ok((next, change)) = snapshot.after(&failed) else {
            break;
        };
        failures.push(line_of(&failed, next.version()).map_err(|e| JournalError::Io(e.into()))?);
        snapshot = next;
        latest.push_back(Arc::new(change));
        if latest.len() > RETAINED {
            latest.pop_front();
        }
    }
    let mut retained = Retained::new();
    for change in &latest {
        retained.push(change.version, retained::json(change));
    }
    let report = Replay {
        commands,
        torn,
        stopped: failures.len(),
    };
    let replayed = Replayed {
        snapshot,
        recent,
        retained,
        report,
        failures,
    };
    Ok((replayed, whole))
}
