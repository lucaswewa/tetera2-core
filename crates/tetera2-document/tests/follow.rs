//! Following the document: each change applied is retained, in the protocol's JSON, for the
//! clients that follow it, the last ones only, and again after a replay.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use tetera2_document::{
    Applied, Change, Data, Document, Edit, IDENTITY, Material, RETAINED, RETAINED_BYTES,
    Transaction, Version,
};

fn version(version: u64) -> Version {
    Version::new(version).unwrap()
}

/// The command `command`, which adds a mesh.
fn add(command: &str) -> Transaction {
    Transaction {
        session: "s1".into(),
        command: command.into(),
        base: version(0),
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

/// Applies the commands `k1` to `k{count}`, each id with `padding` bytes more.
async fn apply(document: &Document, count: u64, padding: usize) -> Vec<Applied> {
    let mut applied = vec![];
    for n in 1..=count {
        let command = format!("k{n}{}", "-".repeat(padding));
        applied.push(document.apply(add(&command)).await.unwrap());
    }
    applied
}

/// What each change in `json` says.
fn changes(json: &[Arc<str>]) -> Vec<Change> {
    json.iter()
        .map(|json| serde_json::from_str(json).unwrap())
        .collect()
}

#[tokio::test]
async fn a_follower_is_woken_by_each_change_and_reads_it_in_the_protocols_json() {
    let document = Document::start();
    let mut follower = document.follow();
    let up_to_date = follower.after(version(0)).unwrap();
    assert_eq!((up_to_date.changes.len(), up_to_date.last), (0, version(0)));

    let applying = tokio::spawn({
        let document = document.clone();
        async move { document.apply(add("k1")).await.unwrap() }
    });
    assert!(follower.changed().await);
    let applied = applying.await.unwrap();
    let batch = follower.after(version(0)).unwrap();
    assert_eq!(batch.last, version(1));
    assert_eq!(changes(&batch.changes), [(*applied.change).clone()]);
    assert_eq!(follower.snapshot().version(), version(1));

    // A repeat makes no version, so nothing is retained for it.
    assert!(document.apply(add("k1")).await.unwrap().repeat);
    assert_eq!(follower.after(version(1)).unwrap().changes.len(), 0);
}

#[tokio::test]
async fn beyond_the_last_changes_retained_a_follower_gets_none() {
    let document = Document::start();
    let count = RETAINED as u64 + 1;
    let applied = apply(&document, count, 0).await;
    let mut follower = document.follow();
    assert_eq!(follower.after(version(0)), None, "the first is forgotten");
    let batch = follower.after(version(1)).unwrap();
    let all: Vec<Change> = applied[1..].iter().map(|a| (*a.change).clone()).collect();
    assert_eq!(changes(&batch.changes), all);
    assert_eq!(batch.last, version(count));
    assert_eq!(
        follower.after(version(count + 1)),
        None,
        "a version to come"
    );
}

#[tokio::test]
async fn past_their_bytes_fewer_changes_are_retained() {
    let document = Document::start();
    // Each change's JSON is a little over 100 KiB: some 80 fit.
    let applied = apply(&document, 100, 100 << 10).await;
    let mut follower = document.follow();
    let (first, batch) = (0..100)
        .find_map(|since| Some((since, follower.after(version(since))?)))
        .unwrap();
    assert!(first > 0, "some are forgotten");
    let bytes: usize = batch.changes.iter().map(|json| json.len()).sum();
    let before = serde_json::to_string(&*applied[first as usize - 1].change).unwrap();
    assert!(bytes <= RETAINED_BYTES, "{bytes}");
    assert!(
        bytes + before.len() > RETAINED_BYTES,
        "{bytes}: one more fits"
    );
    assert_eq!(batch.changes.len() as u64, 100 - first);
}

#[test]
fn a_replay_retains_the_last_changes_again() {
    let folder = std::env::temp_dir().join(format!(
        "tetera2-document-follow-replay-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    let journal: PathBuf = folder.join("journal.jsonl");
    let runtime = || {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
    };

    let count = RETAINED as u64 + 2;
    let applied = runtime().block_on(async {
        let (document, _) = Document::open(&journal).unwrap();
        apply(&document, count, 0).await
    });
    let batch = runtime().block_on(async {
        let (document, _) = Document::open(&journal).unwrap();
        let mut follower = document.follow();
        assert_eq!(
            follower.after(version(1)),
            None,
            "the first two are forgotten"
        );
        follower.after(version(2)).unwrap()
    });
    let all: Vec<Change> = applied[2..].iter().map(|a| (*a.change).clone()).collect();
    assert_eq!(changes(&batch.changes), all);
    let _ = fs::remove_dir_all(&folder);
}

#[tokio::test]
async fn a_follower_is_told_when_the_writer_stops() {
    let document = Document::start();
    let mut follower = document.follow();
    drop(document);
    assert!(!follower.changed().await);
    assert_eq!(follower.snapshot().version(), version(0));
}
