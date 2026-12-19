//! The tetera2 core's teta-wot Things, which `tetera2-server` serves:
//!
//! | Thing | What it is | Since |
//! |---|---|---|
//! | `system` | the core as a whole: its API's version ([`System`]) | C1.2 |

mod system;

pub use system::{API_VERSION, System};
