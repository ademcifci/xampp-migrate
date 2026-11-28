//! A read-only, size-capped reader for FileZilla Server 0.9's
//! `FileZilla Server.xml`. It keeps what a person needs to set up 1.x the same
//! way (ports, passive ports, TLS files, users, folders and what they may do)
//! and never keeps a password hash: a user only records `has_password`.
//!
//! The XML reader is small on purpose. 0.9 writes a plain, well-formed
//! document, and the repo has no XML dependency to lean on.
use serde::Serialize;

/// Larger files are refused; a real settings file is a few kilobytes.
pub const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Pasv {
    pub on: bool,
    pub min: Option<u16>,
    pub max: Option<u16>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Tls {
    pub enabled: bool,
    pub cert: Option<String>,
    pub key: Option<String>,
    pub explicit_allowed: bool,
    pub explicit_forced: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DirPermission {
    pub path: String,
    pub read: bool,
    pub write: bool,
    pub delete: bool,
    pub append: bool,
    pub create_dirs: bool,
    pub list: bool,
    pub subdirs: bool,
    pub is_home: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct User {
    pub name: String,
    pub group: Option<String>,
    pub enabled: bool,
    /// Whether a password is set. The hash itself is never kept.
    pub has_password: bool,
    pub home_dir: Option<String>,
    pub dirs: Vec<DirPermission>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Settings09 {
    pub ftp_ports: Vec<u16>,
    pub admin_port: u16,
    /// Empty when the file doesn't set them.
    pub admin_bindings: Vec<String>,
    pub ip_bindings: Vec<String>,
    pub pasv: Pasv,
    pub ssl: Tls,
    pub groups: Vec<String>,
    pub users: Vec<User>,
}

// ---- a tiny XML tree ---------------------------------------------------------

#[derive(Debug, Default)]
struct Node {
    name: String,
    attrs: Vec<(String, String)>,
    text: String,
    children: Vec<Node>,
}

impl Node {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
    fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }
    fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.children.iter().filter(move |c| c.name == name)
    }
    /// `<Option Name="x">value</Option>` child.
    fn option(&self, name: &str) -> Option<&str> {
        self.children_named("Option")
            .find(|o| o.attr("Name") == Some(name))
            .map(|o| o.text.trim())
    }
}

fn decode(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let ch = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16)
                .ok()
                .and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn bad(msg: &str) -> String {
    format!("the settings file isn't valid XML ({msg})")
}

fn attach(stack: &mut [Node], root: &mut Option<Node>, node: Node) -> Result<(), String> {
    match stack.last_mut() {
        Some(parent) => parent.children.push(node),
        None => {
            if root.replace(node).is_some() {
                return Err(bad("more than one top-level element"));
            }
        }
    }
    Ok(())
}

fn parse_xml(text: &str) -> Result<Node, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut stack: Vec<Node> = Vec::new();
    let mut root: Option<Node> = None;
    let mut pos = 0usize;
    while pos < text.len() {
        let rest = &text[pos..];
        let Some(lt) = rest.find('<') else {
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&decode(rest));
            }
            break;
        };
        if lt > 0 {
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&decode(&rest[..lt]));
            }
        }
        let tag = &rest[lt..];
        if let Some(body) = tag.strip_prefix("<!--") {
            let end = body
                .find("-->")
                .ok_or_else(|| bad("an unterminated comment"))?;
            pos += lt + 4 + end + 3;
            continue;
        }
        if let Some(body) = tag.strip_prefix("<![CDATA[") {
            let end = body
                .find("]]>")
                .ok_or_else(|| bad("an unterminated CDATA section"))?;
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&body[..end]);
            }
            pos += lt + 9 + end + 3;
            continue;
        }
        if tag.starts_with("<?") || tag.starts_with("<!") {
            let end = tag
                .find('>')
                .ok_or_else(|| bad("an unterminated declaration"))?;
            pos += lt + end + 1;
            continue;
        }
        // An ordinary tag; '>' inside a quoted attribute value is allowed.
        let mut quote: Option<char> = None;
        let mut end = None;
        for (i, c) in tag.char_indices().skip(1) {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (None, '"' | '\'') => quote = Some(c),
                (None, '>') => {
                    end = Some(i);
                    break;
                }
                _ => {}
            }
        }
        let end = end.ok_or_else(|| bad("an unterminated tag"))?;
        let inner = &tag[1..end];
        pos += lt + end + 1;
        if let Some(name) = inner.strip_prefix('/') {
            let node = stack
                .pop()
                .ok_or_else(|| bad("a closing tag with no opening tag"))?;
            if node.name != name.trim() {
                return Err(bad(&format!(
                    "<{}> is closed by </{}>",
                    node.name,
                    name.trim()
                )));
            }
            attach(&mut stack, &mut root, node)?;
            continue;
        }
        let self_closing = inner.ends_with('/');
        let inner = inner.strip_suffix('/').unwrap_or(inner);
        let node = parse_open_tag(inner)?;
        if self_closing {
            attach(&mut stack, &mut root, node)?;
        } else {
            if stack.len() >= MAX_DEPTH {
                return Err(bad("elements nested too deeply"));
            }
            if stack.is_empty() && root.is_some() {
                return Err(bad("more than one top-level element"));
            }
            stack.push(node);
        }
    }
    if let Some(open) = stack.last() {
        return Err(bad(&format!("<{}> is never closed", open.name)));
    }
    root.ok_or_else(|| bad("no elements found"))
}

