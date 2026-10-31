//! Cookie/token exchange. Bodies, tokens, cookies and credentials never leave
//! this module. Redirects and form actions stay within the loopback application.
use crate::{MigrateError, Result};
use reqwest::{
    blocking::{Client, RequestBuilder},
    Url,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};

#[derive(Clone, Serialize, Deserialize)]
pub struct LoginReport {
    pub login_checked: bool,
    pub login_skipped: bool,
    pub page_version: Option<String>,
    pub database_version: Option<String>,
}
fn blocked(message: &str) -> MigrateError {
    MigrateError::GateBlocked(message.into())
}

pub(crate) fn probe(
    base: &Url,
    password: Option<&str>,
    config_auth: bool,
    expected_version: Option<&str>,
) -> Result<LoginReport> {
    let client = client()?;
    let mut page = base.join("phpmyadmin/").unwrap();
    page.set_query(Some("server=1&lang=en"));
    let (url, body) = html(&client, client.get(page.clone()), &page)?;
    check_assets(&client, &url, &body)?;
    if config_auth {
        return Ok(LoginReport {
            login_checked: true,
            login_skipped: false,
            page_version: Some(main_page(&body, false, expected_version)?),
            database_version: database_version(&body),
        });
    }
    if !super::web_check::has_login_form(&body) {
        return Err(blocked("phpMyAdmin did not render its cookie login form"));
    }
    let Some(password) = password else {
        if expected_version.is_some_and(|v| !body.contains(v)) {
            return Err(blocked("phpMyAdmin's login page does not identify the expected release; cached code may need an Apache restart"));
        }
        return Ok(LoginReport {
            login_checked: false,
            login_skipped: true,
            page_version: None,
            database_version: None,
        });
    };
    let (action, mut fields) = login_form(&body, &url)?;
    fields.insert("pma_username".into(), "root".into());
    fields.insert("pma_password".into(), password.into());
    fields.insert("server".into(), "1".into());
    let (_, body) = html(&client, client.post(action).form(&fields), &page)?;
    let version = main_page(&body, true, expected_version)?;
    Ok(LoginReport {
        login_checked: true,
        login_skipped: false,
        page_version: Some(version),
        database_version: database_version(&body),
    })
}

