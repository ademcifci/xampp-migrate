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
        accept_weak_baseline: false,
        carry_mailpit_messages: false,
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
    record_preview_fingerprint(&f);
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
    record_preview_fingerprint(&f);
    xampp_toolbox::cutover_wizard::refresh_config_differences(&load_session(&f.work).unwrap())
        .unwrap();
    let error = start_cutover(&f.work, None, &Secrets::default(), false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("sendmail/sendmail.ini")
            && error.contains("1 item and 0 groups need your choice")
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
    // Only Assembly preview establishes this baseline. A display refresh
    // must not update it, even in a test fixture.
    let preview = f.work.join("cutover-wizard/promotion-preview/9.9.9");
    let report = xampp_toolbox::config_diff::compare(&f.production, &preview);
    xampp_toolbox::config_diff::save(
        &report,
        &f.work.join("cutover-wizard/config-differences.json"),
    )
    .unwrap();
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
    let preview_conf = f
        .work
        .join("cutover-wizard/promotion-preview/9.9.9/apache/conf");
    std::fs::create_dir_all(&preview_conf).unwrap();
    std::fs::write(
        preview_conf.join("httpd.conf"),
        "Listen 80
",
    )
    .unwrap();
    std::fs::write(
        f.production.join("apache/conf/httpd.conf"),
        "Include conf/extra/httpd-mysites.conf\n",
    )
    .unwrap();
    std::fs::write(
        conf.join("httpd-mysites.conf"),
        "<VirtualHost *:80>\nServerName shop.test\n</VirtualHost>\n",
    )
    .unwrap();
    record_preview_fingerprint(&f);
    xampp_toolbox::cutover_wizard::refresh_config_differences(&load_session(&f.work).unwrap())
        .unwrap();
    let error = start_cutover(&f.work, None, &Secrets::default(), false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("httpd-mysites.conf")
            && error.contains("2 items and 0 groups need your choice")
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
    xampp_toolbox::cutover_wizard::refresh_config_differences(&load_session(&f.work).unwrap())
        .unwrap();
    let error = start_cutover(&f.work, None, &Secrets::default(), false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("1 item and 0 groups need your choice")
            && error.contains("memory_limit")
            && !error.contains("Enable PHP extension intl")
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
    xampp_toolbox::cutover_wizard::refresh_config_differences(&load_session(&f.work).unwrap())
        .unwrap();
    let error = start_cutover(&f.work, None, &Secrets::default(), false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("innodb_page_size")
            && error.contains("1 item and 0 groups need your choice"),
        "{error}"
    );
    // Once every item is decided (here: left alone), the my.ini data-format
    // check still refuses before anything is stopped.
    leave_everything(&f);
    let error = start_cutover(&f.work, None, &Secrets::default(), false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("innodb_page_size")
            && error.contains("depend on")
            && error.contains("Nothing was stopped"),
        "{error}"
    );
}

/// Records "leave it" for everything the upgrade would drop, as the review
/// page's choices do.
fn leave_everything(f: &Fixture) {
    let preview = f.work.join("cutover-wizard/promotion-preview/9.9.9");
    let mut decisions = xampp_toolbox::carry_forward::Decisions::default();
    for c in xampp_toolbox::carry_forward::plan(&f.production, &preview).unwrap() {
        decisions
            .choices
            .insert(c.id, xampp_toolbox::carry_forward::Choice::Leave);
    }
    xampp_toolbox::carry_forward::save_decisions(&f.work, &decisions).unwrap();
}

#[test]
fn reading_the_results_never_reuses_a_leave_decision_for_new_mail() {
    let f = prepared("display-drift");
    let preview = f.work.join("cutover-wizard/promotion-preview/9.9.9");
    for root in [&f.production, &preview] {
        std::fs::create_dir_all(root.join("MercuryMail")).unwrap();
        std::fs::write(root.join("MercuryMail/mercury.ini"), "stock").unwrap();
    }
    let mail = f.production.join("MercuryMail/MAIL/user");
    std::fs::create_dir_all(&mail).unwrap();
    std::fs::write(mail.join("old.msg"), "old mail").unwrap();
    record_preview_fingerprint(&f);
    leave_everything(&f);
    std::fs::write(mail.join("new.msg"), "new mail after review").unwrap();
    xampp_toolbox::cutover_wizard::refresh_config_differences(&load_session(&f.work).unwrap())
        .unwrap();
    let error = start_cutover(&f.work, None, &Secrets::default(), false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("contents changed") && error.contains("Nothing was stopped"),
        "{error}"
    );
    assert!(load_run(&f.work).unwrap().unwrap().cutover.is_none());
}

#[test]
fn automatic_mode_requires_one_choice_per_vendor_folder_and_none_for_old_binaries() {
    let f = prepared("routine-folder");
    let preview = f.work.join("cutover-wizard/promotion-preview/9.9.9");
    std::fs::create_dir_all(f.production.join("php/pear/legacy")).unwrap();
    std::fs::create_dir_all(f.production.join("php/ext")).unwrap();
    std::fs::create_dir_all(preview.join("php")).unwrap();
    std::fs::write(f.production.join("php/ext/old.dll"), "old binary").unwrap();
    for name in ["one.php", "two.php"] {
        let path = f.production.join("php/pear/legacy").join(name);
        std::fs::write(&path, "vendor").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))
            .unwrap();
    }
    record_preview_fingerprint(&f);
    xampp_toolbox::cutover_wizard::refresh_config_differences(&load_session(&f.work).unwrap())
        .unwrap();
    let error = start_cutover(&f.work, None, &Secrets::default(), false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("0 items and 1 group need your choice"),
        "{error}"
    );
    assert!(error.contains("Nothing was stopped"), "{error}");
    let candidates = xampp_toolbox::carry_forward::plan(&f.production, &preview).unwrap();
    let decisions = xampp_toolbox::carry_forward::Decisions {
        choices: candidates
            .iter()
            .filter(|c| c.tier == xampp_toolbox::carry_forward::Tier::Routine)
            .map(|c| (c.id.clone(), xampp_toolbox::carry_forward::Choice::Leave))
            .collect(),
        ..Default::default()
    };
    assert_eq!(decisions.choices.len(), 2);
    xampp_toolbox::carry_forward::save_decisions(&f.work, &decisions).unwrap();
    let outcome = start_cutover(&f.work, None, &Secrets::default(), false, true).unwrap();
    assert_eq!(outcome, CutoverOutcome::Rehearsed);
}

