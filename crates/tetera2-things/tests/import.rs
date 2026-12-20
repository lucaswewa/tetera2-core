//! The `import` command over HTTP, in-process: a session's upload becomes a mesh entity, whose
//! chunks the document refers to; a file that isn't a mesh of its format, or isn't the session's,
//! fails the job with why, and changes nothing else.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use teta_wot::prelude::*;
use teta_wot::testing::TestClient;
use tetera2_content::{Handle, Store};
use tetera2_document::{Change, Follower, IDENTITY, Job, JobId, JobStatus, Version};
use tetera2_io::cluster_handles;
use tetera2_things::import::GREY;
use tetera2_things::{ANONYMOUS, DOCUMENT, Document, Uploads, refer_again};

const PLY: &[u8] = include_bytes!("../../tetera2-io/tests/fixtures/cube.ply");
const STL: &[u8] = include_bytes!("../../tetera2-io/tests/fixtures/cube.stl");

/// How long a test waits for an invocation or a change.
const FAIL_AFTER: Duration = Duration::from_secs(10);

/// A folder of the test's own, removed when this is dropped.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A server of the `document` Thing, with its uploads.
struct Served {
    client: TestClient,
    document: tetera2_document::Document,
    follower: Follower,
    uploads: Arc<Uploads>,
    folder: Folder,
}

async fn served(test: &str) -> Served {
    let folder = std::env::temp_dir().join(format!("tetera2-import-{test}-{}", std::process::id()));
    let folder = Folder(folder);
    let store = Arc::new(Store::open(&folder.0, 1 << 20).unwrap());
    let uploads = Arc::new(Uploads::new(store));
    let document = tetera2_document::Document::start();
    let server = ThingServer::builder()
        .thing("document", Document::default())
        .service(Arc::new(document.clone()))
        .service(Arc::clone(&uploads))
        .build()
        .unwrap();
    Served {
        client: TestClient::start(server).await.unwrap(),
        follower: document.follow(),
        document,
        uploads,
        folder,
    }
}

impl Served {
    /// Imports `upload`, a `format` file, as the command `key`: the invocation's output, or its
    /// error's detail.
    async fn import(&self, key: &str, upload: &Handle, format: &str) -> Result<Value, String> {
        let input = json!({"key": key, "base": 0, "upload": upload.to_string(), "format": format});
        let posted = self
            .client
            .post_json("/document/import", Some(&input))
            .await;
        assert_eq!(posted.status, 201, "{}", posted.text());
        let ended = self.client.runtime().invocations().wait_idle();
        tokio::time::timeout(FAIL_AFTER, ended).await.unwrap();
        let id = posted.json()["id"].as_str().unwrap().to_owned();
        let invocation = self.client.get(&format!("/action_invocations/{id}")).await;
        let invocation = invocation.json();
        match invocation["status"].as_str() {
            Some("completed") => Ok(invocation["output"].clone()),
            _ => Err(invocation["error"]["detail"].as_str().unwrap().to_owned()),
        }
    }

    /// The change that made `version`, once the writer has published it.
    async fn change(&mut self, version: u64) -> Change {
        while self.follower.snapshot().version().get() < version {
            let changed = tokio::time::timeout(FAIL_AFTER, self.follower.changed()).await;
            assert!(changed.expect("a change in time"), "the writer stopped");
        }
        let batch = self.follower.after(Version::new(version - 1).unwrap());
        serde_json::from_str(&batch.unwrap().changes[0]).unwrap()
    }
}

/// The job `id` as a change shows it.
fn job(id: u64, status: JobStatus, reason: Option<&str>) -> Option<Job> {
    let (id, reason) = (JobId::new(id).unwrap(), reason.map(str::to_owned));
    Some(Job { id, status, reason })
}