fn parse_open_tag(inner: &str) -> Result<Node, String> {
    let inner = inner.trim();
    let name_end = inner
        .find(|c: char| c.is_whitespace())
        .unwrap_or(inner.len());
    let name = &inner[..name_end];
    if name.is_empty() {
        return Err(bad("an empty tag name"));
    }
    let mut node = Node {
        name: name.to_owned(),
        ..Node::default()
    };
    let mut rest = inner[name_end..].trim_start();
    while !rest.is_empty() {
        let eq = rest
            .find('=')
            .ok_or_else(|| bad("an attribute without a value"))?;
        let key = rest[..eq].trim().to_owned();
        let after = rest[eq + 1..].trim_start();
        let q = after
            .chars()
            .next()
            .filter(|c| *c == '"' || *c == '\'')
            .ok_or_else(|| bad("an unquoted attribute value"))?;
        let body = &after[1..];
        let close = body
            .find(q)
            .ok_or_else(|| bad("an unterminated attribute value"))?;
        node.attrs.push((key, decode(&body[..close])));
        rest = body[close + 1..].trim_start();
    }
    Ok(node)
}

// ---- the settings --------------------------------------------------------------

fn flag(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim() == "1")
}

fn words(value: &str) -> Vec<String> {
    value
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn port(value: Option<&str>) -> Option<u16> {
    value?.trim().parse::<u16>().ok().filter(|p| *p != 0)
}

fn dir_permission(node: &Node) -> DirPermission {
    DirPermission {
        path: node.attr("Dir").unwrap_or("").to_owned(),
        read: flag(node.option("FileRead")),
        write: flag(node.option("FileWrite")),
        delete: flag(node.option("FileDelete")),
        append: flag(node.option("FileAppend")),
        create_dirs: flag(node.option("DirCreate")),
        list: flag(node.option("DirList")),
        subdirs: flag(node.option("DirSubdirs")),
        is_home: flag(node.option("IsHome")),
    }
}

fn user(node: &Node) -> User {
    let dirs: Vec<DirPermission> = node
        .child("Permissions")
        .map(|p| p.children_named("Permission").map(dir_permission).collect())
        .unwrap_or_default();
    User {
        name: node.attr("Name").unwrap_or("").to_owned(),
        group: non_empty(node.option("Group")),
        enabled: node.option("Enabled").is_none_or(|v| v.trim() != "0"),
        has_password: node.option("Pass").is_some_and(|p| !p.is_empty()),
        home_dir: dirs.iter().find(|d| d.is_home).map(|d| d.path.clone()),
        dirs,
    }
}

/// Read the 0.9 logging flags without keeping user or password fields.
pub(crate) fn logging_enabled(text: &str) -> Result<bool, String> {
    let root = parse_xml(text)?;
    if root.name != "FileZillaServer" {
        return Err("Not a FileZilla Server 0.9 configuration".into());
    }
    let item = |name: &str| -> Option<&str> {
        root.child("Settings")?
            .children_named("Item")
            .find(|item| item.attr("name") == Some(name))
            .map(|item| item.text.trim())
    };
    if !matches!(item("Logfile type"), None | Some("0" | "1")) {
        return Err("Unsupported FileZilla 0.9 logfile type".into());
    }
    match item("Enable logging") {
        None | Some("0") => Ok(false),
        Some("1") => Ok(true),
        _ => Err("Unresolved FileZilla 0.9 logging flag".into()),
    }
}

/// Parses the text of a `FileZilla Server.xml`. Missing items take 0.9's
/// defaults: FTP port 21, admin port 14147, custom passive ports off, TLS off.
pub fn parse(text: &str) -> Result<Settings09, String> {
    let root = parse_xml(text)?;
    if root.name != "FileZillaServer" {
        return Err(format!(
            "the settings file isn't a FileZilla Server 0.9 file (its top element is <{}>)",
            root.name
        ));
    }
    let item = |name: &str| -> Option<&str> {
        root.child("Settings")?
            .children_named("Item")
            .find(|i| i.attr("name") == Some(name))
            .map(|i| i.text.trim())
    };
    let mut ftp_ports: Vec<u16> = item("Serverports")
        .map(words)
        .unwrap_or_default()
        .iter()
        .filter_map(|p| p.trim_end_matches(['s', 'S']).parse::<u16>().ok())
        .filter(|p| *p != 0)
        .collect();
    if ftp_ports.is_empty() {
        ftp_ports.push(21);
    }
    Ok(Settings09 {
        ftp_ports,
        admin_port: port(item("Admin port")).unwrap_or(14147),
        admin_bindings: item("Admin IP Bindings").map(words).unwrap_or_default(),
        ip_bindings: item("IP Bindings").map(words).unwrap_or_default(),
        pasv: Pasv {
            on: flag(item("Use custom PASV ports")),
            min: port(item("Custom PASV min port")),
            max: port(item("Custom PASV max port")),
        },
        ssl: Tls {
            enabled: flag(item("Enable SSL")),
            cert: non_empty(item("SSL Certificate file")),
            key: non_empty(item("SSL Key file")),
            explicit_allowed: flag(item("Allow explicit SSL")),
            explicit_forced: flag(item("Force explicit SSL")),
        },
        groups: root
            .child("Groups")
            .map(|g| {
                g.children_named("Group")
                    .filter_map(|n| non_empty(n.attr("Name")))
                    .collect()
            })
            .unwrap_or_default(),
        users: root
            .child("Users")
            .map(|u| u.children_named("User").map(user).collect())
            .unwrap_or_default(),
    })
}

/// Reads and parses a settings file, refusing one over [`MAX_BYTES`].
pub fn read(path: &std::path::Path) -> Result<Settings09, String> {
    use std::io::Read;
    let file =
        std::fs::File::open(path).map_err(|e| format!("couldn't read {} ({e})", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("couldn't read {} ({e})", path.display()))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!(
            "{} is larger than {} MB, so it wasn't read",
            path.display(),
            MAX_BYTES / (1024 * 1024)
        ));
    }
    parse(&String::from_utf8_lossy(&bytes)).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STOCK: &str = r#"<FileZillaServer>
    <Settings>
        <Item name="Admin port" type="numeric">14147</Item>
    </Settings>
</FileZillaServer>"#;

    const CONFIGURED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<FileZillaServer>
  <!-- a comment -->
  <Settings>
    <Item name="Serverports" type="string">2121 990s</Item>
    <Item name="Admin port" type="numeric">14150</Item>
    <Item name="Admin IP Bindings" type="string">127.0.0.1</Item>
    <Item name="IP Bindings" type="string">*</Item>
    <Item name="Use custom PASV ports" type="numeric">1</Item>
    <Item name="Custom PASV min port" type="numeric">50000</Item>
    <Item name="Custom PASV max port" type="numeric">50100</Item>
    <Item name="Enable SSL" type="numeric">1</Item>
    <Item name="SSL Certificate file" type="string">C:\certs\ftp &amp; web.pem</Item>
    <Item name="SSL Key file" type="string">C:\certs\ftp.key</Item>
    <Item name="Allow explicit SSL" type="numeric">1</Item>
    <Item name="Force explicit SSL" type="numeric">0</Item>
  </Settings>
  <Groups>
    <Group Name="staff"><Option Name="Comments"></Option></Group>
  </Groups>
  <Users>
    <User Name="alice">
      <Option Name="Pass">0123456789abcdef0123456789abcdef</Option>
      <Option Name="Group">staff</Option>
      <Option Name="Enabled">1</Option>
      <Permissions>
        <Permission Dir="C:\ftp\alice">
          <Option Name="FileRead">1</Option>
          <Option Name="FileWrite">1</Option>
          <Option Name="FileDelete">1</Option>
          <Option Name="FileAppend">0</Option>
          <Option Name="DirCreate">1</Option>
          <Option Name="DirDelete">0</Option>
          <Option Name="DirList">1</Option>
          <Option Name="DirSubdirs">1</Option>
          <Option Name="IsHome">1</Option>
        </Permission>
        <Permission Dir="D:\shared">
          <Option Name="FileRead">1</Option>
          <Option Name="DirList">1</Option>
          <Option Name="IsHome">0</Option>
        </Permission>
      </Permissions>
    </User>
    <User Name="bob">
      <Option Name="Pass"></Option>
      <Option Name="Enabled">0</Option>
    </User>
  </Users>
</FileZillaServer>"#;

    #[test]
    fn stock_xampp_file_has_defaults_and_no_users() {
        let s = parse(STOCK).unwrap();
        assert_eq!(s.ftp_ports, vec![21]);
        assert_eq!(s.admin_port, 14147);
        assert!(!s.pasv.on);
        assert!(!s.ssl.enabled);
        assert!(s.users.is_empty() && s.groups.is_empty());
    }

    #[test]
    fn configured_file_is_read_in_full() {
        let s = parse(CONFIGURED).unwrap();
        assert_eq!(s.ftp_ports, vec![2121, 990]);
        assert_eq!(s.admin_port, 14150);
        assert_eq!(s.admin_bindings, vec!["127.0.0.1"]);
        assert_eq!(s.ip_bindings, vec!["*"]);
        assert_eq!(
            s.pasv,
            Pasv {
                on: true,
                min: Some(50000),
                max: Some(50100)
            }
        );
        assert!(s.ssl.enabled && s.ssl.explicit_allowed && !s.ssl.explicit_forced);
        assert_eq!(s.ssl.cert.as_deref(), Some(r"C:\certs\ftp & web.pem"));
        assert_eq!(s.groups, vec!["staff"]);
        assert_eq!(s.users.len(), 2);
        let alice = &s.users[0];
        assert_eq!(alice.name, "alice");
        assert_eq!(alice.group.as_deref(), Some("staff"));
        assert!(alice.enabled && alice.has_password);
        assert_eq!(alice.home_dir.as_deref(), Some(r"C:\ftp\alice"));
        assert_eq!(alice.dirs.len(), 2);
        assert!(alice.dirs[0].write && alice.dirs[0].create_dirs && alice.dirs[0].subdirs);
        assert!(!alice.dirs[0].append);
        assert!(alice.dirs[1].read && !alice.dirs[1].write && !alice.dirs[1].is_home);
        let bob = &s.users[1];
        assert!(!bob.enabled && !bob.has_password && bob.home_dir.is_none());
    }

    #[test]
    fn the_hash_is_never_in_the_parsed_value() {
        let s = parse(CONFIGURED).unwrap();
        assert!(!format!("{s:?}").contains("0123456789abcdef"));
        assert!(!serde_json::to_string(&s)
            .unwrap()
            .contains("0123456789abcdef"));
    }

    #[test]
    fn missing_items_take_defaults() {
        let s = parse("<FileZillaServer></FileZillaServer>").unwrap();
        assert_eq!(s.ftp_ports, vec![21]);
        assert_eq!(s.admin_port, 14147);
        assert_eq!(
            s.pasv,
            Pasv {
                on: false,
                min: None,
                max: None
            }
        );
        let s = parse(
            r#"<FileZillaServer><Settings><Item name="Serverports">nonsense</Item></Settings></FileZillaServer>"#,
        )
        .unwrap();
        assert_eq!(s.ftp_ports, vec![21]);
    }

    #[test]
    fn unparsable_files_give_a_clear_error() {
        for bad_text in [
            "",
            "not xml at all",
            "<FileZillaServer><Settings></FileZillaServer>",
            "<FileZillaServer><Item name=bare></Item></FileZillaServer>",
            "<Other></Other>",
            "<FileZillaServer></FileZillaServer><Extra/>",
        ] {
            let e = parse(bad_text).unwrap_err();
            assert!(e.contains("settings file"), "{bad_text:?} -> {e}");
        }
    }

    #[test]
    fn an_oversized_file_is_refused_without_parsing() {
        let dir = std::env::temp_dir().join(format!("fz-set-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("big.xml");
        let f = std::fs::File::create(&path).unwrap();
        f.set_len(MAX_BYTES + 10).unwrap();
        assert!(read(&path).unwrap_err().contains("larger than"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
