//! Tomcat update mode (docs/EXTRA_COMPONENTS_UPDATE_PLAN.md §5): the read-only
//! check (`inventory`, `java`) and Apache's releases: listing, pinning,
//! download, verification and extraction (`release`). Preparing and switching
//! come in later steps.

pub mod inventory;
pub mod java;
pub mod release;
