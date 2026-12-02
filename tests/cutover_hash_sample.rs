//! Internal read-only diagnostic. No install, service control or full-tree claim.
use std::path::PathBuf;
use xampp_toolbox::{hash::diagnostic, jobs};

#[test]
#[ignore = "reads explicit existing trees; set XTB_HASH_SOURCE, XTB_HASH_COPY and XTB_HASH_REPORT"]
fn compare_existing_tree_samples() {
    let required = |key| PathBuf::from(std::env::var_os(key).expect(key));
    jobs::with_job(jobs::console_job(), || {
        diagnostic::compare_trees(
            &required("XTB_HASH_SOURCE"),
            &required("XTB_HASH_COPY"),
            &required("XTB_HASH_REPORT"),
        )
    })
    .unwrap();
}
