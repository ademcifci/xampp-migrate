use super::*;
use crate::discover::ServiceInfo;
use crate::log_viewer::sources::runtime::apache_with_registry;
fn service(f: &Fixture, args: &str) -> ServiceInfo {
    ServiceInfo {
        name: "ApacheFixture".into(),
        state: "Stopped".into(),
        image_path: format!(
            "\"{}\" {args}",
            f.0.join("install/apache/bin/httpd.exe").display()
        ),
    }
}
fn discover(
    f: &Fixture,
    services: &[ServiceInfo],
    saved: Result<Option<Vec<String>>, ()>,
) -> [Source; 2] {
    apache_with_registry(
        &f.roots(),
        &mut ConfigBudget::default(),
        Ok(services),
        |_| saved.clone(),
    )
}

#[test]
fn apache_combines_registry_defaults_and_image_overrides_with_proven_root_and_defines() {
    let f = Fixture::new();
    let base = f.0.join("install/apache");
    f.write("install/apache/conf/selected.conf", "<IfDefine LOGS>\nErrorLog logs/selected.log\nCustomLog logs/access.log combined\n</IfDefine>");
    f.write("install/apache/logs/selected.log", "selected fixture\n");
    f.write("install/apache/logs/access.log", "access fixture\n");
    let saved = vec![
        "-d".into(),
        base.display().to_string(),
        "-f".into(),
        "conf/wrong.conf".into(),
        "-DLOGS".into(),
    ];
    let result = discover(
        &f,
        &[service(
            &f,
            "-k runservice -n ApacheFixture -f conf/selected.conf",
        )],
        Ok(Some(saved)),
    );
    assert_eq!(result[0].status, Status::Available);
    assert!(result[0].files[0].path_label.ends_with("selected.log"));
    assert_eq!(result[1].files.len(), 1);
    assert!(result[0].partial);
}

#[test]
fn apache_command_defines_are_conditions_not_guessed_path_variables() {
    let f = Fixture::new();
    let base = f.0.join("install/apache");
    f.write(
        "install/apache/conf/httpd.conf",
        "<IfDefine LOGDIR>\nErrorLog logs/${LOGDIR}/error.log\n</IfDefine>",
    );
    let result = discover(
        &f,
        &[service(&f, &format!("-d\"{}\" -DLOGDIR", base.display()))],
        Ok(None),
    );
    assert_eq!(result[0].status, Status::Unresolved);
    assert!(result[0].files.is_empty());
    assert!(result[0]
        .notes
        .iter()
        .any(|note| note.contains("unresolved definition")));
}

#[test]
fn apache_file_server_root_overrides_initial_service_root_and_missing_states_survive() {
    let f = Fixture::new();
    let base = f.0.join("install/apache");
    let other = f.0.join("install/other apache");
    f.write("install/other apache/logs/error.log", "fixture\n");
    let config = f.write(
        "install/apache/conf/httpd.conf",
        &format!(
            "ServerRoot \"{}\"\nErrorLog logs/error.log\n",
            other.display()
        ),
    );
    let result = discover(
        &f,
        &[service(
            &f,
            &format!(
                "-k runservice -d\"{}\" -f\"{}\"",
                base.display(),
                config.display()
            ),
        )],
        Ok(None),
    );
    assert_eq!(
        result[0].files[0].candidate.as_ref().unwrap().path(),
        &other.join("logs/error.log")
    );
    let result = discover(
        &f,
        &[service(
            &f,
            &format!("-d\"{}\" -f missing.conf", base.display()),
        )],
        Ok(None),
    );
    assert_eq!(result[0].status, Status::Missing);
    assert!(result[0].files.is_empty());
}

#[test]
fn apache_refuses_ambiguous_unreadable_external_and_unsupported_service_overrides() {
    let f = Fixture::new();
    f.apache("ErrorLog logs/stock.log");
    f.write("install/apache/logs/stock.log", "must not fall back\n");
    let base = f.0.join("install/apache");
    for args in [
        "-k runservice".into(),
        "-f relative.conf".into(),
        "-f C:/outside.conf".into(),
        format!("-d\"{}\" -C \"ErrorLog secret-fixture\"", base.display()),
        format!("-d\"{}\" -n Wrong", base.display()),
        format!("-d\"{}\" -DLOGS=value", base.display()),
    ] {
        let result = discover(&f, &[service(&f, &args)], Ok(None));
        assert_eq!(result[0].status, Status::Unresolved, "{args}");
        assert!(result[0].files.is_empty());
        assert!(!serde_json::to_string(&result)
            .unwrap()
            .contains("secret-fixture"));
    }
    assert!(discover(&f, &[service(&f, "-k runservice")], Err(()))
        .iter()
        .all(|source| source.files.is_empty()));
    assert!(discover(&f, &[service(&f, ""), service(&f, "")], Ok(None))
        .iter()
        .all(|source| source.files.is_empty()));
}
