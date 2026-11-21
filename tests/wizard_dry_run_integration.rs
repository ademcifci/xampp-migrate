//! Exercises the cutover wizard's `run_step` pipeline — session lock
//! acquisition/release, step dispatch, and session recording — across a
//! real multi-step sequence. Deliberately stays in dry-run mode
//! (production writes/reads both disabled) for every production-touching
//! step: this project's wizard steps call real `sc.exe`/robocopy once live,
//! and this machine has a real XAMPP install with real services, so an
//! integration test that accidentally went live could actually stop a
//! developer's running Apache/MySQL. Dry-run mode is guaranteed safe —
//! every production-touching step short-circuits before taking any action
//! — while still exercising the exact same `run_step` dispatch, locking,
//! and session-recording code a live run goes through.

use std::path::PathBuf;

use chrono::Utc;
use xampp_toolbox::cutover_wizard::{
    run_step, start_session, StepOutcome, StepRecord, WizardContext, WizardStepId,
};

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("xampp-toolbox-it-{tag}-{nanos}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const DRY_RUN_CTX: WizardContext = WizardContext {
    allow_production_writes: false,
    allow_production_reads: false,
    authorization: None,
    db_password: None,
};

#[test]
fn dry_run_sequence_through_production_steps_succeeds_and_records_history() {
    let work_root = temp_dir("wizard-dry-run");
    // Deliberately fake/nonexistent — every step called here must stay on
    // its dry-run short-circuit without ever touching this path for real.
    let production_root = work_root.with_extension("production-does-not-exist");
    let rollback_root = work_root.with_extension("rollback-does-not-exist");

    let mut session = start_session(
        work_root.clone(),
        production_root,
        "9.9.9".to_string(),
        rollback_root,
        false,
    )
    .unwrap();

    session.history.push(StepRecord {
        step: WizardStepId::RunGates,
        outcome: StepOutcome::Completed,
        at: Utc::now(),
        summary: "pre-flight gates passed (integration test fixture)".into(),
        report_path: None,
    });

    let steps = [
        WizardStepId::Initialize,
        WizardStepId::StopProductionServices,
        WizardStepId::ColdDbSnapshot,
        WizardStepId::PromoteTree,
        WizardStepId::ValidateProduction,
        WizardStepId::StartProductionServices,
    ];

    for step in steps {
        let report = run_step(&mut session, step, &DRY_RUN_CTX)
            .unwrap_or_else(|e| panic!("step {step:?} should succeed in dry-run mode: {e}"));
        assert_eq!(report.step, step);
        if step.touches_production() || step.reads_production_files() {
            assert!(report.dry_run, "{step:?} should report dry_run=true");
        }
    }

    // Dry-run outcomes still advance current_step (see session::record_step
    // — only StepOutcome::Failed holds it in place) and are recorded in
    // history, but the recorded outcome must say DryRun, not Completed:
    // nothing here was for real.
    assert_eq!(
        session.history.len(),
        steps.len() + 1,
        "includes prefilled RunGates"
    );
    for step in steps {
        if step.touches_production() || step.reads_production_files() {
            let record = session.history.iter().find(|r| r.step == step).unwrap();
            assert!(
                matches!(record.outcome, StepOutcome::DryRun),
                "{step:?} was a dry run, not a real completion: got {:?}",
                record.outcome
            );
        }
    }

    // The session file on disk should reflect the same history (run_step
    // saves via record_step after every call).
    let session_json =
        std::fs::read_to_string(work_root.join("cutover-wizard-session.json")).unwrap();
    let reloaded: xampp_toolbox::cutover_wizard::CutoverWizardSession =
        serde_json::from_str(&session_json).unwrap();
    assert_eq!(reloaded.history.len(), steps.len() + 1);

    // The session lock must never leak past a single run_step call.
    assert!(!work_root.join("cutover-wizard-session.lock").exists());

    let _ = std::fs::remove_dir_all(&work_root);
}

