//! The automatic upgrade's cutover phase through the real executor and the
//! real wizard steps, as a rehearsal: no authorization, so every production
//! step must take its dry-run path. The production folder doesn't exist,
//! which also proves none of them touched it. (The orchestrator's live-mode
//! logic is covered by unit tests in src/autopilot/cutover.rs, which can
//! create an authorization; tests here can't, by design.)
//!
//! The health baseline step does read-only HTTP and MariaDB probes against
//! localhost; it changes nothing.

use std::path::PathBuf;

use chrono::Utc;
use xampp_toolbox::autopilot::{
    load_run, start_cutover, AutopilotInputs, AutopilotRun, CutoverOutcome, CutoverState,
    CutoverTask, RunState, Secrets, TaskStatus,
};
use xampp_toolbox::cutover_wizard::{
    load_session, save_session, start_session, StepOutcome, StepRecord, WizardStepId,
};

struct Fixture {
    root: PathBuf,
    work: PathBuf,
    production: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A finished preparation: run file, wizard session with a completed
/// Assembly preview, and a config differences report.
fn prepared(tag: &str) -> Fixture {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("xampp-toolbox-it-cutover-{tag}-{nanos}"));
    let work = root.join("work");
    let production = root.join("xampp-does-not-exist");
    let rollback = root.join("xampp-original");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(work.join("cutover-wizard/promotion-preview/9.9.9")).unwrap();

    let mut session = start_session(
        work.clone(),
        production.clone(),
        "9.9.9".into(),
        rollback.clone(),
        false,
    )
    .unwrap();
    session.history.push(StepRecord {
        step: WizardStepId::RunGates,
        outcome: StepOutcome::Completed,
        at: Utc::now(),
        summary: "fixture".into(),
        report_path: None,
    });
    session.history.push(StepRecord {
        step: WizardStepId::AssemblyPreview,
        outcome: StepOutcome::Completed,
        at: Utc::now(),
        summary: "fixture".into(),
        report_path: None,
    });
    save_session(&mut session).unwrap();
    let diff = xampp_toolbox::config_diff::ConfigDifferences::default();
    xampp_toolbox::config_diff::save(
        &diff,
        &work.join("cutover-wizard").join("config-differences.json"),
    )
    .unwrap();
    // What Assembly preview records about production; unchanged since.
    let fingerprint = xampp_toolbox::config_diff::production_fingerprint(&production).unwrap();
    std::fs::write(
        work.join("cutover-wizard")
            .join("preview-production-fingerprint.json"),
        serde_json::to_vec(&fingerprint).unwrap(),
    )
    .unwrap();

    let mut run = AutopilotRun::new(AutopilotInputs {
        work_root: work.clone(),
        production_root: production.clone(),
        rollback_root: rollback,
        staged_version: "9.9.9".into(),
        archive_path: None,
        databases: vec![],
        exclude_databases: vec![],
        allow_partial_backup: false,
        wordpress_sites: vec![],
        preserve_acls: false,
        keep_test_stack_running: false,
        rollback_on_http_regression: true,
        extra_health_urls: vec![],
    });
    run.state = RunState::ReadyForReview;
    std::fs::write(
        xampp_toolbox::autopilot::run_path(&work),
        serde_json::to_string_pretty(&run).unwrap(),
    )
    .unwrap();
    Fixture {
        root,
        work,
        production,
    }
}

#[test]
fn rehearsal_runs_the_real_steps_as_dry_runs_and_changes_nothing() {
    let f = prepared("rehearsal");
    let outcome = start_cutover(&f.work, None, &Secrets::default(), false, true).unwrap();
    assert_eq!(outcome, CutoverOutcome::Rehearsed);

    let c = load_run(&f.work).unwrap().unwrap().cutover.unwrap();
    assert!(c.rehearsal);
    assert_eq!(c.state, CutoverState::Completed);
    assert!(!c.point_of_no_return_passed);
    // Production was never started live, so there's nothing to check after.
    assert_eq!(
        c.record(CutoverTask::HealthCheck).status,
        TaskStatus::Skipped
    );

    let session = load_session(&f.work).unwrap();
    for step in [
        WizardStepId::StopProductionServices,
        WizardStepId::ColdDbSnapshot,
        WizardStepId::PromoteTree,
        WizardStepId::ValidateProduction,
        WizardStepId::StartProductionServices,
    ] {
        let rec = session
            .history
            .iter()
            .rev()
            .find(|r| r.step == step)
            .unwrap();
        assert!(
            matches!(rec.outcome, StepOutcome::DryRun),
            "{step:?}: {:?}",
            rec.outcome
        );
    }
    assert!(!session.promote_live_completed);
    assert!(!f.production.exists());
    assert!(!f.root.join("xampp-original").exists());
    assert!(!f.work.join("cutover-wizard-session.lock").exists());
}

#[test]
fn a_reset_session_is_refused_before_anything_runs() {
    let f = prepared("reset-session");
    // Advanced mode's "Start / reset session" throws the preview away.
    let session = load_session(&f.work).unwrap();
    start_session(
        f.work.clone(),
        session.production_root,
        "9.9.9".into(),
        session.rollback_root,
        false,
    )
    .unwrap();
    let err = start_cutover(&f.work, None, &Secrets::default(), false, true).unwrap_err();
    assert!(err.to_string().contains("hasn't been assembled"), "{err}");
    let run = load_run(&f.work).unwrap().unwrap();
    assert!(run.cutover.is_none());
}

