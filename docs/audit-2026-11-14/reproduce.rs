//! Non-production probes for the 2026-11-14 readiness review.
//! Assertions describe observed defects, not the desired fixed behavior.
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc;
use xampp_toolbox::{carry_forward, config_diff, cutover_wizard, safety_io};

fn write(root: &Path, rel: &str, body: &str) {
    let file = root.join(rel);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, body).unwrap();
}

fn main() {
    let base = std::env::current_dir().unwrap().join(".local-work")
        .join(format!("audit-probe-{}", std::process::id()));
    assert!(!base.exists());
    let (work, prod) = (base.join("work"), base.join("prod"));
    std::fs::create_dir_all(&prod).unwrap();
    let mut session = cutover_wizard::start_session(
        work.clone(), prod.clone(), "8.2.0".into(), base.join("rollback"), false,
    ).unwrap();

    // Hold the work-folder OS mutex on another thread, as a second CLI/GUI
    // process would. A normal operation must refuse this lock immediately.
    let (ready_tx, ready_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let other_work = work.clone();
    let holder = std::thread::spawn(move || {
        let _guard = safety_io::operation_lock(&other_work).unwrap();
        ready_tx.send(()).unwrap();
        done_rx.recv().unwrap();
    });
    ready_rx.recv().unwrap();
    assert!(safety_io::operation_lock(&work).is_err());
    let result = carry_forward::apply_choices(&work, BTreeMap::new());
    let changed_while_locked = carry_forward::decisions_path(&work).is_file();
    done_tx.send(()).unwrap();
    holder.join().unwrap();
    assert!(changed_while_locked, "the bypass should be observable");
    assert!(result.unwrap_err().to_string().contains("pre-flight gates"));
    println!("PROBE 1: apply_choices wrote carry-decisions.json while another thread held the work-folder operation lock");

    let preview = work.join("cutover-wizard/promotion-preview/8.2.0");
    for root in [&prod, &preview] {
        write(root, "MercuryMail/mercury.ini", "[Mercury]\n");
    }
    write(&prod, "MercuryMail/MAIL/user/old.msg", "old mail");
    let recorded = config_diff::compare(&prod, &preview);
    assert_eq!(recorded.content_only_in_current, ["MercuryMail/MAIL/"]);
    let report_path = work.join("cutover-wizard/config-differences.json");
    config_diff::save(&recorded, &report_path).unwrap();
    let fingerprint = config_diff::production_fingerprint(&prod).unwrap();
    write(&work, "cutover-wizard/preview-production-fingerprint.json",
        &serde_json::to_string(&fingerprint).unwrap());
    for step in [cutover_wizard::WizardStepId::RunGates, cutover_wizard::WizardStepId::AssemblyPreview] {
        session.history.push(cutover_wizard::StepRecord {
            step, outcome: cutover_wizard::StepOutcome::Completed,
            at: session.created_at, summary: "synthetic fixture".into(), report_path: None,
        });
    }
    cutover_wizard::save_session(&mut session).unwrap();
    let ctx = cutover_wizard::WizardContext {
        allow_production_writes: false, allow_production_reads: false,
        authorization: None, db_password: None,
    };
    write(&prod, "MercuryMail/MAIL/user/new.msg", "new mail since review");
    assert!(!config_diff::content_added_since(&prod, &preview, &recorded).is_empty());
    let refusal = cutover_wizard::run_step(&mut session,
        cutover_wizard::WizardStepId::ReviewConfigDifferences, &ctx).unwrap_err();
    assert!(refusal.to_string().contains("production gained files"));
    let refreshed = cutover_wizard::refresh_config_differences(&session).unwrap().unwrap();
    assert!(config_diff::content_added_since(&prod, &preview, &refreshed).is_empty());
    assert_ne!(recorded.folder_fingerprints, refreshed.folder_fingerprints);
    cutover_wizard::run_step(&mut session,
        cutover_wizard::WizardStepId::ReviewConfigDifferences, &ctx).unwrap();
    println!("PROBE 2: ReviewConfigDifferences refused new mail before refresh_config_differences and passed after the refresh, without rebuilding the preview");

    // A saved plan can omit a newly discovered item, while the upgrade gate
    // still demands a decision for it. This is a view/gate mismatch.
    write(&work, "cutover-wizard/carry-plan.json", "[]");
    let view = carry_forward::view(&work, &prod, &preview).unwrap();
    let blocked = carry_forward::unsettled(&work, &prod, &preview).unwrap();
    assert!(view.items.is_empty() && view.unsettled == 0);
    assert!(!blocked.is_empty());
    println!("PROBE 3: review view shows zero items/zero unsettled while the upgrade gate requires decisions for {} item(s)", blocked.len());

    // This directory was created by this process below the workspace only.
    assert!(base.starts_with(std::env::current_dir().unwrap().join(".local-work")));
    std::fs::remove_dir_all(&base).unwrap();
}
