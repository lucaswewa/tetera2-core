//! The `jobs` Thing: the long work that commands started.

use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use teta_wot::{FunctionalProperty, PropertyError, Thing, ThingDefinition};

/// The jobs: long work that a command started, such as an import (tetera2's ADR-0002, decision
/// 2). The command answers at once with its job's id, and the job's start and its finish are the
/// document's changes, so that a client that follows the document misses neither. Priorities,
/// progress and cancellation come later (C4.1).
pub struct Jobs {
    document: tetera2_document::Document,
}

impl Jobs {
    /// The jobs of `document`.
    pub fn new(document: &tetera2_document::Document) -> Jobs {
        let document = document.clone();
        Jobs { document }
    }

    /// The jobs running at the document's latest version, by id.
    pub fn running(&self) -> Vec<Running> {
        let snapshot = self.document.snapshot();
        let running = |(id, job): (tetera2_document::JobId, &tetera2_document::Running)| Running {
            id: id.get(),
            session: job.session.clone(),
            command: job.command.clone(),
            started: job.started.get(),
        };
        snapshot.jobs().map(running).collect()
    }
}

/// A job running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Running {
    /// Its id, from 1.
    pub id: u64,
    /// The session whose command started it.
    pub session: String,
    /// The command's key, which the job's changes carry.
    pub command: String,
    /// The version of the document its start made.
    pub started: u64,
}

impl Thing for Jobs {
    fn definition() -> ThingDefinition<Self> {
        let running = FunctionalProperty::getter(|jobs: Arc<Jobs>| async move {
            Ok::<_, PropertyError>(jobs.running())
        })
        .doc(
            "The jobs running.\n\nAt the document's latest version, by id. A client that \
             follows the document has them from its snapshot and its changes.",
        );
        ThingDefinition::new("Jobs")
            .description(
                "Long work that a command started, such as an import: the command answers at \
                 once with the job's id, and the job's start and its finish are the document's \
                 changes.",
            )
            .property("running", running)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tetera2_document::{Transaction, Version};

    use super::*;

    #[tokio::test]
    async fn it_lists_the_jobs_running() {
        let document = tetera2_document::Document::start();
        let jobs = Jobs::new(&document);
        assert_eq!(jobs.running(), []);
        let start = Transaction {
            session: "s1".into(),
            command: "k1".into(),
            base: Version::new(0).unwrap(),
            edits: vec![],
            job: None,
        };
        let (finish, finished) = tokio::sync::oneshot::channel::<()>();
        let work = async move {
            let _ = finished.await;
            Ok(vec![])
        };
        let asked = serde_json::json!("work");
        document.run_job(start, asked, work).await.unwrap();
        let running = Running {
            id: 1,
            session: "s1".into(),
            command: "k1".into(),
            started: 1,
        };
        assert_eq!(jobs.running(), [running]);

        let mut follower = document.follow();
        finish.send(()).unwrap();
        while follower.snapshot().version().get() < 2 {
            let changed = tokio::time::timeout(Duration::from_secs(10), follower.changed());
            assert!(changed.await.expect("its finish in time"));
        }
        assert_eq!(jobs.running(), []);
    }
}
