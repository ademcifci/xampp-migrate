//! Reading and rewriting Tomcat's `server.xml` as text, without an XML
//! library, so comments and layout the user wrote stay as they are.
//!
//! Two jobs:
//! - the **fallback** for a line change whose carried `server.xml` the new
//!   Tomcat can't load: the new build's own `server.xml` with the old one's
//!   ports and AJP connector applied, allowed only when the old file has
//!   nothing beyond Tomcat's stock structure;
//! - the **test copy** (`test_instance`): ports replaced by free ones, AJP and
//!   HTTPS connectors removed.
use regex::Regex;
use std::collections::BTreeMap;

const OPEN: char = '\u{E000}';
const CLOSE: char = '\u{E001}';

/// The text with each `<!-- -->` comment swapped for a placeholder, and the
/// comments in order. An unterminated comment keeps the rest of the file as
/// one comment, as XML readers see it.
pub fn mask_comments(text: &str) -> (String, Vec<String>) {
    let mut out = String::with_capacity(text.len());
    let mut comments = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        let end = rest[start + 4..]
            .find("-->")
            .map(|e| start + 4 + e + 3)
            .unwrap_or(rest.len());
        out.push(OPEN);
        out.push_str(&comments.len().to_string());
        out.push(CLOSE);
        comments.push(rest[start..end].to_owned());
        rest = &rest[end..];
    }
    out.push_str(rest);
    (out, comments)
}

pub fn unmask(masked: &str, comments: &[String]) -> String {
    let re = Regex::new(&format!("{OPEN}(\\d+){CLOSE}")).unwrap();
    re.replace_all(masked, |c: &regex::Captures| {
        c[1].parse::<usize>()
            .ok()
            .and_then(|i| comments.get(i).cloned())
            .unwrap_or_default()
    })
    .into_owned()
}

/// An element found in masked text: the byte range of the whole element
/// (start tag to end tag, or just the start tag when self-closing) and of
/// its start tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    pub start: usize,
    pub end: usize,
    pub tag_end: usize,
}

impl Element {
    pub fn tag<'a>(&self, text: &'a str) -> &'a str {
        &text[self.start..self.tag_end]
    }
    pub fn whole<'a>(&self, text: &'a str) -> &'a str {
        &text[self.start..self.end]
    }
}

pub fn elements(masked: &str, name: &str) -> Vec<Element> {
    let start_re = Regex::new(&format!(r"<{}\b[^>]*>", regex::escape(name))).unwrap();
    let close = format!("</{name}>");
    let mut found: Vec<Element> = Vec::new();
    for m in start_re.find_iter(masked) {
        if found.last().is_some_and(|prev| m.start() < prev.end) {
            continue; // nested inside the previous one of the same name
        }
        let tag_end = m.end();
        let end = if m.as_str().ends_with("/>") {
            tag_end
        } else {
            masked[tag_end..]
                .find(&close)
                .map(|i| tag_end + i + close.len())
                .unwrap_or(tag_end)
        };
        found.push(Element {
            start: m.start(),
            end,
            tag_end,
        });
    }
    found
}

pub fn attr(tag: &str, name: &str) -> Option<String> {
    let re = Regex::new(&format!(
        r#"\s{}\s*=\s*(?:"([^"]*)"|'([^']*)')"#,
        regex::escape(name)
    ))
    .unwrap();
    re.captures(tag).map(|c| {
        c.get(1)
            .or(c.get(2))
            .map(|m| m.as_str())
            .unwrap_or("")
            .to_owned()
    })
}

