//! Commands as the writer takes them: each applied once, however often it's sent, while the
//! writer remembers it; and refused with `Busy`, unsent, once its queue is full.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use tetera2_document::{
    Applied, Data, Document, Edit, EntityId, IDENTITY, Material, QUEUE, Refusal, Transaction,
    Version, WINDOW,
};

const GREY: Material = Material {
    color: [0.5, 0.5, 0.5],
    opacity: 1.0,
};

/// The session's command `key`, based on version 0.
fn command(session: &str, key: &str, edits: Vec<Edit>) -> Transaction {
    Transaction {
        session: session.into(),
        command: key.into(),
        base: Version::new(0).unwrap(),
        edits,
        job: None,
    }
}

fn add(kind: &str) -> Edit {
    Edit::Add {
        kind: kind.into(),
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

type Applying<'a> = Pin<Box<dyn Future<Output = Result<Applied, Refusal>> + 'a>>;

/// Polls `applying` once, which sends its transaction if the queue has room. On this test's
/// thread, the writer can't run until the test yields, so it can't have answered yet.
fn sent_once(mut applying: Applying<'_>) -> Result<Applying<'_>, Refusal> {
    match applying
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Pending => Ok(applying),
        Poll::Ready(Err(refusal)) => Err(refusal),
        Poll::Ready(Ok(applied)) => panic!("answered before the writer ran: {applied:?}"),
    }
}

#[tokio::test]
async fn a_command_sent_again_is_answered_as_it_was_and_changes_nothing() {
    let document = Document::start();
    let first = document
        .try_apply(command("s1", "k1", vec![add("mesh")]))
        .await
        .unwrap();
    assert!(!first.repeat);
    let again = document
        .try_apply(command("s1", "k1", vec![add("mesh")]))
        .await
        .unwrap();
    assert!(again.repeat);
    assert!(Arc::ptr_eq(&first.change, &again.change), "the first's");
    assert_eq!(
        again.added().collect::<Vec<_>>(),
        [EntityId::new(1).unwrap()]
    );

    let snapshot = document.snapshot();
    assert_eq!(snapshot.version().get(), 1, "one version");
    assert_eq!(snapshot.len(), 1, "one entity");
    let next = document.apply(command("s1", "k2", vec![add("mesh")])).await;
    assert_eq!(next.unwrap().version().get(), 2, "the next is version 2");
}

#[tokio::test]
async fn an_id_sent_again_with_other_edits_or_another_base_is_refused() {
    let document = Document::start();
    let first = document
        .apply(command("s1", "k1", vec![add("mesh")]))
        .await
        .unwrap();
    let id = first.added().next().unwrap();
    let reused = Refusal::Reused {
        version: first.version(),
    };

    let other = document
        .apply(command("s1", "k1", vec![moved(id, 1.0)]))
        .await;
    assert_eq!(other.unwrap_err(), reused);
    let mut rebased = command("s1", "k1", vec![add("mesh")]);
    rebased.base = Version::new(1).unwrap();
    assert_eq!(document.apply(rebased).await.unwrap_err(), reused);
    assert_eq!(document.snapshot().version().get(), 1, "nothing changed");
}

#[tokio::test]
async fn each_session_has_ids_of_its_own() {
    let document = Document::start();
    let s1 = document.apply(command("s1", "k1", vec![add("mesh")])).await;
    let s2 = document.apply(command("s2", "k1", vec![add("mesh")])).await;
    let (s1, s2) = (s1.unwrap(), s2.unwrap());
    assert!(!s2.repeat);
    assert_eq!((s1.version().get(), s2.version().get()), (1, 2));
    assert_eq!(s2.change.session, "s2");
    assert_eq!(document.snapshot().len(), 2);
}

#[tokio::test]
async fn a_refused_command_is_tried_again_when_its_sent_again() {
    let document = Document::start();
    let absent = EntityId::new(1).unwrap();
    let refused = document
        .apply(command("s1", "k1", vec![moved(absent, 1.0)]))
        .await;
    assert_eq!(
        refused.unwrap_err(),
        Refusal::NoSuchEntity {
            edit: 0,
            id: absent
        }
    );
    // The refusal changed nothing, so the writer doesn't remember it: its id is free.
    let applied = document
        .apply(command("s1", "k1", vec![add("mesh")]))
        .await
        .unwrap();
    assert!(!applied.repeat);
    assert_eq!(applied.version().get(), 1);
}

#[tokio::test]
async fn a_command_sent_twice_at_once_is_applied_once() {
    let document = Document::start();
    let sent = || command("s1", "k1", vec![add("mesh")]);
    // Both are in the queue before the writer takes the first.
    let first = sent_once(Box::pin(document.try_apply(sent()))).unwrap();
    let second = sent_once(Box::pin(document.try_apply(sent()))).unwrap();
    let (first, second) = (first.await.unwrap(), second.await.unwrap());
    assert_eq!((first.repeat, second.repeat), (false, true));
    assert!(Arc::ptr_eq(&first.change, &second.change));
    assert_eq!(document.snapshot().version().get(), 1);
}

#[tokio::test]
async fn the_writer_forgets_a_command_once_window_more_have_been_applied() {
    let document = Document::start();
    let first = document
        .apply(command("s1", "first", vec![add("mesh")]))
        .await
        .unwrap();
    let id = first.added().next().unwrap();
    for n in 1..WINDOW {
        let moved = command("s1", &format!("k{n}"), vec![moved(id, n as f64)]);
        document.apply(moved).await.unwrap();
    }
    // The first is the oldest of the last WINDOW: still remembered.
    let again = document
        .apply(command("s1", "first", vec![add("mesh")]))
        .await
        .unwrap();
    assert!(again.repeat);
    assert_eq!(again.version(), first.version());

    let one_more = command("s1", "one more", vec![moved(id, 0.0)]);
    document.apply(one_more).await.unwrap();
    // Now it's forgotten: its id is a new command's.
    let later = document
        .apply(command("s1", "first", vec![add("mesh")]))
        .await
        .unwrap();
    assert!(!later.repeat);
    assert_eq!(later.version().get(), WINDOW as u64 + 2);
    assert_eq!(document.snapshot().len(), 2);
}

#[tokio::test]
async fn a_flood_past_the_queue_is_refused_busy_and_changes_nothing() {
    const FLOOD: usize = QUEUE + 100;
    let document = Document::start();
    // A flood from this task, which doesn't yield: the writer, on this thread, takes none of it
    // until it's all been sent.
    let mut queued = vec![];
    let mut busy = 0;
    for n in 0..FLOOD {
        let flooding = command("s1", &format!("k{n}"), vec![add("mesh")]);
        match sent_once(Box::pin(document.try_apply(flooding))) {
            Ok(applying) => queued.push((n, applying)),
            Err(Refusal::Busy) => busy += 1,
            Err(other) => panic!("{other}"),
        }
    }
    assert_eq!(queued.len(), QUEUE, "the queue's worth is sent");
    assert_eq!(busy, FLOOD - QUEUE, "the rest are refused");
    assert_eq!(
        queued.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
        (0..QUEUE).collect::<Vec<_>>(),
        "the first ones"
    );

    for (version, (n, applying)) in (1..).zip(queued) {
        let applied = applying.await.unwrap();
        assert_eq!(applied.version().get(), version);
        assert_eq!(applied.change.command, format!("k{n}"));
    }
    let snapshot = document.snapshot();
    assert_eq!(
        snapshot.version().get(),
        QUEUE as u64,
        "the refused made none"
    );
    assert_eq!(snapshot.len(), QUEUE);

    // Sent again, a refused command is applied: busy changed nothing, not even its id.
    let again = command("s1", &format!("k{QUEUE}"), vec![add("mesh")]);
    let applied = document.try_apply(again).await.unwrap();
    assert!(!applied.repeat);
    assert_eq!(applied.version().get(), QUEUE as u64 + 1);
}

#[test]
fn once_its_runtime_has_stopped_a_command_is_refused_unsent() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let document = runtime.block_on(async { Document::start() });
    drop(runtime);
    let other = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let refused = other.block_on(document.try_apply(command("s1", "k1", vec![add("mesh")])));
    assert_eq!(refused.unwrap_err(), Refusal::Stopped);
}
