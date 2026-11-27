//! The step-by-step guide for moving from FileZilla 0.9 to 1.x, written as
//! plain sentences from a [`FileZillaCheck`] so it names this install's own
//! ports, users and folders. XAMPP Toolbox does none of the 1.x steps itself.
use serde::Serialize;

use super::settings09::{DirPermission, User};
use super::{verify, zero_nine_off_problem, FileZillaCheck, DOWNLOAD_URL};

#[derive(Debug, Clone, Serialize)]
pub struct GuideStep {
    /// A stable name for the step: `copy`, `off`, `download`, `install`,
    /// `users`, `check`.
    pub id: &'static str,
    pub title: String,
    pub body: Vec<String>,
    /// Items shown as a list after the body (the users, in step 5).
    pub list: Vec<String>,
    /// Whether the step is finished, for the steps that can be told.
    pub done: Option<bool>,
    /// A link the step points at (the official download page).
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Guide {
    pub steps: Vec<GuideStep>,
}

/// "21", "21 and 990", "21, 990 and 2121".
fn list_words<T: ToString>(items: &[T]) -> String {
    let items: Vec<String> = items.iter().map(ToString::to_string).collect();
    match items.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// What a folder permission allows, in words, e.g.
/// "read, write, delete, create folders, list".
pub fn permission_words(p: &DirPermission) -> String {
    let mut w: Vec<&str> = Vec::new();
    for (on, word) in [
        (p.read, "read"),
        (p.write, "write"),
        (p.delete, "delete"),
        (p.append, "append"),
        (p.create_dirs, "create folders"),
        (p.list, "list"),
    ] {
        if on {
            w.push(word);
        }
    }
    let mut text = if w.is_empty() {
        "no access".to_owned()
    } else {
        w.join(", ")
    };
    if p.subdirs {
        text.push_str(", including subfolders");
    }
    text
}

/// One user as a sentence, e.g.
/// "alice: home C:\ftp\alice (read, write, list); also D:\shared (read, list)".
pub fn user_words(u: &User) -> String {
    let mut text = format!("{}: ", u.name);
    let home = u.dirs.iter().find(|d| d.is_home);
    match home {
        Some(h) => text.push_str(&format!("home {} ({})", h.path, permission_words(h))),
        None => text.push_str("no home folder set"),
    }
    let others: Vec<String> = u
        .dirs
        .iter()
        .filter(|d| !d.is_home)
        .map(|d| format!("{} ({})", d.path, permission_words(d)))
        .collect();
    if !others.is_empty() {
        text.push_str(&format!("; also {}", others.join("; ")));
    }
    if u.dirs.is_empty() {
        text.push_str(" and no folders");
    }
    let mut notes = Vec::new();
    if let Some(g) = &u.group {
        notes.push(format!("in the group {g}"));
    }
    if !u.enabled {
        notes.push("switched off in 0.9".to_owned());
    }
    if !u.has_password {
        notes.push("no password".to_owned());
    }
    if !notes.is_empty() {
        text.push_str(&format!(" ({})", notes.join(", ")));
    }
    text.push('.');
    text
}

pub fn guide(check: &FileZillaCheck) -> Guide {
    let ports = check.ftp_ports();
    let port_text = list_words(&ports);
    let first_port = check.ftp_port;
    let root = check.xampp_root.display();
    let items = verify::after_check(check);
    let v1_installed = !check.v1_services.is_empty();
    let v1_running = check.v1_services.iter().any(|s| s.running == Some(true));
    let mut steps = Vec::new();

    // 1. A copy of the settings.
    let mut body = Vec::new();
    match (&check.saved_copy, check.installed) {
        (Some(p), _) => body.push(format!("Done. A copy is saved in {}.", p.display())),
        (None, false) => body.push(format!(
            "There is no FileZilla 0.9 in {root}, so there is nothing to save."
        )),
        (None, true) => body.push(
            "Not done yet. The copy keeps your users and settings so you can set up 1.x from them. \
             It is kept in XAMPP Toolbox's work folder and made private, because it holds password \
             hashes."
                .to_owned(),
        ),
    }
    if let Some(e) = &check.settings_error {
        body.push(format!(
            "FileZilla's settings file couldn't be read, so this guide can't name your users or \
             ports ({e}). You can still save a copy of the file."
        ));
    }
    steps.push(GuideStep {
        id: "copy",
        title: "Save a copy of your FileZilla 0.9 settings".into(),
        body,
        list: Vec::new(),
        done: check.installed.then_some(check.saved_copy.is_some()),
        url: None,
    });

    // 2. Turn off 0.9.
    let off_problem = zero_nine_off_problem(check);
    let mut body = vec![format!(
        "Turning FileZilla 0.9 off stops it and frees FTP port {port_text} for 1.x. It also stops \
         the XAMPP Control Panel from starting it."
    )];
    match (&off_problem, check.installed) {
        (_, false) => body.push("There is no FileZilla 0.9 to turn off.".into()),
        (None, true) => body.push("Done. FileZilla 0.9 is turned off.".into()),
        (Some(p), true) => body.push(format!("Not done yet. {p}")),
    }
    if let Some(blocked) = &check.turn_off_blocked {
        body.push(format!("Turn off isn't available right now: {blocked}"));
    }
    body.push(format!(
        "Nothing is deleted. FileZilla 0.9 stays in {root}\\FileZillaFTP. A later full XAMPP \
         upgrade brings 0.9.41 back into that folder, so leave it turned off."
    ));
    steps.push(GuideStep {
        id: "off",
        title: "Turn off FileZilla 0.9".into(),
        body,
        list: Vec::new(),
        done: check.installed.then_some(off_problem.is_none()),
        url: None,
    });

    // 3. Download.
    steps.push(GuideStep {
        id: "download",
        title: "Download FileZilla Server 1.x".into(),
        list: Vec::new(),
        body: vec![
            format!("Download it from the official page, {DOWNLOAD_URL}."),
            "XAMPP Toolbox doesn't download or install it.".into(),
            "When the installer asks, choose to install it as a Windows service, and keep the \
             admin port on loopback (127.0.0.1) so only this computer can reach it."
                .into(),
        ],
        done: v1_installed.then_some(true),
        url: Some(DOWNLOAD_URL.into()),
    });

    // 4. Install.
    let mut body = vec![
        "Run the installer and accept its defaults.".to_owned(),
        format!(
            "Make 1.x listen on FTP port {first_port}, the port FileZilla 0.9 used, so your FTP \
             clients keep working without changes."
        ),
    ];
    if ports.len() > 1 {
        body.push(format!(
            "FileZilla 0.9 listened on ports {port_text}; add the others in 1.x if you still need \
             them."
        ));
    }
    if let Some(s) = &check.settings {
        if s.pasv.on {
            match (s.pasv.min, s.pasv.max) {
                (Some(min), Some(max)) => body.push(format!(
                    "FileZilla 0.9 used passive ports {min}-{max}. Set the same range in 1.x, and \
                     keep those ports open in any firewall you use."
                )),
                _ => body.push(
                    "FileZilla 0.9 used its own range of passive ports, but the settings don't \
                     say which. Look in the saved copy and set the same range in 1.x."
                        .into(),
                ),
            }
        }
        if s.ssl.enabled {
            let files = match (&s.ssl.cert, &s.ssl.key) {
                (Some(c), Some(k)) => format!("the certificate {c} and the key {k}"),
                (Some(c), None) => format!("the certificate {c}"),
                _ => "its own certificate".to_owned(),
            };
            body.push(format!(
                "FileZilla 0.9 used TLS with {files}. In 1.x, set up TLS with those files, or \
                 with a new certificate."
            ));
        }
    }
    steps.push(GuideStep {
        id: "install",
        title: "Install it".into(),
        body,
        list: Vec::new(),
        done: v1_installed.then_some(v1_running),
        url: None,
    });

    // 5. Users.
    let mut body = Vec::new();
    let mut list: Vec<String> = Vec::new();
    let users: &[User] = check.settings.as_ref().map_or(&[], |s| s.users.as_slice());
    if check.settings.is_none() {
        body.push(match &check.settings_error {
            Some(_) => "Your users can't be listed because the settings file couldn't be read. \
                        Open the saved copy to see them."
                .to_owned(),
            None => {
                "FileZilla 0.9 has no settings file here, so there are no users to bring across."
                    .to_owned()
            }
        });
    } else if users.is_empty() {
        body.push("Your FileZilla 0.9 has no users, so there's nothing to import.".into());
    } else {
        let copy = check.saved_copy.as_ref().map_or_else(
            || "the copy from step 1".to_owned(),
            |p| p.display().to_string(),
        );
        body.push(format!(
            "First try the import in the 1.x administration program (FileZilla Server 1.9 or \
             later can import a 0.9 configuration), using the saved copy at {copy}. Imports from \
             old 0.9 files don't always work, and the result needs checking."
        ));
        if let Some(s) = &check.settings {
            if !s.groups.is_empty() {
                body.push(format!(
                    "Groups in 0.9: {}. Create each group in 1.x and put its users in it again. A user in a group may also get folders from the group's own settings; look in the saved copy.",
                    s.groups.join(", ")
                ));
            }
        }
        body.push(
            "FileZilla 0.9.41 stored passwords in a form 1.x can't use, so set a new password for each user."
                .into(),
        );
        body.push(
            "If the import doesn't work, create these users in 1.x yourself. This is what 0.9 had:"
                .into(),
        );
        list = users.iter().map(user_words).collect();
    }
    steps.push(GuideStep {
        id: "users",
        title: "Bring your users across".into(),
        body,
        list,
        done: None,
        url: None,
    });

    // 6. Check.
    steps.push(GuideStep {
        id: "check",
        title: "Check the result".into(),
        list: Vec::new(),
        body: vec![
            format!(
                "Choose Check the result. It checks that a copy of the 0.9 settings is saved, \
                 that FileZilla 0.9 is turned off, that a FileZilla Server 1.x service is running, \
                 and that FTP port {first_port} answers with a greeting that isn't 0.9's."
            ),
            "It only looks. It doesn't log in or change anything.".into(),
        ],
        done: Some(verify::is_migrated(&items)),
        url: None,
    });
    Guide { steps }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component_power::ServiceSummary;
    use crate::component_service::StartType;
    use crate::filezilla_update::settings09;
    use crate::filezilla_update::V1Service;
    use std::path::PathBuf;

    fn base(settings: Option<settings09::Settings09>) -> FileZillaCheck {
        FileZillaCheck {
            xampp_root: PathBuf::from(r"D:\xampp"),
            installed: true,
            version: Some("0.9.41".into()),
            services: vec![],
            control_panel_processes: vec![],
            autostart: Some("0".into()),
            power_state: None,
            turn_off_blocked: None,
            ftp_port: settings
                .as_ref()
                .and_then(|s| s.ftp_ports.first().copied())
                .unwrap_or(21),
            settings,
            settings_error: None,
            v1_services: vec![],
            v1_settings_dir: None,
            saved_copy: None,
            ftp_banner: None,
            ftp_holder: verify::PortHolder::Unknown,
        }
    }

    fn text(g: &Guide, id: &str) -> String {
        let s = g.steps.iter().find(|s| s.id == id).unwrap();
        s.body
            .iter()
            .chain(s.list.iter())
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    }

    const CONFIGURED: &str = r#"<FileZillaServer><Settings>
        <Item name="Serverports">2121</Item>
        <Item name="Use custom PASV ports">1</Item>
        <Item name="Custom PASV min port">50000</Item>
        <Item name="Custom PASV max port">50100</Item>
        <Item name="Enable SSL">1</Item>
        <Item name="SSL Certificate file">C:\certs\ftp.pem</Item>
        <Item name="SSL Key file">C:\certs\ftp.key</Item>
      </Settings>
      <Groups><Group Name="staff"/></Groups>
      <Users><User Name="alice">
        <Option Name="Pass">abc</Option><Option Name="Group">staff</Option>
        <Permissions>
          <Permission Dir="C:\ftp\alice">
            <Option Name="FileRead">1</Option><Option Name="FileWrite">1</Option>
            <Option Name="FileDelete">1</Option><Option Name="DirCreate">1</Option>
            <Option Name="DirList">1</Option><Option Name="IsHome">1</Option>
          </Permission>
          <Permission Dir="D:\shared">
            <Option Name="FileRead">1</Option><Option Name="DirList">1</Option>
          </Permission>
        </Permissions></User></Users></FileZillaServer>"#;

    #[test]
    fn six_steps_in_order() {
        let g = guide(&base(settings09::parse("<FileZillaServer/>").ok()));
        let ids: Vec<&str> = g.steps.iter().map(|s| s.id).collect();
        assert_eq!(
            ids,
            ["copy", "off", "download", "install", "users", "check"]
        );
        assert_eq!(
            g.steps[0].title,
            "Save a copy of your FileZilla 0.9 settings"
        );
        assert_eq!(g.steps[1].title, "Turn off FileZilla 0.9");
        assert_eq!(g.steps[2].title, "Download FileZilla Server 1.x");
        assert_eq!(g.steps[5].title, "Check the result");
    }

    #[test]
    fn no_users_says_nothing_to_import() {
        let g = guide(&base(settings09::parse("<FileZillaServer/>").ok()));
        assert_eq!(
            text(&g, "users"),
            "Your FileZilla 0.9 has no users, so there's nothing to import."
        );
        assert!(text(&g, "install").contains("FTP port 21"));
        assert!(!text(&g, "install").contains("passive"));
        assert!(!text(&g, "install").contains("TLS"));
    }

    #[test]
    fn users_are_listed_with_permissions_in_words() {
        let mut c = base(settings09::parse(CONFIGURED).ok());
        c.saved_copy = Some(PathBuf::from(r"D:\work\filezilla-migration\settings-1"));
        let g = guide(&c);
        let users = text(&g, "users");
        assert!(users.contains(
            r"alice: home C:\ftp\alice (read, write, delete, create folders, list); also D:\shared (read, list) (in the group staff)."
        ), "{users}");
        assert!(users.contains(r"D:\work\filezilla-migration\settings-1"));
        assert!(users.contains("1.9 or later"));
        assert!(users.contains("set a new password for each user"));
        assert!(users.contains("Groups in 0.9: staff"));
        assert_eq!(g.steps[0].done, Some(true));
        assert!(text(&g, "copy").contains(r"settings-1"));
    }

    #[test]
    fn pasv_and_tls_and_the_port_are_named() {
        let g = guide(&base(settings09::parse(CONFIGURED).ok()));
        let install = text(&g, "install");
        assert!(install.contains("listen on FTP port 2121"));
        assert!(install.contains("passive ports 50000-50100"));
        assert!(install.contains(r"certificate C:\certs\ftp.pem and the key C:\certs\ftp.key"));
        assert!(text(&g, "off").contains("FTP port 2121"));
    }

    #[test]
    fn step_two_follows_the_turn_off_state() {
        let mut c = base(settings09::parse("<FileZillaServer/>").ok());
        let g = guide(&c);
        assert_eq!(g.steps[1].done, Some(true));
        assert!(text(&g, "off").contains(r"stays in D:\xampp\FileZillaFTP"));
        assert!(text(&g, "off").contains("brings 0.9.41 back"));
        c.services = vec![ServiceSummary {
            name: "FileZillaServer".into(),
            start_type: Some(StartType::Automatic),
            running: Some(true),
        }];
        let g = guide(&c);
        assert_eq!(g.steps[1].done, Some(false));
        assert!(text(&g, "off").contains("Not done yet. Its service FileZillaServer is running"));
    }

    #[test]
    fn download_step_names_only_the_official_link() {
        let g = guide(&base(None));
        let s = &g.steps[2];
        assert_eq!(s.url.as_deref(), Some(DOWNLOAD_URL));
        assert!(s
            .body
            .join(" ")
            .contains("XAMPP Toolbox doesn't download or install it."));
        assert!(s.body.join(" ").contains("loopback"));
        assert_eq!(s.done, None);
    }

    #[test]
    fn the_last_step_is_done_only_when_migrated() {
        let mut c = base(settings09::parse("<FileZillaServer/>").ok());
        assert_eq!(guide(&c).steps[5].done, Some(false));
        c.v1_services = vec![V1Service {
            name: "filezilla-server".into(),
            start_type: Some(StartType::Automatic),
            running: Some(true),
            image_path: "x".into(),
            version: None,
        }];
        c.ftp_banner = Some("220 FileZilla Server 1.12.6".into());
        let g = guide(&c);
        assert_eq!(g.steps[5].done, Some(true));
        assert_eq!(g.steps[2].done, Some(true));
    }

    #[test]
    fn an_unreadable_settings_file_is_explained() {
        let mut c = base(None);
        c.settings_error = Some("the settings file isn't valid XML".into());
        let g = guide(&c);
        assert!(text(&g, "copy").contains("couldn't be read"));
        assert!(text(&g, "users").contains("can't be listed"));
    }

    #[test]
    fn list_words_reads_naturally() {
        assert_eq!(list_words(&[21]), "21");
        assert_eq!(list_words(&[21, 990]), "21 and 990");
        assert_eq!(list_words(&[21, 990, 2121]), "21, 990 and 2121");
    }
}