pub fn attr_names(tag: &str) -> Vec<String> {
    let re = Regex::new(r#"\s([A-Za-z_][\w.:-]*)\s*=\s*(?:"[^"]*"|'[^']*')"#).unwrap();
    re.captures_iter(tag).map(|c| c[1].to_owned()).collect()
}

/// `tag` with attribute `name` set to `value` (replaced, or added after the
/// element name).
pub fn set_attr(tag: &str, name: &str, value: &str) -> String {
    let re = Regex::new(&format!(
        r#"(\s{}\s*=\s*)(?:"[^"]*"|'[^']*')"#,
        regex::escape(name)
    ))
    .unwrap();
    if re.is_match(tag) {
        return re
            .replace(tag, |c: &regex::Captures| format!("{}\"{value}\"", &c[1]))
            .into_owned();
    }
    let name_end = tag
        .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
        .unwrap_or(tag.len());
    format!(
        "{} {name}=\"{value}\"{}",
        &tag[..name_end],
        &tag[name_end..]
    )
}

pub fn is_ajp(tag: &str) -> bool {
    attr(tag, "protocol")
        .map(|p| p.to_ascii_uppercase().contains("AJP"))
        .unwrap_or(false)
        || attr(tag, "className").is_some_and(|c| c.to_ascii_uppercase().contains("AJP"))
}

fn is_secure_connector(connector: &Element, masked: &str) -> bool {
    let tag = connector.tag(masked);
    let on = |name: &str, want: &str| attr(tag, name).is_some_and(|v| v.eq_ignore_ascii_case(want));
    on("SSLEnabled", "true")
        || on("scheme", "https")
        || connector.whole(masked).contains("<SSLHostConfig")
}

fn is_http(tag: &str) -> bool {
    !is_ajp(tag)
        && attr(tag, "protocol").is_none_or(|p| {
            let p = p.to_ascii_uppercase();
            p.contains("HTTP")
        })
}

/// What a stock Tomcat 8.5/9 `server.xml` holds outside comments, by element:
/// the most each may appear.
const STOCK_MAX: [(&str, usize); 10] = [
    ("Server", 1),
    ("Listener", 5),
    ("GlobalNamingResources", 1),
    ("Resource", 1),
    ("Service", 1),
    ("Engine", 1),
    ("Realm", 2),
    ("Host", 1),
    ("Valve", 1),
    ("Connector", 2), // one HTTP, one AJP; refined below
];

/// Attributes the stock HTTP connector has, besides whatever the new build's
/// own one adds.
const STOCK_HTTP_ATTRS: [&str; 4] = ["port", "protocol", "connectionTimeout", "redirectPort"];

/// What in `old` goes beyond Tomcat's stock structure, as short phrases. An
/// empty list means the new build's `server.xml` plus the old ports and AJP
/// connector loses nothing the user set. `new` is the new build's own file,
/// which says which connector attributes are stock for it.
pub fn beyond_stock(old: &str, new: &str) -> Vec<String> {
    let (masked, _) = mask_comments(old);
    let (new_masked, _) = mask_comments(new);
    let mut extras = Vec::new();

    let name_re = Regex::new(r"<([A-Za-z][\w.-]*)").unwrap();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for c in name_re.captures_iter(&masked) {
        *counts.entry(c[1].to_owned()).or_default() += 1;
    }
    for (name, n) in &counts {
        match STOCK_MAX.iter().find(|(s, _)| s == name) {
            None => extras.push(format!("a <{name}> element")),
            Some((_, max)) if n > max => {
                extras.push(format!("{n} <{name}> elements (stock has {})", max))
            }
            _ => {}
        }
    }

    let connectors = elements(&masked, "Connector");
    let (ajp, other): (Vec<_>, Vec<_>) = connectors.iter().partition(|c| is_ajp(c.tag(&masked)));
    if ajp.len() > 1 {
        extras.push("more than one AJP connector".to_owned());
    }
    let plain: Vec<_> = other.iter().filter(|c| is_http(c.tag(&masked))).collect();
    if other.iter().any(|c| !is_http(c.tag(&masked))) {
        extras.push("a connector that isn't HTTP or AJP".to_owned());
    }
    if other.iter().any(|c| is_secure_connector(c, &masked)) {
        extras.push("an HTTPS connector".to_owned());
    }
    if plain.len() != 1 {
        extras.push(format!(
            "{} HTTP connectors (the stock file has exactly one)",
            plain.len()
        ));
    }
    let mut allowed: Vec<String> = STOCK_HTTP_ATTRS.iter().map(|s| (*s).to_owned()).collect();
    if let Some(c) = elements(&new_masked, "Connector")
        .iter()
        .find(|c| is_http(c.tag(&new_masked)))
    {
        allowed.extend(attr_names(c.tag(&new_masked)));
    }
    for c in &plain {
        let extra: Vec<String> = attr_names(c.tag(&masked))
            .into_iter()
            .filter(|a| !allowed.iter().any(|x| x.eq_ignore_ascii_case(a)))
            .collect();
        if !extra.is_empty() {
            extras.push(format!(
                "HTTP connector settings Tomcat's stock one doesn't have ({})",
                extra.join(", ")
            ));
        }
    }
    for s in elements(&masked, "Server") {
        let extra: Vec<String> = attr_names(s.tag(&masked))
            .into_iter()
            .filter(|a| a != "port" && a != "shutdown")
            .collect();
        if !extra.is_empty() {
            extras.push(format!("<Server> settings ({})", extra.join(", ")));
        }
    }
    for h in elements(&masked, "Host") {
        let tag = h.tag(&masked);
        if attr(tag, "appBase").is_some_and(|v| v != "webapps")
            || attr(tag, "name").is_some_and(|v| v != "localhost")
        {
            extras.push("a <Host> with another name or appBase".to_owned());
        }
    }
    extras.sort();
    extras.dedup();
    extras
}

/// The new build's `server.xml` with `old`'s shutdown port, HTTP connector
/// port and redirect port, and AJP connector (when it was switched on)
/// applied. Refused, with the reasons, when `old` has more than the stock
/// structure.
pub fn fallback(old: &str, new: &str) -> std::result::Result<String, Vec<String>> {
    let extras = beyond_stock(old, new);
    if !extras.is_empty() {
        return Err(extras);
    }
    let (old_masked, _) = mask_comments(old);
    let (mut text, comments) = mask_comments(new);

    let old_server = elements(&old_masked, "Server").into_iter().next();
    let old_http = elements(&old_masked, "Connector")
        .into_iter()
        .find(|c| is_http(c.tag(&old_masked)));
    let old_ajp = elements(&old_masked, "Connector")
        .into_iter()
        .find(|c| is_ajp(c.tag(&old_masked)));
    // Work back to front so earlier offsets stay valid.
    let mut edits: Vec<(usize, usize, String)> = Vec::new();

    if let (Some(os), Some(ns)) = (old_server, elements(&text, "Server").into_iter().next()) {
        if let Some(port) = attr(os.tag(&old_masked), "port") {
            let tag = ns.tag(&text).to_owned();
            edits.push((ns.start, ns.tag_end, set_attr(&tag, "port", &port)));
        }
    }
    let new_connectors = elements(&text, "Connector");
    let new_http = new_connectors.iter().find(|c| is_http(c.tag(&text)));
    if let (Some(oh), Some(nh)) = (&old_http, new_http) {
        let mut tag = nh.tag(&text).to_owned();
        for name in ["port", "redirectPort"] {
            if let Some(v) = attr(oh.tag(&old_masked), name) {
                tag = set_attr(&tag, name, &v);
            }
        }
        edits.push((nh.start, nh.tag_end, tag));
    }
    // A live AJP connector in the new file is replaced by the old one, or
    // dropped when the old one was off.
    for c in new_connectors.iter().filter(|c| is_ajp(c.tag(&text))) {
        edits.push((c.start, c.end, String::new()));
    }
    if let (Some(oa), Some(nh)) = (&old_ajp, new_http) {
        if oa.whole(&old_masked).contains(OPEN) {
            return Err(vec!["the AJP connector holds comments".to_owned()]);
        }
        edits.push((nh.end, nh.end, format!("\n\n    {}", oa.whole(&old_masked))));
    }
    edits.sort_by_key(|e| std::cmp::Reverse((e.0, e.1)));
    for (start, end, with) in edits {
        text.replace_range(start..end, &with);
    }
    Ok(unmask(&text, &comments))
}

/// The ports `rewrite_for_test` chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestPorts {
    pub shutdown: u16,
    pub http: u16,
}

