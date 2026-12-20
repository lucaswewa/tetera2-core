//! The `document` Thing over HTTP, in-process: each command's input and output as its Thing
//! Description says; each command applied once, however often it's sent with its key; and a
//! command refused, with the reason, when the document can't take it.

use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Waker};
use std::time::Duration;

use serde_json::{Value, json};
use teta_wot::prelude::*;
use teta_wot::testing::TestClient;
use tetera2_document::{Data, Edit, EntityId, IDENTITY, Material, QUEUE, Transaction, Version};
use tetera2_things::{ANONYMOUS, Busy, Document};

/// How long a command's invocation may take to end.
const ENDED_WITHIN: Duration = Duration::from_secs(10);

/// A server of the `document` Thing alone, and the document its commands change.
async fn served() -> (TestClient, tetera2_document::Document) {
    let document = tetera2_document::Document::start();
    (serving(document.clone()).await, document)
}

/// A client of a server of the `document` Thing alone, whose commands change `document`.
async fn serving(document: tetera2_document::Document) -> TestClient {
    let server = ThingServer::builder()
        .thing("document", Document::default())
        .service(Arc::new(document))
        .build()
        .unwrap();
    TestClient::start(server).await.unwrap()
}

/// Sends `command` with `input`, waits for it to end, and gives its invocation.
async fn send(client: &TestClient, command: &str, input: &Value) -> Value {
    let posted = client
        .post_json(&format!("/document/{command}"), Some(input))
        .await;
    assert_eq!(posted.status, 201, "{command}: {}", posted.text());
    let ended = client.runtime().invocations().wait_idle();
    tokio::time::timeout(ENDED_WITHIN, ended)
        .await
        .unwrap_or_else(|_| panic!("{command} didn't end within {ENDED_WITHIN:?}"));
    let id = posted.json()["id"].as_str().expect("its id").to_owned();
    client
        .get(&format!("/action_invocations/{id}"))
        .await
        .json()
}

/// The output of an invocation that completed.
fn output(invocation: &Value) -> &Value {
    assert_eq!(invocation["status"], "completed", "{invocation:#}");
    &invocation["output"]
}

/// The error of an invocation that ended with one.
fn error(invocation: &Value) -> (&str, &str) {
    assert_eq!(invocation["status"], "error", "{invocation:#}");
    let error = &invocation["error"];
    (
        error["title"].as_str().unwrap_or_default(),
        error["detail"].as_str().unwrap_or_default(),
    )
}

/// `add_entity`'s input, for the command `key`.
fn add(key: &str, kind: &str) -> Value {
    json!({
        "key": key,
        "base": 0,
        "kind": kind,
        "transform": IDENTITY,
        "material": {"color": [0.5, 0.5, 0.5], "opacity": 1.0},
    })
}

fn entity(id: u64) -> EntityId {
    EntityId::new(id).unwrap()
}

#[tokio::test]
async fn the_description_gives_each_commands_input_and_output() {
    let (client, _) = served().await;
    let description = client.get("/document/").await.json();
    let actions = description["actions"].as_object().expect("actions");
    let names: Vec<&str> = actions.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "add_entity",
            "import",
            "remove_entity",
            "set_material",
            "set_transform"
        ]
    );
    for (name, action) in actions {
        let input = &action["input"];
        let required = input["required"].as_array().expect("required fields");
        assert!(
            required.contains(&json!("key")) && required.contains(&json!("base")),
            "{name}: {input:#}"
        );
        assert_eq!(input["properties"]["key"]["maxLength"], 128, "{name}");
        assert_eq!(input["additionalProperties"], false, "{name}");
        assert_eq!(action["output"]["required"][0], "version", "{name}");
    }
    let added = &actions["add_entity"]["output"]["required"];
    assert_eq!(added, &json!(["version", "id"]));
    let import = &actions["import"];
    assert_eq!(import["output"]["required"], json!(["version", "job"]));
    let format = &import["input"]["properties"]["format"]["enum"];
    assert_eq!(format, &json!(["ply", "stl", "obj"]));
    let transform = &actions["set_transform"]["input"]["properties"]["transform"];
    assert_eq!(
        (&transform["minItems"], &transform["maxItems"]),
        (&json!(16), &json!(16))
    );
}

#[tokio::test]
async fn each_commands_acknowledgement_is_the_version_the_snapshot_has() {
    let (client, document) = served().await;
    let added = send(&client, "add_entity", &add("k1", "mesh")).await;
    assert_eq!(output(&added), &json!({"version": 1, "id": 1}));
    let snapshot = document.snapshot();
    assert_eq!(snapshot.version().get(), 1);
    let one = snapshot.entity(entity(1)).expect("entity 1");
    assert_eq!((one.kind.as_str(), one.transform), ("mesh", IDENTITY));
    assert_eq!((one.material.color, one.data.len()), ([0.5; 3], 0));

    let mut moved = IDENTITY;
    moved[12] = 2.5;
    let input = json!({"key": "k2", "base": 1, "id": 1, "transform": moved});
    let set = send(&client, "set_transform", &input).await;
    assert_eq!(output(&set), &json!({"version": 2}));
    let red = json!({"color": [1, 0, 0], "opacity": 0.25});
    let input = json!({"key": "k3", "base": 2, "id": 1, "material": red});
    let set = send(&client, "set_material", &input).await;
    assert_eq!(output(&set), &json!({"version": 3}));
    let snapshot = document.snapshot();
    assert_eq!(snapshot.version().get(), 3);
    let one = snapshot.entity(entity(1)).expect("entity 1");
    assert_eq!(one.transform, moved);
    assert_eq!(
        (one.material.color, one.material.opacity),
        ([1.0, 0.0, 0.0], 0.25)
    );

    let input = json!({"key": "k4", "base": 3, "id": 1});
    let removed = send(&client, "remove_entity", &input).await;
    assert_eq!(output(&removed), &json!({"version": 4}));
    let snapshot = document.snapshot();
    assert_eq!((snapshot.version().get(), snapshot.len()), (4, 0));
}

