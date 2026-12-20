//! The control plane's contract, as the server itself writes it (tetera2's ADR-0003): its
//! OpenAPI document (`--print-openapi`), and its Things' Descriptions
//! (`--print-thing-descriptions`). tetera2 commits both from each release, so that a core upgrade
//! shows how the API changed.
//!
//! - **They come from the Things the server serves,** built as [`serve::server`] builds them, but
//!   not started: nothing listens.
//! - **They describe the managed server,** as tetera2's desktop app meets it: every interaction
//!   needs the token, as a bearer token. The token itself is in neither.
//! - **Nothing in them is this machine's,** so the same commit writes the same files anywhere.
//!   The TDs' `id`s are those of a server named [`SERVER_ID`], and their links are under
//!   [`BASE`], a placeholder for where a client finds the core. The OpenAPI document has neither.

use std::time::Duration;

use serde_json::{Map, Value};
use teta_wot::server::{Cors, Hosts, HttpOptions, Security, openapi, thing_description};
use tetera2_document::Document;
use tetera2_things::API_VERSION;

use crate::serve::{self, API_TITLE, DESKTOP_ORIGIN, Options};

/// Where the Thing Descriptions say the server is: a placeholder, which a client replaces with
/// where it found the core.
pub const BASE: &str = "http://localhost:5000/";

/// The server's name in the Thing Descriptions' `id`s. A running server is named for its
/// computer.
pub const SERVER_ID: &str = "tetera2-core";

/// The OpenAPI document, as JSON on lines of its own, with a final newline.
pub fn openapi_json() -> Result<String, String> {
    let server = things()?;
    pretty(&openapi(server.runtime(), &options()))
}

/// Every Thing's Description, by the Thing's name, in the names' order, as JSON on lines of its
/// own with a final newline: what `GET /thing_descriptions/` answers, at [`BASE`].
pub fn thing_descriptions_json() -> Result<String, String> {
    let server = things()?;
    let runtime = server.runtime();
    let mut names: Vec<&str> = runtime.things().map(|thing| thing.name()).collect();
    names.sort_unstable();
    let mut all = Map::new();
    for name in names {
        let td = thing_description(runtime, name, BASE, &options())
            .map_err(|e| format!("can't describe {name}: {e}"))?;
        all.insert(name.to_owned(), td);
    }
    pretty(&Value::Object(all))
}

/// The Things, as the server serves them, in a server that is never started.
fn things() -> Result<teta_wot::server::ThingServer, String> {
    serve::server(Options {
        grace: Duration::ZERO,
        token: None,
        web_root: None,
        hosts: Hosts::loopback(),
        store: None,
        document: Document::start(),
    })
}

/// The HTTP options of the managed server, without its token, and named [`SERVER_ID`].
fn options() -> HttpOptions {
    HttpOptions {
        api_title: API_TITLE.to_owned(),
        api_version: API_VERSION.to_owned(),
        server_id: SERVER_ID.to_owned(),
        security: Some(Security::bearer("")),
        cors: Cors::origins([DESKTOP_ORIGIN]),
        hosts: Hosts::loopback(),
        ..HttpOptions::default()
    }
}

fn pretty(value: &Value) -> Result<String, String> {
    serde_json::to_string_pretty(value)
        .map(|json| json + "\n")
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_openapi_document_has_the_apis_version_and_its_paths() {
        let document: Value = serde_json::from_str(&openapi_json().unwrap()).unwrap();
        assert_eq!(document["info"]["title"], API_TITLE);
        assert_eq!(document["info"]["version"], API_VERSION);
        assert!(
            document["paths"]["/system/api_version"]["get"].is_object(),
            "{document:#}"
        );
        for command in [
            "add_entity",
            "remove_entity",
            "set_material",
            "set_transform",
        ] {
            let path = &document["paths"][format!("/document/{command}")];
            assert!(path["post"].is_object(), "{command}: {document:#}");
        }
        assert!(
            document["components"]["securitySchemes"]
                .to_string()
                .contains("bearer"),
            "{document:#}"
        );
    }

    #[tokio::test]
    async fn the_descriptions_are_by_name_and_of_no_machine() {
        let json = thing_descriptions_json().unwrap();
        let all: Value = serde_json::from_str(&json).unwrap();
        let system = &all["system"];
        assert_eq!(system["title"], "System");
        assert_eq!(system["base"], BASE);
        assert_eq!(all["document"]["title"], "Document");
        assert_eq!(
            system["id"],
            teta_wot::server::td_id(SERVER_ID, "system"),
            "{system:#}"
        );
        assert_eq!(
            system["securityDefinitions"]["bearer_sc"]["scheme"],
            "bearer"
        );
        let computer = std::env::var("COMPUTERNAME").unwrap_or_default();
        assert!(
            computer.is_empty() || !json.contains(&computer),
            "nothing of this machine"
        );
        assert!(json.ends_with("}\n"));
        assert_eq!(
            json,
            thing_descriptions_json().unwrap(),
            "the same each time"
        );
    }
}