/// What `rewrite_for_test` did, for the report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TestRewrite {
    pub text: String,
    pub http_connectors: usize,
    pub removed_ajp: usize,
    pub removed_https: usize,
    pub removed_extra_http: usize,
    pub removed_contexts: usize,
}

/// The test copy of `server.xml`: shutdown port and the (first) plain HTTP
/// connector's port replaced, bound to loopback only; AJP and HTTPS connectors
/// removed (and further plain HTTP ones, which can't share the port); `<Context>`
/// elements removed. Every Host deploys only from test-base folders. Comments are not touched.
pub fn rewrite_for_test(text: &str, ports: &TestPorts) -> TestRewrite {
    let (mut masked, comments) = mask_comments(text);
    let mut out = TestRewrite::default();
    let mut edits: Vec<(usize, usize, String)> = Vec::new();

    if let Some(s) = elements(&masked, "Server").into_iter().next() {
        let tag = s.tag(&masked).to_owned();
        let tag = set_attr(&tag, "port", &ports.shutdown.to_string());
        edits.push((s.start, s.tag_end, set_attr(&tag, "address", "127.0.0.1")));
    }
    let mut first_http = true;
    for c in elements(&masked, "Connector") {
        let tag = c.tag(&masked).to_owned();
        if is_ajp(&tag) {
            out.removed_ajp += 1;
            edits.push((c.start, c.end, String::new()));
        } else if is_secure_connector(&c, &masked) {
            out.removed_https += 1;
            edits.push((c.start, c.end, String::new()));
        } else if first_http {
            first_http = false;
            out.http_connectors += 1;
            let t = set_attr(&tag, "port", &ports.http.to_string());
            let t = set_attr(&t, "address", "127.0.0.1");
            edits.push((c.start, c.tag_end, t));
        } else {
            out.removed_extra_http += 1;
            edits.push((c.start, c.end, String::new()));
        }
    }
    let hosts = elements(&masked, "Host");
    let default_host = elements(&masked, "Engine")
        .first()
        .and_then(|engine| attr(engine.tag(&masked), "defaultHost"))
        .unwrap_or_else(|| "localhost".into());
    let primary = hosts
        .iter()
        .position(|host| {
            attr(host.tag(&masked), "name")
                .is_some_and(|name| name.eq_ignore_ascii_case(&default_host))
        })
        .unwrap_or(0);
    for (index, host) in hosts.into_iter().enumerate() {
        let tag = host.tag(&masked);
        let app_base = if index == primary {
            "webapps".to_owned()
        } else {
            format!("test-webapps-{index}")
        };
        let legacy_base = if index == primary {
            "webapps-javaee".to_owned()
        } else {
            format!("test-legacy-{index}")
        };
        let tag = set_attr(tag, "appBase", &app_base);
        let tag = set_attr(&tag, "legacyAppBase", &legacy_base);
        let tag = set_attr(&tag, "xmlBase", &format!("test-contexts-{index}"));
        edits.push((host.start, host.tag_end, tag));
    }
    for c in elements(&masked, "Context") {
        out.removed_contexts += 1;
        edits.push((c.start, c.end, String::new()));
    }
    edits.sort_by_key(|e| std::cmp::Reverse((e.0, e.1)));
    for (start, end, with) in edits {
        masked.replace_range(start..end, &with);
    }
    out.text = unmask(&masked, &comments);
    out
}

