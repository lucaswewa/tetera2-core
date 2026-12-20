//! Sessions: who is calling, for the read check (tetera2's ADR-0002, decision 8).
//!
//! - **A session is a bearer token of its own.** Managed, there is one: the desktop app's, whose
//!   token the token file holds ([`crate::token`]). tetera2's sessions for a core on the network
//!   come in C8.1. Until then, `--listen` asks for no token, and its clients are one anonymous
//!   session.
//! - **teta-wot authenticates each request by them:** [`Sessions`] is its `Authenticator`. An
//!   unknown token is a 401 before any route, and the code a request runs knows its session by
//!   `Principal::current`. Each session's token is compared in constant time, by teta-wot's own
//!   bearer check.
//! - **A session reads the documents it may read,** and through them their blobs
//!   ([`tetera2_content::Store::read`]). Every session may read the core's one document,
//!   [`DOCUMENT`], the anonymous one too: its snapshots, which the subscription makes
//!   ([`crate::subscription`]). Only the test routes let a session read others
//!   ([`crate::testing`]).

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, PoisonError, RwLock};

use teta_wot::Principal;
use teta_wot::http::axum::http::request::Parts;
use teta_wot::server::{Authenticator, Rejection, Security};
use teta_wot::td::SecurityScheme;
use tetera2_content::DocumentId;

/// The core's document, the one there is until tetera2's sessions come (C8.1): the content it
/// refers to, which every session may read, is the subscription's snapshots.
pub const DOCUMENT: DocumentId = DocumentId(0);

/// The sessions, shared by the routes and teta-wot's authentication. A copy is the same
/// sessions.
#[derive(Clone, Default)]
pub struct Sessions {
    /// Replaced whole on each change, so that a request reads them without holding the lock.
    all: Arc<RwLock<Arc<[Session]>>>,
}

/// A session.
#[derive(Clone)]
struct Session {
    /// `s1` for the first, and so on: its principal's id.
    id: String,
    /// Its token, as teta-wot checks a bearer token.
    bearer: Security,
    /// The documents it may read.
    documents: BTreeSet<DocumentId>,
}

impl Sessions {
    /// A new session, whose bearer token is `token`: its id.
    pub fn add(&self, token: &str) -> String {
        let mut all = self.all.write().unwrap_or_else(PoisonError::into_inner);
        let id = format!("s{}", all.len() + 1);
        let mut sessions = all.to_vec();
        sessions.push(Session {
            id: id.clone(),
            bearer: Security::bearer(token),
            documents: BTreeSet::new(),
        });
        *all = sessions.into();
        id
    }

    /// The documents that the session `id` may read: [`DOCUMENT`], and those it was let read.
    /// The anonymous session, `None`, may read `DOCUMENT` alone, and a session the server
    /// doesn't know, none.
    pub fn documents(&self, id: Option<&str>) -> BTreeSet<DocumentId> {
        let Some(id) = id else {
            return BTreeSet::from([DOCUMENT]);
        };
        let all = self.snapshot();
        let Some(session) = all.iter().find(|session| session.id == id) else {
            return BTreeSet::new();
        };
        let mut documents = session.documents.clone();
        documents.insert(DOCUMENT);
        documents
    }

    /// Lets the session `id` read `document`. Only the test routes do, until documents refer to
    /// content.
    #[cfg(feature = "testing")]
    pub fn let_read(&self, id: &str, document: DocumentId) {
        let mut all = self.all.write().unwrap_or_else(PoisonError::into_inner);
        let mut sessions = all.to_vec();
        if let Some(session) = sessions.iter_mut().find(|session| session.id == id) {
            session.documents.insert(document);
        }
        *all = sessions.into();
    }

    /// The sessions as they are now.
    fn snapshot(&self) -> Arc<[Session]> {
        Arc::clone(&self.all.read().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Authenticator for Sessions {
    /// The session whose token the request carries, as teta-wot's bearer check finds it.
    fn authenticate<'a>(
        &'a self,
        request: &'a Parts,
    ) -> Pin<Box<dyn Future<Output = Result<Principal, Rejection>> + Send + 'a>> {
        let all = self.snapshot();
        Box::pin(async move {
            // Managed, there is always the desktop app's session, whose refusal challenges.
            let mut refused = Rejection::unauthorized(None);
            for session in all.iter() {
                match session.bearer.authenticate(request).await {
                    Ok(_) => return Ok(Principal::new(session.id.clone())),
                    Err(rejection) => refused = rejection,
                }
            }
            Err(refused)
        })
    }

    /// A bearer token's, as teta-wot describes one: the Thing Descriptions are those of a
    /// server with a bearer token.
    fn security_scheme(&self) -> Option<(String, SecurityScheme)> {
        Security::bearer("").security_scheme()
    }
}

#[cfg(test)]
mod tests {
    use teta_wot::http::axum::http::Request;
    use teta_wot::http::axum::http::header::AUTHORIZATION;

    use super::*;

    /// The parts of a request whose `Authorization` is `authorization`, if any.
    fn parts(authorization: Option<&str>) -> Parts {
        let mut request = Request::builder().uri("/data/");
        if let Some(value) = authorization {
            request = request.header(AUTHORIZATION, value);
        }
        request.body(()).unwrap().into_parts().0
    }

    async fn principal(sessions: &Sessions, authorization: Option<&str>) -> Option<String> {
        let parts = parts(authorization);
        let principal = sessions.authenticate(&parts).await.ok()?;
        principal.id().map(str::to_owned)
    }

    #[tokio::test]
    async fn each_token_is_its_own_session() {
        let sessions = Sessions::default();
        assert_eq!(sessions.add("first"), "s1");
        assert_eq!(sessions.add("second"), "s2");
        assert_eq!(
            principal(&sessions, Some("Bearer first")).await.as_deref(),
            Some("s1")
        );
        assert_eq!(
            principal(&sessions, Some("Bearer second")).await.as_deref(),
            Some("s2")
        );
        for refused in [
            None,
            Some("Bearer third"),
            Some("Bearer firs"),
            Some("Basic first"),
        ] {
            assert_eq!(principal(&sessions, refused).await, None, "{refused:?}");
        }
    }

    #[test]
    fn a_session_reads_the_core_s_document_alone_until_it_may_read_others() {
        let sessions = Sessions::default();
        let id = sessions.add("first");
        let document = BTreeSet::from([DOCUMENT]);
        assert_eq!(sessions.documents(Some(&id)), document);
        assert_eq!(sessions.documents(None), document, "the anonymous session");
        assert!(sessions.documents(Some("s9")).is_empty(), "no such session");
    }

    #[test]
    fn the_descriptions_say_a_bearer_token() {
        let (name, scheme) = Sessions::default().security_scheme().unwrap();
        assert_eq!(
            (name, scheme),
            Security::bearer("").security_scheme().unwrap()
        );
    }
}