#[test]
fn production_steps_refuse_without_completed_run_gates() {
    let work_root = temp_dir("wizard-no-gates");
    let production_root = work_root.with_extension("production-does-not-exist");
    let rollback_root = work_root.with_extension("rollback-does-not-exist");
    let mut session = start_session(
        work_root.clone(),
        production_root,
        "9.9.9".to_string(),
        rollback_root,
        false,
    )
    .unwrap();
    session.history.push(StepRecord {
        step: WizardStepId::Initialize,
        outcome: StepOutcome::Completed,
        at: Utc::now(),
        summary: String::new(),
        report_path: None,
    });
    let err = run_step(&mut session, WizardStepId::PromoteTree, &DRY_RUN_CTX).unwrap_err();
    assert!(err.to_string().contains("pre-flight gates"), "{err}");
    let _ = std::fs::remove_dir_all(&work_root);
}

#[test]
fn production_write_steps_refuse_to_go_live_without_both_opt_ins() {
    // Settings flag true but env var unset (the test process's own
    // environment) must still dry-run — this is the actual safety
    // property the whole dual opt-in design rests on.
    let work_root = temp_dir("wizard-no-env-opt-in");
    let production_root = work_root.with_extension("production-does-not-exist");
    let rollback_root = work_root.with_extension("rollback-does-not-exist");

    assert!(
        std::env::var("XAMPP_TOOLBOX_ALLOW_PRODUCTION_WRITES").is_err(),
        "this test assumes the env var isn't set in the test process"
    );

    let mut session = start_session(
        work_root.clone(),
        production_root,
        "9.9.9".to_string(),
        rollback_root,
        false,
    )
    .unwrap();
    session.history.push(StepRecord {
        step: WizardStepId::RunGates,
        outcome: StepOutcome::Completed,
        at: Utc::now(),
        summary: String::new(),
        report_path: None,
    });

    let ctx = WizardContext {
        allow_production_writes: true, // settings flag on...
        allow_production_reads: false,
        authorization: None,
        db_password: None,
    };
    let report = run_step(&mut session, WizardStepId::StopProductionServices, &ctx)
        .expect("should still succeed, just as a dry run");
    assert!(
        report.dry_run,
        "settings flag alone (no env var) must not be enough to go live"
    );

    let _ = std::fs::remove_dir_all(&work_root);
}

#[test]
fn run_gates_step_fails_and_stays_current_on_preflight_no_go() {
    // Empty work root: no staged tree, no backup, fake production root —
    // pre-flight gates must say NO_GO, and the wizard must not advance.
    let work_root = temp_dir("wizard-gates-no-go");
    let mut session = start_session(
        work_root.clone(),
        work_root.with_extension("production-does-not-exist"),
        "9.9.9".to_string(),
        work_root.with_extension("rollback-does-not-exist"),
        false,
    )
    .unwrap();
    run_step(&mut session, WizardStepId::Initialize, &DRY_RUN_CTX).unwrap();
    // Initialize is now followed by ReviewServiceRegistrations and
    // HandleCorruptDatabases, both ahead of RunGates in the fixed order.
    assert_eq!(
        session.current_step,
        WizardStepId::ReviewServiceRegistrations
    );

    let err = run_step(&mut session, WizardStepId::RunGates, &DRY_RUN_CTX)
        .expect_err("NO_GO must fail the step, not just be reported");
    let msg = err.to_string();
    assert!(msg.contains("NO_GO"), "{msg}");
    assert!(msg.contains("Production root"), "{msg}");
    // A failed step never advances current_step (see record_step); it was
    // never ReviewServiceRegistrations's turn to run here, so it's still
    // the current step, not RunGates (which was invoked explicitly out of
    // order and then failed).
    assert_eq!(
        session.current_step,
        WizardStepId::ReviewServiceRegistrations
    );
    assert!(matches!(
        session.history.last().unwrap().outcome,
        StepOutcome::Failed
    ));

    let _ = std::fs::remove_dir_all(&work_root);
}
