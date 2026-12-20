//! Jobs, run by the writer: a command's long work, answered at once, whose finish is a change of
//! its own: what the work made, or why it failed.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tetera2_document::{
    Change, Data, Document, Edit, EntityId, Follower, IDENTITY, Job, JobId, JobStatus, Material,
    Refusal, Transaction, Version,
};
use tokio::sync::oneshot;

/// The session `s1`'s command `key`, without edits.
fn command(key: &str) -> Transaction {
    Transaction {
        session: "s1".into(),
        command: key.into(),
        base: Version::new(0).unwrap(),
        edits: vec![],
        job: None,
    }
}

/// What the commands ask of their jobs.
fn asked() -> Value {
    json!({"import": {"file": "cube.ply"}})
}

fn add() -> Edit {
    Edit::Add {
        kind: "mesh".into(),
        transform: IDENTITY,
        material: Material {
            color: [0.5; 3],
            opacity: 1.0,
        },
        data: Data::new(),
    }
}

/// How long a test waits for a change before it fails.
const FAIL_AFTER: Duration = Duration::from_secs(10);

/// The change that made `version`, once the writer has published it.
async fn change(follower: &mut Follower, version: u64) -> Change {
    while follower.snapshot().version().get() < version {
        let changed = tokio::time::timeout(FAIL_AFTER, follower.changed()).await;
        assert!(changed.expect("a change in time"), "the writer stopped");
    }
    let batch = follower.after(Version::new(version - 1).unwrap()).unwrap();
    serde_json::from_str(&batch.changes[0]).unwrap()
}

/// The job `id` as a change shows it.
fn job(id: u64, status: JobStatus, reason: Option<&str>) -> Option<Job> {
    let (id, reason) = (JobId::new(id).unwrap(), reason.map(str::to_owned));
    Some(Job { id, status, reason })
}

fn panics() -> Result<Vec<Edit>, String> {
    panic!("a bug in the job")
}

#[tokio::test]
async fn a_job_is_answered_at_once_and_its_finish_is_a_change_of_its_own() {
    let document = Document::start();
    let mut follower = document.follow();
    let (finish, finished) = oneshot::channel();
    let work = async move { finished.await.unwrap_or_else(|_| Err("dropped".into())) };
    let started = document
        .run_job(command("k1"), asked(), work)
        .await
        .unwrap();
    assert_eq!(started.change.job, job(1, JobStatus::Running, None));
    assert_eq!(started.job(), Some(JobId::new(1).unwrap()));
    assert_eq!(
        document.snapshot().jobs().len(),
        1,
        "it runs until its work ends"
    );

    finish.send(Ok(vec![add()])).unwrap();
    let completed = change(&mut follower, 2).await;
    assert_eq!((&*completed.session, &*completed.command), ("s1", "k1"));
    assert_eq!(completed.job, job(1, JobStatus::Completed, None));
    assert_eq!(completed.operations.len(), 1, "{completed:?}");
    let snapshot = document.snapshot();
    assert_eq!((snapshot.len(), snapshot.jobs().len()), (1, 0));
}

#[tokio::test]
async fn a_job_that_fails_panics_or_makes_edits_refused_changes_nothing_but_says_why() {
    let document = Document::start();
    let mut follower = document.follow();
    let reason = "not a mesh: no PLY header";
    document
        .run_job(command("k1"), asked(), async { Err(reason.to_owned()) })
        .await
        .unwrap();
    let failed = change(&mut follower, 2).await;
    assert_eq!(failed.job, job(1, JobStatus::Error, Some(reason)));

    document
        .run_job(command("k2"), asked(), async { panics() })
        .await
        .unwrap();
    let panicked = change(&mut follower, 4).await;
    assert_eq!(
        panicked.job,
        job(2, JobStatus::Error, Some("the job panicked"))
    );

    let remove = Edit::Remove {
        id: EntityId::new(7).unwrap(),
    };
    let work = async move { Ok(vec![add(), remove]) };
    document
        .run_job(command("k3"), asked(), work)
        .await
        .unwrap();
    let refused = change(&mut follower, 6).await;
    let why = "edit 1 names entity 7, which the document hasn't";
    assert_eq!(refused.job, job(3, JobStatus::Error, Some(why)));
    assert!(refused.operations.is_empty(), "{refused:?}");
    let snapshot = document.snapshot();
    assert_eq!((snapshot.len(), snapshot.jobs().len()), (0, 0));
}

#[tokio::test]
async fn a_job_sent_again_is_answered_as_it_was_and_not_run_again_but_its_key_with_another_is_refused()
 {
    let document = Document::start();
    let mut follower = document.follow();
    let (finish, finished) = oneshot::channel::<()>();
    let work = async move {
        let _ = finished.await;
        Ok(vec![add()])
    };
    let first = document
        .run_job(command("k1"), asked(), work)
        .await
        .unwrap();
    let ran = Arc::new(AtomicBool::new(false));
    let again = || {
        let ran = Arc::clone(&ran);
        document.run_job(command("k1"), asked(), async move {
            ran.store(true, Ordering::SeqCst);
            Ok(vec![])
        })
    };
    let running = again().await.unwrap();
    assert!(running.repeat);
    assert_eq!(running.change, first.change);

    finish.send(()).unwrap();
    change(&mut follower, 2).await;
    let done = again().await.unwrap();
    assert!(done.repeat);
    assert_eq!(done.change, first.change, "still answered with its start");
    assert!(!ran.load(Ordering::SeqCst), "the work sent again never ran");
    assert_eq!(document.snapshot().version().get(), 2);

    // The key sent again with something else asked of its job is another command.
    let other = json!({"import": {"file": "sphere.ply"}});
    let reused = document.run_job(command("k1"), other, async { Ok(vec![]) });
    let version = Version::new(1).unwrap();
    assert_eq!(reused.await.unwrap_err(), Refusal::Reused { version });
}
