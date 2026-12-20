//! The journal: each transaction applied is on disk before it's answered, and replaying it
//! rebuilds the document as it was, after any stop. A torn last line is reported, not replayed.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use tetera2_document::{
    Applied, Data, Document, Edit, EntityId, Handle, IDENTITY, JournalError, Material, Refusal,
    Replay, STOPPED, Snapshot, Transaction, Transform, Version,
};
use tokio::runtime::Runtime;

/// A folder of the test's own, removed at its end.
struct Folder(PathBuf);

impl Folder {
    fn new(test: &str) -> Folder {
        let folder = std::env::temp_dir().join(format!(
            "tetera2-document-journal-{test}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        Folder(folder)
    }

    fn journal(&self) -> PathBuf {
        self.0.join("journal.jsonl")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A runtime for one run of a document. Dropping it stops the writer, as a stop of the core does,
/// and closes the journal: the runtime waits for a write in progress to end.
fn runtime() -> Runtime {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
}

/// Opens the document in `journal`, applies `transactions` in order, and stops it: their
/// answers, the snapshot it ended at, and what the replay found when it opened.
fn run(
    journal: &Path,
    transactions: &[Transaction],
) -> (Vec<Result<Applied, Refusal>>, Arc<Snapshot>, Replay) {
    runtime().block_on(async {
        let (document, replay) = Document::open(journal).unwrap();
        let mut answers = vec![];
        for transaction in transactions {
            answers.push(document.apply(transaction.clone()).await);
        }
        (answers, document.snapshot(), replay)
    })
}

/// The document in `journal`, opened and stopped at once: the snapshot replayed, and what the
/// replay found.
fn replayed(journal: &Path) -> Result<(Arc<Snapshot>, Replay), JournalError> {
    runtime().block_on(async {
        let (document, replay) = Document::open(journal)?;
        Ok((document.snapshot(), replay))
    })
}

fn transaction(command: &str, base: u64, edits: Vec<Edit>) -> Transaction {
    Transaction {
        session: "s1".into(),
        command: command.into(),
        base: Version::new(base).unwrap(),
        edits,
        job: None,
    }
}

fn add(kind: &str, transform: Transform) -> Edit {
    Edit::Add {
        kind: kind.into(),
        transform,
        material: Material {
            color: [0.5; 3],
            opacity: 1.0,
        },
        data: Data::new(),
    }
}

fn at(x: f64) -> Transform {
    let mut transform = IDENTITY;
    transform[12] = x;
    transform
}

fn id(id: u64) -> EntityId {
    EntityId::new(id).unwrap()
}

/// Five commands, one of each edit, each based on the version before it.
fn five() -> Vec<Transaction> {
    vec![
        transaction("k1", 0, vec![add("mesh", IDENTITY), add("points", at(2.0))]),
        transaction(
            "k2",
            1,
            vec![Edit::SetTransform {
                id: id(1),
                transform: at(-3.25),
            }],
        ),
        transaction(
            "k3",
            2,
            vec![Edit::SetMaterial {
                id: id(2),
                material: Material {
                    color: [1.0, 0.0, 0.25],
                    opacity: 0.5,
                },
            }],
        ),
        transaction(
            "k4",
            3,
            vec![Edit::SetData {
                id: id(1),
                data: Data::from([("mesh".into(), Handle::from_bytes([7; 32]))]),
            }],
        ),
        transaction(
            "k5",
            4,
            vec![Edit::Remove { id: id(2) }, add("volume", at(1.0))],
        ),
    ]
}

/// The journal's lines, as JSON.
fn lines(journal: &Path) -> Vec<Value> {
    let text = fs::read_to_string(journal).unwrap();
    assert!(text.is_empty() || text.ends_with('\n'), "{text:?}");
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn a_document_opened_again_is_as_it_was() {
    let folder = Folder::new("again");
    let journal = folder.journal();
    let transactions = five();
    let (answers, kept, opened) = run(&journal, &transactions);
    assert_eq!(
        opened,
        Replay {
            commands: 0,
            torn: None,
            stopped: 0
        },
        "a new journal"
    );
    assert!(answers.iter().all(Result::is_ok), "{answers:?}");
    assert_eq!(kept.version().get(), 5);

    let (snapshot, replay) = replayed(&journal).unwrap();
    assert_eq!(
        replay,
        Replay {
            commands: 5,
            torn: None,
            stopped: 0
        }
    );
    assert_eq!(*snapshot, *kept);
    assert_eq!(snapshot.digest(), kept.digest());

    // It goes on from there: the next version, and the next id.
    let next = transaction("k6", 5, vec![add("mesh", IDENTITY)]);
    let (answers, _, _) = run(&journal, &[next]);
    let applied = answers[0].as_ref().unwrap();
    assert_eq!(applied.version().get(), 6);
    assert_eq!(applied.added().collect::<Vec<_>>(), [id(4)]);
}

#[test]
fn each_version_replayed_has_the_digest_it_had() {
    let folder = Folder::new("digests");
    let journal = folder.journal();
    let transactions = five();
    // The digest of each version as the writer published it, one run for each command.
    let mut digests = vec![];
    for transaction in &transactions {
        let (_, snapshot, _) = run(&journal, std::slice::from_ref(transaction));
        digests.push(snapshot.digest());
    }
    // Each first n lines, replayed alone, make version n.
    let text = fs::read(&journal).unwrap();
    let ends: Vec<usize> = text
        .iter()
        .enumerate()
        .filter(|(_, byte)| **byte == b'\n')
        .map(|(at, _)| at + 1)
        .collect();
    assert_eq!(ends.len(), digests.len());
    for (n, end) in ends.iter().enumerate() {
        let part = Folder::new(&format!("digests-{n}"));
        fs::write(part.journal(), &text[..*end]).unwrap();
        let (snapshot, _) = replayed(&part.journal()).unwrap();
        assert_eq!(snapshot.version().get(), n as u64 + 1);
        assert_eq!(snapshot.digest(), digests[n], "version {}", n + 1);
    }
}

#[test]
fn every_number_comes_back_as_it_was_written() {
    let folder = Folder::new("numbers");
    let journal = folder.journal();
    // Without serde_json's float_roundtrip, the first comes back a bit off, as one number in ten
    // between -1000 and 1000 does.
    let mut numbers = vec![
        180.17933438838418,
        -0.0,
        5e-324,
        f64::MIN_POSITIVE,
        f64::MAX,
        -f64::MAX,
        0.1,
        1.0 / 3.0,
    ];
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    while numbers.len() < 16 * 8 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let number = f64::from_bits(state);
        if number.is_finite() {
            numbers.push(number);
        }
    }
    let transforms: Vec<Transform> = numbers
        .chunks(16)
        .map(|chunk| chunk.try_into().unwrap())
        .collect();
    let edits = transforms.iter().map(|t| add("mesh", *t)).collect();
    let (answers, kept, _) = run(&journal, &[transaction("k1", 0, edits)]);
    assert!(answers[0].is_ok(), "{answers:?}");

    let (snapshot, _) = replayed(&journal).unwrap();
    for (entity, transform) in snapshot.entities().zip(&transforms) {
        let bits = |t: &Transform| t.map(f64::to_bits);
        assert_eq!(
            bits(&entity.transform),
            bits(transform),
            "entity {}",
            entity.id
        );
    }
    assert_eq!(snapshot.digest(), kept.digest());
}

#[test]
fn a_commands_line_is_on_disk_when_its_answered() {
    let folder = Folder::new("on-disk");
    let journal = folder.journal();
    runtime().block_on(async {
        let (document, _) = Document::open(&journal).unwrap();
        for (n, transaction) in five().into_iter().enumerate() {
            let sent = transaction.clone();
            let applied = document.apply(transaction).await.unwrap();
            // Read beside the writer, which lets others read its journal.
            let lines = lines(&journal);
            assert_eq!(lines.len(), n + 1);
            let line = &lines[n];
            assert_eq!(line["version"], applied.version().get());
            assert_eq!(line["session"], "s1");
            assert_eq!(line["command"], sent.command);
            assert_eq!(line["base"], sent.base.get());
            assert_eq!(line["edits"].as_array().unwrap().len(), sent.edits.len());
        }
    });
    let first = &lines(&journal)[0];
    assert_eq!(first["edits"][0]["add"]["kind"], "mesh");
    assert_eq!(first["edits"][0]["add"]["material"]["opacity"], 1.0);
}

#[test]
fn a_command_refused_or_repeated_writes_no_line() {
    let folder = Folder::new("no-line");
    let journal = folder.journal();
    let first = transaction("k1", 0, vec![add("mesh", IDENTITY)]);
    let (answers, _, _) = run(
        &journal,
        &[
            first.clone(),
            first,
            transaction("k1", 0, vec![add("points", IDENTITY)]),
            transaction("k2", 1, vec![]),
            transaction("k3", 1, vec![Edit::Remove { id: id(99) }]),
        ],
    );
    assert!(answers[1].as_ref().unwrap().repeat);
    let refusals: Vec<&Refusal> = answers[2..]
        .iter()
        .map(|a| a.as_ref().unwrap_err())
        .collect();
    assert!(
        matches!(refusals[0], Refusal::Reused { .. }),
        "{refusals:?}"
    );
    assert_eq!(refusals[1], &Refusal::Empty);
    assert!(
        matches!(refusals[2], Refusal::NoSuchEntity { .. }),
        "{refusals:?}"
    );
    assert_eq!(lines(&journal).len(), 1);
}

#[test]
fn a_command_sent_again_after_a_restart_is_answered_as_it_was() {
    let folder = Folder::new("restart");
    let journal = folder.journal();
    let first = transaction("k1", 0, vec![add("mesh", IDENTITY)]);
    let (answers, _, _) = run(&journal, std::slice::from_ref(&first));
    let applied = answers[0].as_ref().unwrap();

    let other = transaction("k1", 0, vec![add("points", IDENTITY)]);
    let next = transaction("k2", 1, vec![add("mesh", IDENTITY)]);
    let (again, snapshot, _) = run(&journal, &[first, other, next]);
    let repeat = again[0].as_ref().unwrap();
    assert!(repeat.repeat);
    assert_eq!(repeat.change, applied.change);
    assert_eq!(
        again[1],
        Err(Refusal::Reused {
            version: Version::new(1).unwrap()
        })
    );
    assert_eq!(again[2].as_ref().unwrap().version().get(), 2);
    assert_eq!(snapshot.version().get(), 2);
}

#[test]
fn a_job_running_when_the_core_stopped_fails_as_its_journal_is_replayed() {
    let folder = Folder::new("stopped");
    let journal = folder.journal();
    let start = transaction("k1", 0, vec![]);
    let started = runtime().block_on(async {
        let (document, _) = Document::open(&journal).unwrap();
        // Work that never ends: the core stops first.
        let work = std::future::pending();
        document
            .run_job(start.clone(), json!("work"), work)
            .await
            .unwrap()
    });

    // Opened again, the job fails at once, as the journal's next line, and the next command's
    // line comes after it.
    let next = transaction("k2", 2, vec![add("mesh", IDENTITY)]);
    let (answers, snapshot, replay) = run(&journal, &[next]);
    let report = Replay {
        commands: 1,
        torn: None,
        stopped: 1,
    };
    assert_eq!(replay, report);
    assert_eq!(answers[0].as_ref().unwrap().version().get(), 3);
    assert_eq!((snapshot.len(), snapshot.jobs().len()), (1, 0));
    let failure = json!({"version": 2, "session": "s1", "command": "k1", "base": 1, "edits": [],
        "job": {"fail": {"id": 1, "reason": STOPPED}}});
    let lines = lines(&journal);
    assert_eq!(lines.len(), 3, "{lines:#?}");
    let asked = json!({"start": "work"});
    assert_eq!((&lines[0]["job"], &lines[1]), (&asked, &failure));
    assert_eq!(
        (&lines[2]["command"], &lines[2]["version"]),
        (&json!("k2"), &json!(3))
    );

    // Opened again, it replays the failure, and fails nothing more. The command sent again is
    // answered with the job's start, and its work isn't run again.
    let again = runtime().block_on(async {
        let (document, replay) = Document::open(&journal).unwrap();
        let work = std::future::pending();
        let answer = document.run_job(start, json!("work"), work).await.unwrap();
        (replay, answer, document.snapshot())
    });
    let report = Replay {
        commands: 3,
        torn: None,
        stopped: 0,
    };
    assert_eq!(
        (again.0, again.1.change, again.1.repeat),
        (report, started.change, true)
    );
    assert_eq!(
        (again.2.version(), again.2.digest()),
        (snapshot.version(), snapshot.digest())
    );
}

#[test]
fn a_torn_last_line_is_reported_cut_off_and_never_replayed() {
    // What a stop mid-write leaves: part of a line, or a line whose sectors reached the disk out
    // of order, so that it ends but isn't JSON.
    let partly = b"{\"version\":4,\"session\":\"s1\",\"comm".to_vec();
    let mut unordered = b"{\"version\":4,\"session\":\"s1\",".to_vec();
    unordered.extend([0; 40]);
    unordered.extend(b"]}\n");
    for (case, torn) in [("partly", partly), ("unordered", unordered)] {
        let folder = Folder::new(&format!("torn-{case}"));
        let journal = folder.journal();
        let (_, kept, _) = run(&journal, &five()[..3]);
        let whole = fs::metadata(&journal).unwrap().len();
        let mut file = OpenOptions::new().append(true).open(&journal).unwrap();
        file.write_all(&torn).unwrap();
        drop(file);

        let (snapshot, replay) = replayed(&journal).unwrap();
        let length = torn.len() as u64;
        assert_eq!(
            replay,
            Replay {
                commands: 3,
                torn: Some(length),
                stopped: 0
            },
            "{case}"
        );
        assert_eq!(snapshot.digest(), kept.digest(), "{case}");
        assert_eq!(
            fs::metadata(&journal).unwrap().len(),
            whole,
            "{case}: cut off"
        );

        // The next line follows the last whole one.
        let (answers, _, replay) = run(&journal, &five()[3..4]);
        assert_eq!(replay.torn, None, "{case}");
        assert_eq!(answers[0].as_ref().unwrap().version().get(), 4, "{case}");
        let (snapshot, replay) = replayed(&journal).unwrap();
        assert_eq!(
            replay,
            Replay {
                commands: 4,
                torn: None,
                stopped: 0
            },
            "{case}"
        );
        assert_eq!(snapshot.version().get(), 4, "{case}");
    }
}

#[test]
fn a_damaged_line_refuses_the_journal_and_changes_nothing() {
    let folder = Folder::new("damaged");
    let journal = folder.journal();
    run(&journal, &five()[..3]);
    let good = fs::read_to_string(&journal).unwrap();
    let lines: Vec<&str> = good.lines().collect();
    let with = |line: usize, text: &str| {
        let mut all = lines.clone();
        all[line] = text;
        all.join("\n") + "\n"
    };
    let unknown = lines[2].replacen('{', "{\"newer\":true,", 1);
    let skipped = lines[1].replacen("\"version\":2", "\"version\":3", 1);
    let refused =
        r#"{"version":2,"session":"s1","command":"k9","base":1,"edits":[{"remove":{"id":99}}]}"#;
    // JSON, but not as this core writes an edit: serde_json calls it a syntax error.
    let shape = r#"{"version":3,"session":"s1","command":"k3","base":2,"edits":[["paint",1]]}"#;
    let deep = format!(
        r#"{{"version":3,"session":"s1","command":"k3","base":2,"edits":{}{}}}"#,
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    let cases = [
        (
            "a line that isn't JSON, before the last",
            with(1, "{\"version\":2,"),
            2,
        ),
        (
            "a field it doesn't know, on the last line",
            with(2, &unknown),
            3,
        ),
        (
            "an edit of another shape, on the last line",
            with(2, shape),
            3,
        ),
        (
            "JSON nested 100,000 deep, on the last line",
            with(2, &deep),
            3,
        ),
        ("a line that skips a version", with(1, &skipped), 2),
        ("a line the document refuses", with(1, refused), 2),
    ];
    for (case, text, line) in cases {
        fs::write(&journal, &text).unwrap();
        let error = replayed(&journal).unwrap_err();
        let JournalError::Damaged { line: at, reason } = &error else {
            panic!("{case}: {error:?}");
        };
        assert_eq!(*at, line, "{case}: {reason}");
        assert_eq!(
            fs::read_to_string(&journal).unwrap(),
            text,
            "{case}: unchanged"
        );
    }
}

#[test]
fn the_journal_is_open_to_one_process_at_a_time() {
    let folder = Folder::new("one-process");
    let journal = folder.journal();
    let runtime = runtime();
    runtime.block_on(async {
        let (document, _) = Document::open(&journal).unwrap();
        let first = transaction("k1", 0, vec![add("mesh", IDENTITY)]);
        document.apply(first).await.unwrap();
        let error = Document::open(&journal).unwrap_err();
        assert!(matches!(&error, JournalError::Io(_)), "{error:?}");
        assert!(error.to_string().contains("another process"), "{error}");
        assert_eq!(lines(&journal).len(), 1, "others may read it");
    });
    drop(runtime);
    let (snapshot, _) = replayed(&journal).unwrap();
    assert_eq!(snapshot.version().get(), 1, "once it's stopped");
}