/// The HTTP connector ports live in `text` (comments skipped).
pub fn http_ports(text: &str) -> Vec<u16> {
    let (masked, _) = mask_comments(text);
    elements(&masked, "Connector")
        .iter()
        .filter(|c| is_http(c.tag(&masked)))
        .filter_map(|c| attr(c.tag(&masked), "port")?.parse().ok())
        .collect()
}

#[cfg(test)]
pub(crate) const STOCK_9: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- stock -->
<Server port="8005" shutdown="SHUTDOWN">
  <Listener className="org.apache.catalina.startup.VersionLoggerListener" />
  <!-- APR connector and OpenSSL support using Tomcat Native -->
  <Listener className="org.apache.catalina.core.AprLifecycleListener" />
  <Listener className="org.apache.catalina.core.JreMemoryLeakPreventionListener" />
  <Listener className="org.apache.catalina.mbeans.GlobalResourcesLifecycleListener" />
  <Listener className="org.apache.catalina.core.ThreadLocalLeakPreventionListener" />
  <GlobalNamingResources>
    <Resource name="UserDatabase" auth="Container" type="org.apache.catalina.UserDatabase"
              factory="org.apache.catalina.users.MemoryUserDatabaseFactory" pathname="conf/tomcat-users.xml" />
  </GlobalNamingResources>
  <Service name="Catalina">
    <Connector port="8080" protocol="HTTP/1.1"
               connectionTimeout="20000"
               redirectPort="8443" />
    <!-- Define an AJP 1.3 Connector on port 8009 -->
    <!--
    <Connector protocol="AJP/1.3"
               address="::1"
               port="8009"
               redirectPort="8443" />
    -->
    <Engine name="Catalina" defaultHost="localhost">
      <Realm className="org.apache.catalina.realm.LockOutRealm">
        <Realm className="org.apache.catalina.realm.UserDatabaseRealm" resourceName="UserDatabase"/>
      </Realm>
      <Host name="localhost"  appBase="webapps" unpackWARs="true" autoDeploy="true">
        <Valve className="org.apache.catalina.valves.AccessLogValve" directory="logs" prefix="localhost_access_log" suffix=".txt" pattern="%h %l %u %t &quot;%r&quot; %s %b" />
      </Host>
    </Engine>
  </Service>
