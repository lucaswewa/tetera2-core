//! The writer, as its callers find it: one version for each transaction it applies, from any
//! number of tasks at once; versions that only go up; and snapshots that never change under
//! their readers.

use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use tetera2_document::{
    Data, Document, Edit, Entity, EntityId, Handle, IDENTITY, Material, Operation, Refusal,
    Transaction,
};

const GREY: Material = Material {
    color: [0.5, 0.5, 0.5],
    opacity: 1.0,
};

fn transaction(session: &str, command: usize, edits: Vec<Edit>) -> Transaction {
    Transaction {
        session: session.into(),
        command: format!("c{command}"),
        edits,
    }
}

fn add() -> Edit {
    Edit::Add {
        kind: "mesh".into(),
        transform: IDENTITY,
        material: GREY,
        data: Data::new(),
    }
}

fn moved(id: EntityId, x: f64) -> Edit {
    let mut transform = IDENTITY;
    transform[12] = x;
    Edit::SetTransform { id, transform }
}

/// The id of the entity that `operations` begin by adding.
fn added(operations: &[Operation]) -> EntityId {
    match operations.first() {
        Some(Operation::EntityAdded { entity }) => entity.id,
        other => panic!("not an entity added: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transactions_from_several_tasks_each_make_one_version() {
    const TASKS: usize = 8;
    const EACH: usize = 25;
    let document = Document::start();
    let tasks: Vec<_> = (0..TASKS)
        .map(|task| {
            let document = document.clone();
            tokio::spawn(async move {
                let session = format!("s{task}");
                let mut versions = vec![];
                for n in 0..EACH {
                    let applied = document.apply(transaction(&session, n, vec![add()])).await;
                    let applied = applied.unwrap();
                    assert_eq!(applied.change.session, session);
                    versions.push(applied.version().get());
                }
                versions
            })
        })
        .collect();
    let mut all = vec![];
    for task in tasks {
        let versions = task.await.unwrap();
        assert!(
            versions.windows(2).all(|pair| pair[0] < pair[1]),
            "each task's in the order it sent them: {versions:?}"
        );
        all.extend(versions);
    }
    all.sort_unstable();
    let total = (TASKS * EACH) as u64;
    assert_eq!(
        all,
        (1..=total).collect::<Vec<_>>(),
        "none twice, none missed"
    );
    let last = document.snapshot();
    assert_eq!(last.version().get(), total);
    let ids: Vec<u64> = last.entities().map(|entity| entity.id.get()).collect();
    assert_eq!(ids, (1..=total).collect::<Vec<_>>(), "each id given once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reader_finds_versions_only_go_up() {
    const LAST: u64 = 200;
    let document = Document::start();
    let reader = {
        let document = document.clone();
        tokio::spawn(async move {
            let mut seen = vec![document.snapshot().version().get()];
            while *seen.last().unwrap() < LAST {
                tokio::task::yield_now().await;
                let version = document.snapshot().version().get();
                let last = *seen.last().unwrap();
                assert!(version >= last, "version {version} after {seen:?}");
                if version > last {
                    seen.push(version);
                }
            }
            seen
        })
    };
    let writers: Vec<_> = (0..4)
        .map(|task| {
            let document = document.clone();
            tokio::spawn(async move {
                for n in 0..(LAST / 4) as usize {
                    let edits = vec![add()];
                    document
                        .apply(transaction(&format!("s{task}"), n, edits))
                        .await
                        .unwrap();
                }
            })
        })
        .collect();
    for writer in writers {
        writer.await.unwrap();
    }
    let seen = reader.await.unwrap();
    assert_eq!(seen.last(), Some(&LAST));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_acknowledged_version_is_already_published() {
    let document = Document::start();
    let tasks: Vec<_> = (0..4)
        .map(|task| {
            let document = document.clone();
            tokio::spawn(async move {
                for n in 0..50 {
                    let edits = vec![add()];
                    let applied = document.apply(transaction("s1", task * 100 + n, edits));
                    let applied = applied.await.unwrap();
                    let now = document.snapshot();
                    assert!(
                        now.version() >= applied.version(),
                        "{now:?} before {applied:?}"
                    );
                    assert_eq!(applied.snapshot.version(), applied.version());
                }
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }
}

#[tokio::test]
async fn a_readers_snapshot_never_changes_under_it() {
    let document = Document::start();
    let first = document
        .apply(transaction("s1", 0, vec![add(), add()]))
        .await
        .unwrap();
    let id = added(&first.change.operations);
    let held = document.snapshot();
    let read: Vec<Entity> = held.entities().map(|entity| (**entity).clone()).collect();

    let handle = Handle::from_bytes([1; 32]);
    for n in 1..=20 {
        let edits = vec![
            moved(id, n as f64),
            Edit::SetMaterial {
                id,
                material: Material {
                    opacity: 0.5,
                    ..GREY
                },
            },
            Edit::SetData {
                id,
                data: Data::from([("mesh".into(), handle)]),
            },
        ];
        document.apply(transaction("s2", n, edits)).await.unwrap();
    }
    let edits = vec![Edit::Remove { id }];
    document.apply(transaction("s2", 21, edits)).await.unwrap();

    assert_eq!(held.version(), first.version());
    let still: Vec<Entity> = held.entities().map(|entity| (**entity).clone()).collect();
    assert_eq!(still, read, "the held snapshot is as it was read");
    assert!(document.snapshot().entity(id).is_none(), "removed since");
}

#[tokio::test]
async fn a_refused_transaction_makes_no_version() {
    let document = Document::start();
    let first = document
        .apply(transaction("s1", 0, vec![add()]))
        .await
        .unwrap();
    let id = added(&first.change.operations);
    let before = document.snapshot();
    let absent = EntityId::new(99).unwrap();
    let edits = vec![moved(id, 1.0), Edit::Remove { id: absent }];
    let refused = document.apply(transaction("s1", 1, edits)).await;
    assert_eq!(
        refused.unwrap_err(),
        Refusal::NoSuchEntity {
            edit: 1,
            id: absent
        }
    );
    assert!(
        Arc::ptr_eq(&before, &document.snapshot()),
        "nothing published"
    );
    let next = document.apply(transaction("s1", 2, vec![add()])).await;
    assert_eq!(next.unwrap().version().get(), 2, "no version was used");
}

#[tokio::test]
async fn a_transaction_sent_is_applied_when_its_caller_stops_waiting() {
    let document = Document::start();
    let mut applying = Box::pin(document.apply(transaction("s1", 0, vec![add()])));
    // One poll sends it, as the queue has room; the writer, on this thread, hasn't answered.
    let mut context = Context::from_waker(Waker::noop());
    assert!(matches!(
        applying.as_mut().poll(&mut context),
        Poll::Pending
    ));
    drop(applying);
    // The writer runs once this task yields: a bound on the yields, not a time.
    for _ in 0..1_000 {
        if document.snapshot().version().get() > 0 {
            break;
        }
        tokio::task::yield_now().await;
    }
    let applied = document.snapshot();
    assert_eq!(applied.version().get(), 1, "applied all the same");
    assert_eq!(applied.len(), 1);
}

#[test]
fn once_its_runtime_has_stopped_the_writer_refuses() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let document = runtime.block_on(async { Document::start() });
    drop(runtime);
    let other = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let refused = other.block_on(document.apply(transaction("s1", 0, vec![add()])));
    assert_eq!(refused.unwrap_err(), Refusal::Stopped);
    assert_eq!(document.snapshot().version().get(), 0, "still readable");
}