#[tokio::test]
async fn an_upload_imported_is_a_mesh_entity_whose_chunks_its_document_refers_to() {
    let mut served = served("cube").await;
    let upload = served.uploads.put(ANONYMOUS, PLY).unwrap();
    let started = served.import("k1", &upload, "ply").await.unwrap();
    assert_eq!(started, json!({"version": 1, "job": 1}));
    let finished = served.change(2).await;
    assert_eq!(finished.job, job(1, JobStatus::Completed, None));
    assert_eq!(finished.operations.len(), 1, "{finished:?}");

    let snapshot = served.document.snapshot();
    let entity = snapshot.entities().next().expect("the entity");
    assert_eq!((&*entity.kind, entity.transform), ("mesh", IDENTITY));
    assert_eq!(entity.material, GREY);
    // Its mesh and its clusters: the document refers to each, so every session may read them.
    let store = served.uploads.store();
    let read = |handle: &Handle| store.read(handle, |document| document == DOCUMENT);
    let frame = read(&entity.data["mesh"]).unwrap().expect("the mesh");
    let clusters = cluster_handles(&frame).unwrap();
    assert_eq!(clusters.len(), 1);
    assert!(read(&clusters[0]).unwrap().is_some());
    // The upload itself stays unread.
    assert_eq!(store.read(&upload, |_| true).unwrap(), None);

    // Sent again, it's answered as it was; its key with another file is refused.
    assert_eq!(served.import("k1", &upload, "ply").await, Ok(started));
    let stl = served.uploads.put(ANONYMOUS, STL).unwrap();
    let reused = served.import("k1", &stl, "stl").await.unwrap_err();
    let why = "the session has sent another command with this id, which made version 1";
    assert_eq!(reused, why);
    assert_eq!(served.document.snapshot().version().get(), 2);

    // A mesh far from the origin is kept near it, and its transform puts it back.
    let far = b"v 1000 1000 0\nv 1001 1000 0\nv 1000 1001 0\nf 1 2 3\n";
    let far = served.uploads.put(ANONYMOUS, far).unwrap();
    served.import("k2", &far, "obj").await.unwrap();
    served.change(4).await;
    let snapshot = served.document.snapshot();
    let entity = snapshot.entities().nth(1).expect("the second entity");
    assert_eq!(entity.transform[12..], [1000.5, 1000.5, 0.0, 1.0]);
}

#[tokio::test]
async fn a_file_that_isnt_its_formats_mesh_or_the_sessions_fails_the_job_and_changes_nothing() {
    let mut served = served("refused").await;
    let broken = served.uploads.put(ANONYMOUS, STL).unwrap();
    let theirs = served.uploads.put("s2", PLY).unwrap();
    let whys = [
        (
            broken,
            "not a PLY mesh: it doesn't start with the line `ply`".to_owned(),
        ),
        (
            theirs,
            format!("the session uploaded no {theirs} since the core started"),
        ),
    ];
    for (job_id, (upload, why)) in (1..).zip(whys) {
        let key = format!("k{job_id}");
        let started = served.import(&key, &upload, "ply").await.unwrap();
        let version = 2 * job_id - 1;
        assert_eq!(started, json!({"version": version, "job": job_id}));
        let failed = served.change(version + 1).await;
        assert_eq!(failed.job, job(job_id, JobStatus::Error, Some(&why)));
        assert!(failed.operations.is_empty(), "{failed:?}");
    }
    assert_eq!(served.document.snapshot().len(), 0);
    // Nothing was put but the uploads: each blob is a file in a folder of the store's.
    let folders = std::fs::read_dir(&served.folder.0).unwrap();
    let folders = folders
        .map(|folder| folder.unwrap().path())
        .filter(|f| !f.ends_with("partial"));
    let blobs = folders.flat_map(|folder| std::fs::read_dir(folder).unwrap());
    assert_eq!(blobs.count(), 2);
}

#[tokio::test]
async fn after_a_restart_the_document_refers_again_to_its_meshes_chunks() {
    let mut served = served("again").await;
    let upload = served.uploads.put(ANONYMOUS, PLY).unwrap();
    served.import("k1", &upload, "ply").await.unwrap();
    served.change(2).await;
    let snapshot = served.document.snapshot();
    let mesh = snapshot.entities().next().unwrap().data["mesh"];

    // A store opened again refers to nothing, until the document refers again to its content.
    let again = Store::open(&served.folder.0, 1 << 20).unwrap();
    let read = |handle: &Handle| again.read(handle, |document| document == DOCUMENT).unwrap();
    assert_eq!(read(&mesh), None);
    assert_eq!(refer_again(&again, &snapshot), (2, vec![]));
    let frame = read(&mesh).expect("the mesh");
    assert!(read(&cluster_handles(&frame).unwrap()[0]).is_some());

    // A mesh the store lost is said, and the rest is referred again.
    let lost = served
        .folder
        .0
        .join(&mesh.to_string()[..2])
        .join(mesh.to_string());
    std::fs::remove_file(lost).unwrap();
    let again = Store::open(&served.folder.0, 1 << 20).unwrap();
    let why = format!("the content store hasn't {mesh}");
    assert_eq!(refer_again(&again, &snapshot), (0, vec![why]));
}
