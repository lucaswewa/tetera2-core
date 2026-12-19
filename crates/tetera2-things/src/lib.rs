//! The tetera2 core's teta-wot Things, which `tetera2-server` serves:
//!
//! | Thing | What it is | Since |
//! |---|---|---|
//! | `system` | the core as a whole: its API's version ([`System`]) | C1.2 |
//! | `document` | the document's commands, each applied once and acknowledged with the version it made ([`Document`]) | C2.3 |

mod document;
mod system;

pub use document::{ANONYMOUS, Acknowledgement, Added, Busy, Document};
pub use system::{API_VERSION, System};
