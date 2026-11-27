//! Tomcat update mode (docs/EXTRA_COMPONENTS_UPDATE_PLAN.md §5): the read-only
//! check (`inventory`, `java`), Apache's releases: listing, pinning, download,
//! verification and extraction (`release`), preparing a pinned release
//! (`prepare`, `server_xml`, `test_instance`), and switching to it with
//! rollback, recovery and finalize (`switch`, with `env`, `watch` and
//! `root_files`).

pub mod env;
pub mod inventory;
pub mod java;
pub mod prepare;
pub mod release;
pub mod root_files;
pub mod server_xml;
pub mod switch;
pub mod test_instance;
pub mod watch;