#[test]
fn automatic_mode_goes_ahead_once_every_dropped_item_has_a_decision() {
    let f = prepared("decided");
    std::fs::create_dir_all(f.production.join("projects")).unwrap();
    std::fs::write(f.production.join("projects/app.txt"), "mine").unwrap();
    std::fs::create_dir_all(f.production.join("php")).unwrap();
    std::fs::write(
        f.production.join("php/php.ini"),
        "[PHP]
extension=intl
",
    )
    .unwrap();
    let preview = f.work.join("cutover-wizard/promotion-preview/9.9.9");
    std::fs::create_dir_all(preview.join("php")).unwrap();
    std::fs::write(
        preview.join("php/php.ini"),
        "[PHP]
;extension=intl
",
    )
    .unwrap();
    record_preview_fingerprint(&f);
    xampp_toolbox::cutover_wizard::refresh_config_differences(&load_session(&f.work).unwrap())
        .unwrap();
    let error = start_cutover(&f.work, None, &Secrets::default(), false, true)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("1 item and 0 groups need your choice")
            && error.contains("projects/")
            && !error.contains("Enable PHP extension intl"),
        "{error}"
    );
    leave_everything(&f);
    let outcome = start_cutover(&f.work, None, &Secrets::default(), false, true).unwrap();
    assert_eq!(outcome, CutoverOutcome::Rehearsed);
}

/// A session whose baseline was just captured, as the cutover step leaves it.
fn captured_baseline(
    f: &Fixture,
    weak: bool,
    db_ok: bool,
) -> xampp_toolbox::cutover_wizard::CutoverWizardSession {
    let mut session = load_session(&f.work).unwrap();
    session.history.push(StepRecord {
        step: WizardStepId::CaptureHealthBaseline,
        outcome: StepOutcome::Completed,
        at: Utc::now(),
        summary: "fixture".into(),
        report_path: None,
    });
    session.health_baseline_weak = weak;
    session.health_baseline_db_ok = db_ok;
    save_session(&mut session).unwrap();
    session
}

fn run_accepting(f: &Fixture, accept: bool) -> AutopilotRun {
    let mut run = load_run(&f.work).unwrap().unwrap();
    run.inputs.accept_weak_baseline = accept;
    run
}

#[test]
fn a_weak_baseline_is_acknowledged_only_when_the_person_chose_to_go_ahead() {
    let f = prepared("weak-baseline");
    std::fs::create_dir_all(f.work.join("cutover-wizard")).unwrap();
    xampp_toolbox::health::save_extra_health_urls(&f.work, &["http://127.0.0.1/app/".into()])
        .unwrap();

    // No sites answered, MariaDB did, addresses listed: acknowledged if chosen.
    let mut session = captured_baseline(&f, true, true);
    assert!(
        !xampp_toolbox::autopilot::acknowledge_weak_baseline_if_chosen(
            &run_accepting(&f, false),
            &mut session
        )
    );
    assert!(!session.weak_baseline_acknowledged);
    assert!(
        xampp_toolbox::autopilot::acknowledge_weak_baseline_if_chosen(
            &run_accepting(&f, true),
            &mut session
        )
    );
    assert!(session.weak_baseline_acknowledged);

    // The sites answered but MariaDB didn't: acknowledged too, no addresses needed.
    xampp_toolbox::health::save_extra_health_urls(&f.work, &[]).unwrap();
    let mut session = captured_baseline(&f, false, false);
    assert!(
        xampp_toolbox::autopilot::acknowledge_weak_baseline_if_chosen(
            &run_accepting(&f, true),
            &mut session
        )
    );

    // A sound baseline needs nothing.
    let mut session = captured_baseline(&f, false, true);
    assert!(
        !xampp_toolbox::autopilot::acknowledge_weak_baseline_if_chosen(
            &run_accepting(&f, true),
            &mut session
        )
    );
}

#[test]
fn the_choice_to_go_ahead_never_covers_a_broken_database_with_no_working_sites() {
    let f = prepared("weak-and-down");
    xampp_toolbox::health::save_extra_health_urls(&f.work, &["http://127.0.0.1/app/".into()])
        .unwrap();
    // Nothing answered at all: not something to wave through.
    let mut session = captured_baseline(&f, true, false);
    assert!(
        !xampp_toolbox::autopilot::acknowledge_weak_baseline_if_chosen(
            &run_accepting(&f, true),
            &mut session
        )
    );
    assert!(!session.weak_baseline_acknowledged);
}

#[test]
fn upgrade_preferences_are_saved_in_the_run_before_the_upgrade_starts() {
    let f = prepared("preferences");
    xampp_toolbox::autopilot::set_upgrade_preferences(
        &f.work,
        vec!["  http://127.0.0.1/app/ ".into(), "".into()],
        true,
    )
    .unwrap();
    let run = load_run(&f.work).unwrap().unwrap();
    assert_eq!(run.inputs.extra_health_urls, ["http://127.0.0.1/app/"]);
    assert!(run.inputs.accept_weak_baseline);
}