fn client() -> Result<Client> {
    Client::builder()
        .no_proxy()
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| blocked("could not create the phpMyAdmin login client"))
}
fn same_application(url: &Url, page: &Url) -> bool {
    url.origin() == page.origin()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path().starts_with("/phpmyadmin/")
        && !url.path().contains('%')
}
fn html(client: &Client, mut request: RequestBuilder, page: &Url) -> Result<(Url, String)> {
    for _ in 0..6 {
        crate::jobs::check_cancelled()?;
        let response = request.send().map_err(|_| blocked("the phpMyAdmin page/login request failed; credentials and response contents were not recorded"))?;
        let url = response.url().clone();
        if !same_application(&url, page) {
            return Err(blocked(
                "the phpMyAdmin response left the local application",
            ));
        }
        if matches!(response.status().as_u16(), 301..=303) {
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| blocked("phpMyAdmin returned an invalid redirect"))?;
            let target = url
                .join(location)
                .map_err(|_| blocked("phpMyAdmin returned an invalid redirect"))?;
            if !same_application(&target, page) {
                return Err(blocked("phpMyAdmin redirected outside the isolated application; no credentials were forwarded"));
            }
            request = client.get(target);
            continue;
        }
        return Ok((url, super::web_check::read_response(response, "html")?));
    }
    Err(blocked("phpMyAdmin returned too many redirects"))
}
fn check_assets(client: &Client, page: &Url, body: &str) -> Result<()> {
    for (tag, attr, ext, mime) in [
        ("link", "href", "css", "css"),
        ("script", "src", "js", "javascript"),
    ] {
        let url = super::web_check::asset_url(body, page, tag, attr, ext)?;
        super::web_check::get(client, &url, mime)?;
    }
    Ok(())
}
fn login_form(body: &str, page: &Url) -> Result<(Url, BTreeMap<String, String>)> {
    let re = regex::Regex::new(r"(?is)(<form\b[^>]*>)(.*?)</form\s*>").unwrap();
    for cap in re.captures_iter(body) {
        if super::web_check::attribute(&cap[1], "id").as_deref() != Some("login_form") {
            continue;
        }
        if !super::web_check::attribute(&cap[1], "method")
            .is_some_and(|v| v.eq_ignore_ascii_case("post"))
        {
            return Err(blocked("the phpMyAdmin login form does not use POST"));
        }
        let action = super::web_check::attribute(&cap[1], "action")
            .ok_or_else(|| blocked("the phpMyAdmin login form has no action"))?;
        let action = page
            .join(&action)
            .map_err(|_| blocked("the phpMyAdmin login action is invalid"))?;
        if !same_application(&action, page) {
            return Err(blocked(
                "the phpMyAdmin login form would send credentials outside the local application",
            ));
        }
        let mut fields = BTreeMap::new();
        for input in super::web_check::tags(&cap[2], "input") {
            if !super::web_check::attribute(input, "type")
                .is_some_and(|v| v.eq_ignore_ascii_case("hidden"))
            {
                continue;
            }
            let name = super::web_check::attribute(input, "name")
                .ok_or_else(|| blocked("a hidden login field has no name"))?;
            let value = super::web_check::attribute(input, "value").unwrap_or_default();
            if name.len() > 128
                || value.len() > 8192
                || fields.len() > 64
                || fields.insert(name, value).is_some()
            {
                return Err(blocked(
                    "phpMyAdmin emitted ambiguous or oversized login fields",
                ));
            }
        }
        if !["token", "set_session"]
            .iter()
            .all(|k| fields.get(*k).is_some_and(|v| !v.is_empty()))
        {
            return Err(blocked(
                "phpMyAdmin's login token/session fields are missing",
            ));
        }
        return Ok((action, fields));
    }
    Err(blocked("phpMyAdmin's login form is missing"))
}
fn main_page(body: &str, require_mysql: bool, expected_version: Option<&str>) -> Result<String> {
    let main = super::web_check::tags(body, "div")
        .iter()
        .any(|t| super::web_check::attribute(t, "id").as_deref() == Some("maincontainer"));
    let mysql =
        regex::Regex::new(r#"(?i)(?:data-db=["']mysql["']|[?&](?:amp;)?db=mysql(?:&|["']))"#)
            .unwrap()
            .is_match(body);
    let version = regex::Regex::new(
        r#"(?is)<span\s+class=["']version["']\s*>\s*([0-9]+\.[0-9]+\.[0-9]+)\s*</span>"#,
    )
    .unwrap()
    .captures(body)
    .map(|c| c[1].to_owned());
    let server_version = database_version(body).is_some()
        || super::web_check::tags(body, "li").iter().any(|t| {
            super::web_check::attribute(t, "id").as_deref() == Some("li_mysql_client_version")
        });
    if !main
        || super::web_check::has_login_form(body)
        || !server_version
        || (require_mysql && !mysql)
        || version.is_none()
        || expected_version.is_some_and(|v| version.as_deref() != Some(v))
    {
        return Err(blocked("phpMyAdmin did not prove authenticated access to the expected main page/server; no page contents or credentials were recorded"));
    }
    Ok(version.unwrap())
}

fn database_version(body: &str) -> Option<String> {
    let re = regex::Regex::new(
        r"(?is)Server version:\s*(?:<[^>]+>\s*)*(?:5\.5\.5-)?([0-9]+\.[0-9]+\.[0-9]+)",
    )
    .unwrap();
    re.captures(body).map(|c| c[1].into())
}

#[cfg(test)]
#[path = "login_tests.rs"]
mod tests;
