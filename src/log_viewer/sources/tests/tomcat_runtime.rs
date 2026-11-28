use super::*;
use crate::discover::ServiceInfo;
use crate::log_viewer::sources::runtime::tomcat_with_registry;
use std::collections::HashMap;

fn service(f: &Fixture) -> ServiceInfo {
    ServiceInfo {
        name: "TomcatFixture".into(),
        state: "Stopped".into(),
        image_path: format!(
            "\"{}\" //RS//TomcatFixture",
            f.0.join("install/tomcat/bin/tomcat9.exe").display()
        ),
    }
}
fn settings(f: &Fixture) -> HashMap<String, Vec<String>> {
    let base = f.0.join("install/custom tomcat");
    let config = f.write("install/custom tomcat/custom.properties", "handlers=1catalina.org.apache.juli.AsyncFileHandler,2localhost.org.apache.juli.AsyncFileHandler\n1catalina.org.apache.juli.AsyncFileHandler.directory=${catalina.base}/logs\n1catalina.org.apache.juli.AsyncFileHandler.prefix=catalina.\n2localhost.org.apache.juli.AsyncFileHandler.directory=${catalina.base}/logs\n2localhost.org.apache.juli.AsyncFileHandler.prefix=localhost.\n");
    f.write(
        "install/custom tomcat/logs/catalina.2026-11-28.log",
        "custom catalina\n",
    );
    f.write(
        "install/custom tomcat/logs/localhost.2026-11-28.log",
        "custom localhost\n",
    );
    HashMap::from([
        ("Mode".into(), vec!["jvm".into()]),
        (
            "Class".into(),
            vec!["org.apache.catalina.startup.Bootstrap".into()],
        ),
        ("Params".into(), vec!["start".into()]),
        (
            "Options".into(),
            vec![
                format!("-Dcatalina.base={}", base.display()),
                format!("-Djava.util.logging.config.file={}", config.display()),
                "-Djava.util.logging.manager=org.apache.juli.ClassLoaderLogManager".into(),
            ],
        ),
        (
            "Options9".into(),
            vec!["--add-opens=java.base/java.lang=ALL-UNNAMED".into()],
        ),
    ])
}
fn source(
    f: &Fixture,
    id: SourceId,
    services: Result<&[ServiceInfo], ()>,
    values: &HashMap<String, Vec<String>>,
    failed: bool,
) -> Source {
    let mut result = Source::new(id);
    tomcat_with_registry(
        &f.roots(),
        &mut ConfigBudget::default(),
        &mut result,
        services,
        |_, _, name, _| {
            if failed {
                Err(())
            } else {
                Ok(values.get(name).cloned())
            }
        },
    );
    result
}

#[test]
fn procrun_jvm_options_select_custom_juli_config_and_catalina_base_for_both_streams() {
    let f = Fixture::new();
    let values = settings(&f);
    for (id, name) in [
        (SourceId::TomcatCatalina, "catalina.2026-11-28.log"),
        (SourceId::TomcatLocalhost, "localhost.2026-11-28.log"),
    ] {
        let result = source(&f, id, Ok(&[service(&f)]), &values, false);
        assert_eq!(result.status, Status::Available);
        assert_eq!(result.files.len(), 1);
        assert!(result.files[0].path_label.ends_with(name));
        assert!(result.files[0].path_label.contains("custom tomcat"));
        assert!(result.partial);
    }
    for executable in ["tomcat10.exe", "tomcat11.exe"] {
        let mut alternate = service(&f);
        alternate.image_path = alternate.image_path.replace("tomcat9.exe", executable);
        assert_eq!(
            source(
                &f,
                SourceId::TomcatCatalina,
                Ok(&[alternate]),
                &values,
                false
            )
            .status,
            Status::Available
        );
    }
}

#[test]
fn tomcat_refuses_ambiguous_services_and_unreadable_or_overriding_runtime_configuration() {
    let f = Fixture::new();
    let values = settings(&f);
    let registered = service(&f);
    assert_eq!(
        source(
            &f,
            SourceId::TomcatCatalina,
            Ok(&[registered.clone(), registered.clone()]),
            &values,
            false
        )
        .status,
        Status::Unresolved
    );
    assert_eq!(
        source(
            &f,
            SourceId::TomcatCatalina,
            Ok(std::slice::from_ref(&registered)),
            &values,
            true
        )
        .status,
        Status::Unresolved
    );
    let mut override_command = registered.clone();
    override_command
        .image_path
        .push_str(" --JvmOptions=-Dcatalina.base=secret-fixture");
    let result = source(
        &f,
        SourceId::TomcatCatalina,
        Ok(&[override_command]),
        &values,
        false,
    );
    assert!(result.files.is_empty());
    assert!(!serde_json::to_string(&result)
        .unwrap()
        .contains("secret-fixture"));
    for (name, new_values) in [
        ("Mode", vec!["exe".into()]),
        ("Class", vec!["custom.Main".into()]),
        ("Params", vec!["other".into()]),
        (
            "Environment",
            vec!["JAVA_TOOL_OPTIONS=secret-fixture".into()],
        ),
        ("Options9", vec!["-Dcatalina.base=C:/elsewhere".into()]),
        ("Options", vec!["-javaagent:secret-fixture".into()]),
        (
            "Options",
            vec!["-Djava.util.logging.manager=custom.Manager".into()],
        ),
    ] {
        let mut changed = values.clone();
        changed.insert(name.into(), new_values);
        let result = source(
            &f,
            SourceId::TomcatCatalina,
            Ok(std::slice::from_ref(&registered)),
            &changed,
            false,
        );
        assert_eq!(result.status, Status::Unresolved, "{name}");
        assert!(result.files.is_empty());
        assert!(!serde_json::to_string(&result)
            .unwrap()
            .contains("secret-fixture"));
    }
}

#[test]
fn tomcat_keeps_missing_disabled_and_external_config_states_explicit() {
    let f = Fixture::new();
    let mut values = settings(&f);
    let options = values.get_mut("Options").unwrap();
    options[1] = format!(
        "-Djava.util.logging.config.file={}",
        f.0.join("install/missing.properties").display()
    );
    assert_eq!(
        source(
            &f,
            SourceId::TomcatCatalina,
            Ok(&[service(&f)]),
            &values,
            false
        )
        .status,
        Status::Missing
    );
    values.get_mut("Options").unwrap()[1] = format!(
        "-Djava.util.logging.config.file={}",
        f.0.join("outside.properties").display()
    );
    assert_eq!(
        source(
            &f,
            SourceId::TomcatCatalina,
            Ok(&[service(&f)]),
            &values,
            false
        )
        .status,
        Status::Unresolved
    );
    let off = f.write(
        "install/off.properties",
        "handlers=java.util.logging.ConsoleHandler\n",
    );
    values.get_mut("Options").unwrap()[1] =
        format!("-Djava.util.logging.config.file={}", off.display());
    assert_eq!(
        source(
            &f,
            SourceId::TomcatCatalina,
            Ok(&[service(&f)]),
            &values,
            false
        )
        .status,
        Status::Disabled
    );
    for services in [Ok(&[][..]), Err(())] {
        let result = source(&f, SourceId::TomcatCatalina, services, &values, false);
        assert!(result
            .notes
            .iter()
            .any(|note| note.contains("unverified") || note.contains("unavailable")));
    }
}