</Server>
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stock_file_has_nothing_beyond_stock() {
        assert_eq!(beyond_stock(STOCK_9, STOCK_9), Vec::<String>::new());
    }

    #[test]
    fn extra_elements_are_named() {
        let old = STOCK_9.replace(
            "<Host name",
            "<Valve className=\"x\"/><Context path=\"/a\" docBase=\"C:/a\"/><Host name",
        );
        // The Context sits before Host here, but only the counting matters.
        let extras = beyond_stock(&old, STOCK_9);
        assert!(extras.iter().any(|e| e.contains("<Context>")), "{extras:?}");
        assert!(extras.iter().any(|e| e.contains("Valve")), "{extras:?}");
    }

    #[test]
    fn extra_connector_settings_and_https_count() {
        let old = STOCK_9.replace(
            "connectionTimeout=\"20000\"",
            "connectionTimeout=\"20000\" URIEncoding=\"UTF-8\"",
        );
        let extras = beyond_stock(&old, STOCK_9);
        assert!(
            extras.iter().any(|e| e.contains("URIEncoding")),
            "{extras:?}"
        );
        let https = STOCK_9.replace(
            "<Engine ",
            "<Connector port=\"8443\" protocol=\"org.apache.coyote.http11.Http11NioProtocol\" SSLEnabled=\"true\" />\n<Engine ",
        );
        let extras = beyond_stock(&https, STOCK_9);
        assert!(extras.iter().any(|e| e.contains("HTTPS")), "{extras:?}");
    }

    #[test]
    fn commented_out_extras_dont_count() {
        let old = STOCK_9.replace(
            "<Engine ",
            "<!-- <Context path=\"/x\"/> <Valve className=\"a\"/> -->\n<Engine ",
        );
        assert!(beyond_stock(&old, STOCK_9).is_empty());
    }

    #[test]
    fn fallback_transplants_ports_and_keeps_new_structure() {
        let old = STOCK_9
            .replace("port=\"8005\"", "port=\"8105\"")
            .replace("port=\"8080\"", "port=\"8180\"")
            .replace(
                "redirectPort=\"8443\" />\n    <!-- Define",
                "redirectPort=\"8543\" />\n    <!-- Define",
            );
        let new = STOCK_9.replace("<!-- stock -->", "<!-- new defaults -->");
        let out = fallback(&old, &new).unwrap();
        assert!(out.contains("<!-- new defaults -->"));
        assert!(out.contains("<Server port=\"8105\""));
        assert!(out.contains("<Connector port=\"8180\" protocol=\"HTTP/1.1\""));
        assert!(out.contains("redirectPort=\"8543\""));
        // AJP stayed commented out.
        assert_eq!(http_ports(&out), vec![8180]);
        assert!(
            crate::tomcat_update::inventory::parse_ajp(&out)
                == crate::tomcat_update::inventory::AjpState::Commented
        );
    }

    #[test]
    fn fallback_applies_an_enabled_ajp_connector() {
        let old = STOCK_9.replace(
            "    <!--\n    <Connector protocol=\"AJP/1.3\"\n               address=\"::1\"\n               port=\"8009\"\n               redirectPort=\"8443\" />\n    -->",
            "    <Connector protocol=\"AJP/1.3\" address=\"127.0.0.1\" port=\"8019\" secret=\"s3cret\" />",
        );
        assert_ne!(old, STOCK_9);
        let out = fallback(&old, STOCK_9).unwrap();
        match crate::tomcat_update::inventory::parse_ajp(&out) {
            crate::tomcat_update::inventory::AjpState::Enabled {
                port,
                address,
                has_secret,
                ..
            } => {
                assert_eq!(port, Some(8019));
                assert_eq!(address.as_deref(), Some("127.0.0.1"));
                assert!(has_secret);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn fallback_is_refused_with_extra_elements() {
        let old = STOCK_9.replace(
            "<Engine ",
            "<Context path=\"/a\" docBase=\"C:/a\"/>\n<Engine ",
        );
        let err = fallback(&old, STOCK_9).unwrap_err();
        assert!(err.iter().any(|e| e.contains("Context")), "{err:?}");
    }

    #[test]
    fn test_copy_replaces_ports_and_removes_ajp_and_https() {
        let src = STOCK_9
            .replace(
                "    <!--\n    <Connector protocol=\"AJP/1.3\"\n               address=\"::1\"\n               port=\"8009\"\n               redirectPort=\"8443\" />\n    -->",
                "    <Connector protocol=\"AJP/1.3\" port=\"8009\" secretRequired=\"false\" />\n    <Connector port=\"8443\" protocol=\"org.apache.coyote.http11.Http11NioProtocol\" SSLEnabled=\"true\">\n      <SSLHostConfig><Certificate certificateKeystoreFile=\"k\" /></SSLHostConfig>\n    </Connector>\n    <!-- keep me <Connector port=\"1\"/> -->",
            );
        let r = rewrite_for_test(
            &src,
            &TestPorts {
                shutdown: 40001,
                http: 40002,
            },
        );
        assert_eq!(r.removed_ajp, 1);
        assert_eq!(r.removed_https, 1);
        assert_eq!(r.http_connectors, 1);
        assert!(r.text.contains("port=\"40001\""));
        assert!(r.text.contains("port=\"40002\""));
        assert!(r.text.contains("address=\"127.0.0.1\""));
        assert!(!r.text.contains("8009\" secretRequired"));
        assert!(!r.text.contains("SSLHostConfig"));
        // Comments are untouched, including the original commented AJP block.
        assert!(r.text.contains("<!-- keep me <Connector port=\"1\"/> -->"));
        assert!(r.text.contains("<!-- stock -->"));
        assert_eq!(http_ports(&r.text), vec![40002]);
    }

    #[test]
    fn test_copy_drops_contexts() {
        let src = STOCK_9.replace(
            "<Valve ",
            "<Context path=\"/a\" docBase=\"C:/a\"><Resource name=\"jdbc/x\"/></Context><Valve ",
        );
        let ports = TestPorts {
            shutdown: 1,
            http: 2,
        };
        let r = rewrite_for_test(&src, &ports);
        assert_eq!(r.removed_contexts, 1);
        assert!(!r.text.contains("docBase"));
    }

    #[test]
    fn test_base_targets_default_host_even_when_it_is_not_first() {
        let src = STOCK_9.replace(
            "<Host name=\"localhost\"",
            "<Host name=\"other\" appBase=\"C:/live\"/>\n<Host name=\"localhost\"",
        );
        let rewritten = rewrite_for_test(
            &src,
            &TestPorts {
                shutdown: 1,
                http: 2,
            },
        );
        let (masked, _) = mask_comments(&rewritten.text);
        let hosts = elements(&masked, "Host");
        assert_eq!(
            attr(hosts[0].tag(&masked), "appBase").as_deref(),
            Some("test-webapps-0")
        );
        assert_eq!(
            attr(hosts[1].tag(&masked), "appBase").as_deref(),
            Some("webapps")
        );
        assert_eq!(
            attr(hosts[1].tag(&masked), "legacyAppBase").as_deref(),
            Some("webapps-javaee")
        );
        let server = elements(&masked, "Server");
        assert_eq!(
            attr(server[0].tag(&masked), "address").as_deref(),
            Some("127.0.0.1")
        );
    }

    #[test]
    fn set_attr_adds_missing_attributes() {
        assert_eq!(
            set_attr("<Connector a=\"1\" />", "b", "2"),
            "<Connector b=\"2\" a=\"1\" />"
        );
        assert_eq!(
            set_attr("<Connector a=\"1\">", "a", "9"),
            "<Connector a=\"9\">"
        );
    }
}