#[test]
fn automatic_mode_refuses_content_it_would_leave_in_the_rollback_folder() {
    let f = prepared("left-behind");
    // The report is recomputed from the real trees before it is checked, so
    // the content has to exist: a folder only production has.
    std::fs::create_dir_all(f.production.join("projects")).unwrap();
    std::fs::write(f.production.join("projects/app.txt"), "mine").unwrap();
    xampp_toolbox::cutover_wizard::refresh_config_differences(&load_session(&f.work).unwrap())
        .unwrap();
    let error = start_cutover(&f.work, None, &Secrets::default(), false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("projects/") && error.contains("Nothing was stopped"),
        "{error}"
    );
}

#[test]
fn automatic_mode_refuses_files_whose_production_copy_would_be_replaced() {
    let f = prepared("differing");
    // A file both trees have, customised in production (SMTP settings).
    let preview = f.work.join("cutover-wizard/promotion-preview/9.9.9");
    for (root, text) in [(&f.production, "smtp=mine"), (&preview, "smtp=default")] {
        std::fs::create_dir_all(root.join("sendmail")).unwrap();
        std::fs::write(root.join("sendmail/sendmail.ini"), text).unwrap();
    }
    // Recorded as Assembly preview would have, so it isn't "gained since".
    xampp_toolbox::cutover_wizard::refresh_config_differences(&load_session(&f.work).unwrap())
        .unwrap();
    let error = start_cutover(&f.work, None, &Secrets::default(), false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("sendmail/sendmail.ini")
            && error.contains("Advanced mode")
            && error.contains("Nothing was stopped"),
        "{error}"
    );
}

#[test]
fn automatic_mode_proceeds_when_only_review_listed_files_differ() {
    let f = prepared("review-only");
    let diff = xampp_toolbox::config_diff::ConfigDifferences {
        files_differing_for_review: vec![
            "xampp-control.ini".into(),
            "apache/bin/openssl.cnf".into(),
        ],
        ..Default::default()
    };
    assert_eq!(diff.not_carried_over_count(), 0);
    xampp_toolbox::config_diff::save(
        &diff,
        &f.work
            .join("cutover-wizard")
            .join("config-differences.json"),
    )
    .unwrap();
    let outcome = start_cutover(&f.work, None, &Secrets::default(), false, true).unwrap();
    assert_eq!(outcome, CutoverOutcome::Rehearsed);
}

/// Records production as Assembly preview would have, after a test changed it,
/// so the "production changed since the preview" guard isn't what refuses.
fn record_preview_fingerprint(f: &Fixture) {
    let fingerprint = xampp_toolbox::config_diff::production_fingerprint(&f.production).unwrap();
    std::fs::write(
        f.work
            .join("cutover-wizard")
            .join("preview-production-fingerprint.json"),
        serde_json::to_vec(&fingerprint).unwrap(),
    )
    .unwrap();
}

#[test]
fn automatic_mode_refuses_an_extra_apache_conf_only_production_has() {
    let f = prepared("extra-conf");
    // A conf Apache includes from httpd.conf; the new install has no such file.
    let conf = f.production.join("apache/conf/extra");
    std::fs::create_dir_all(&conf).unwrap();
    // The new install has Apache too, just not this file or the Include.
    let preview_conf = f.work.join("cutover-wizard/promotion-preview/9.9.9/apache/conf");
    std::fs::create_dir_all(&preview_conf).unwrap();
    std::fs::write(preview_conf.join("httpd.conf"), "Listen 80
").unwrap();
    std::fs::write(
        f.production.join("apache/conf/httpd.conf"),
        "Include conf/extra/httpd-mysites.conf\n",
    )
    .unwrap();
    std::fs::write(conf.join("httpd-mysites.conf"), "<VirtualHost *:80>\nServerName shop.test\n</VirtualHost>\n").unwrap();
    record_preview_fingerprint(&f);
    xampp_toolbox::cutover_wizard::refresh_config_differences(&load_session(&f.work).unwrap()).unwrap();
    let error = start_cutover(&f.work, None, &Secrets::default(), false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("httpd-mysites.conf")
            && error.contains("Advanced mode")
            && error.contains("Nothing was stopped"),
        "{error}"
    );
}

#[test]
fn automatic_mode_refuses_settings_in_production_php_ini_the_new_install_would_drop() {
    let f = prepared("php-ini");
    let preview = f.work.join("cutover-wizard/promotion-preview/9.9.9");
    for (root, text) in [
        (&f.production, "[PHP]\nmemory_limit=512M\nextension=intl\n"),
        (&preview, "[PHP]\nmemory_limit=128M\n"),
    ] {
        std::fs::create_dir_all(root.join("php")).unwrap();
        std::fs::write(root.join("php/php.ini"), text).unwrap();
    }
    record_preview_fingerprint(&f);
    xampp_toolbox::cutover_wizard::refresh_config_differences(&load_session(&f.work).unwrap()).unwrap();
    let error = start_cutover(&f.work, None, &Secrets::default(), false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("settings in your current config files")
            && error.contains("php.ini")
            && error.contains("Nothing was stopped"),
        "{error}"
    );
}

#[test]
fn automatic_mode_refuses_data_format_settings_the_new_my_ini_would_change() {
    let f = prepared("data-format");
    let preview = f.work.join("cutover-wizard/promotion-preview/9.9.9");
    for (root, text) in [
        (&f.production, "[mysqld]\ninnodb_page_size=32K\n"),
        (&preview, "[mysqld]\nport=3306\n"),
    ] {
        std::fs::create_dir_all(root.join("mysql/bin")).unwrap();
        std::fs::write(root.join("mysql/bin/my.ini"), text).unwrap();
    }
    record_preview_fingerprint(&f);
    xampp_toolbox::cutover_wizard::refresh_config_differences(&load_session(&f.work).unwrap()).unwrap();
    let error = start_cutover(&f.work, None, &Secrets::default(), false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("innodb_page_size") && error.contains("Nothing was stopped"),
        "{error}"
    );
}