#[tokio::test]
async fn a_command_is_the_transaction_of_its_session_and_key() {
    let (client, document) = served().await;
    let added = send(&client, "add_entity", &add("k1", "mesh")).await;
    // The same transaction, sent in-process, is a repeat of the command: the anonymous
    // session's, with the key as its id, its base, and an entity without data.
    let same = Transaction {
        session: ANONYMOUS.into(),
        command: "k1".into(),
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
    };
    let again = document.apply(same).await.unwrap();
    assert!(again.repeat, "{again:?}");
    assert_eq!(again.version().get(), output(&added)["version"]);
    assert_eq!(again.change.session, "anonymous");
}

#[tokio::test]
async fn a_command_sent_again_with_its_key_is_applied_once() {
    let (client, document) = served().await;
    let first = send(&client, "add_entity", &add("k1", "mesh")).await;
    let again = send(&client, "add_entity", &add("k1", "mesh")).await;
    assert_ne!(first["id"], again["id"], "two invocations");
    assert_eq!(output(&first), output(&again), "one acknowledgement");
    let snapshot = document.snapshot();
    assert_eq!((snapshot.version().get(), snapshot.len()), (1, 1));

    let next = send(&client, "add_entity", &add("k2", "mesh")).await;
    assert_eq!(output(&next), &json!({"version": 2, "id": 2}));
}

#[tokio::test]
async fn a_refused_command_ends_with_the_documents_reason_and_changes_nothing() {
    let (client, document) = served().await;
    let material = json!({"color": [0.5, 0.5, 0.5], "opacity": 1.0});
    let input = json!({"key": "k1", "base": 0, "id": 99, "material": material});
    let missing = send(&client, "set_material", &input).await;
    let (title, detail) = error(&missing);
    assert_eq!(title, "InvocationError");
    assert!(detail.contains("entity 99"), "{detail}");
    assert_eq!(document.snapshot().version().get(), 0);

    // The refusal changed nothing, so its key is free.
    let added = send(&client, "add_entity", &add("k1", "mesh")).await;
    assert_eq!(output(&added)["version"], 1);
    let reused = send(&client, "add_entity", &add("k1", "points")).await;
    let (title, detail) = error(&reused);
    assert_eq!(title, "InvocationError");
    assert!(detail.contains("another command"), "{detail}");
    assert!(detail.contains("version 1"), "{detail}");
    assert_eq!(document.snapshot().version().get(), 1);
}

#[tokio::test]
async fn an_input_its_schema_refuses_is_a_422_and_sends_nothing() {
    let (client, document) = served().await;
    let with = |field: &str, value: Value| {
        let mut input = add("k1", "mesh");
        input[field] = value;
        input
    };
    let mut no_base = add("k1", "mesh");
    no_base.as_object_mut().unwrap().remove("base");
    let mut unknown = add("k1", "mesh");
    unknown["data"] = json!({});
    let refused = [
        ("an empty key", with("key", json!(""))),
        (
            "a key of 129 characters",
            with("key", json!("k".repeat(129))),
        ),
        ("no base", no_base),
        (
            "a base past 2^53 - 1",
            with("base", json!(9_007_199_254_740_992_u64)),
        ),
        (
            "a transform of 15 numbers",
            with("transform", json!(vec![1.0; 15])),
        ),
        (
            "a colour of 4 numbers",
            with("material", json!({"color": [0, 0, 0, 0], "opacity": 1})),
        ),
        (
            "an opacity past 1",
            with("material", json!({"color": [0, 0, 0], "opacity": 1.5})),
        ),
        ("a field it doesn't know", unknown),
    ];
    for (case, input) in refused {
        let answer = client.post_json("/document/add_entity", Some(&input)).await;
        assert_eq!(answer.status, 422, "{case}: {}", answer.text());
    }
    assert_eq!(document.snapshot().version().get(), 0, "nothing sent");

    let longest = send(&client, "add_entity", &with("key", json!("k".repeat(128)))).await;
    assert_eq!(output(&longest)["version"], 1, "128 characters will do");
}

#[test]
fn a_command_the_full_queue_cant_take_ends_busy_and_is_never_sent() {
    // The writer's runtime is never run again, so its queue, once full, stays full.
    let idle = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let document = idle.block_on(async { tetera2_document::Document::start() });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        for n in 0..QUEUE {
            let waiting = Transaction {
                session: "s1".into(),
                command: format!("k{n}"),
                base: Version::new(0).unwrap(),
                edits: vec![Edit::Remove { id: entity(1) }],
                job: None,
            };
            // One poll sends it; what's sent stays queued once the caller stops waiting.
            let mut sending = Box::pin(document.try_apply(waiting));
            let polled = sending
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()));
            assert!(polled.is_pending(), "{n}: {polled:?}");
        }
        let client = serving(document.clone()).await;
        let busy = send(&client, "add_entity", &add("k1", "mesh")).await;
        assert_eq!(error(&busy), ("Busy", Busy.to_string().as_str()));
        assert_eq!(document.snapshot().version().get(), 0);
    });
    drop(idle);
}
