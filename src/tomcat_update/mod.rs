//! Tomcat update mode (docs/EXTRA_COMPONENTS_UPDATE_PLAN.md §5): the read-only
//! check (`inventory`, `java`), Apache's releases: listing, pinning, download,
//! verification and extraction (`release`), and preparing a pinned release
//! (`prepare`, `server_xml`, `test_instance`). Switching comes in a later step.

pub mod inventory;
pub mod java;
pub mod prepare;
pub mod release;
pub mod server_xml;
pub mod test_instance;
