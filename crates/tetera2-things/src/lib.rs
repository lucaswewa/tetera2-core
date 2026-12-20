//! The tetera2 core's teta-wot Things, which `tetera2-server` serves:
//!
//! | Thing | What it is | Since |
//! |---|---|---|
//! | `system` | the core as a whole: its API's version ([`System`]) | C1.2 |
//! | `document` | the document's commands, each applied once and acknowledged with the version it made; `import`, a job ([`Document`], [`import`]) | C2.3 |
//! | `jobs` | the jobs running: long work that a command started, such as an import ([`Jobs`]) | C2.7 |

//!
//! Uploads are each a session's ([`Uploads`]): the server puts them, and `import` reads them.

mod document;
pub mod import;
mod jobs;
mod system;
mod uploads;

pub use document::{ANONYMOUS, Acknowledgement, Added, Busy, Document, Started};
pub use import::{DOCUMENT, refer_again};
pub use jobs::{Jobs, Running};
pub use system::{API_VERSION, System};
pub use uploads::Uploads;
