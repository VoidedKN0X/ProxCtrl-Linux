// SPDX-License-Identifier: GPL-3.0-only
//! Sign-in calls that work before a server is saved (Auth.kt): the realm list (no login needed, so it
//! also tells us the address is a Proxmox API) and POST /access/ticket with the two-factor step.

use serde_json::Value;

use super::{PveError, json::J};

#[derive(Clone, Debug, Default)]
pub struct Realm {
    pub realm: String,
    pub kind: String,
    pub comment: String,
    pub tfa: String,
    pub default: bool,
}

impl Realm {
    pub fn label(&self) -> String {
        if self.comment.trim().is_empty() { self.realm.clone() } else { self.comment.clone() }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Ticket {
    pub username: String,
    pub ticket: String,
    pub csrf: String,
    /// The account needs a second factor; `ticket` is the challenge for [finish_tfa].
    pub need_tfa: bool,
    pub cluster_name: String,
}

fn check_url(base: &str) -> Result<url::Url, PveError> {
    url::Url::parse(base).map_err(|_| PveError::Unreachable("address".into()))
}

/// GET /access/domains.
pub async fn realms(http: &reqwest::Client, base: &str) -> Result<Vec<Realm>, PveError> {
    let u = check_url(&format!("{base}/api2/json/access/domains"))?;
    let r = http.get(u).send().await.map_err(|e| PveError::from_reqwest(&e))?;
    let data = super::parse(r).await?;
    let Value::Array(list) = data else { return Err(PveError::NotProxmox(None)) };
    Ok(list
        .iter()
        .filter_map(|v| {
            let realm = v.s("realm")?;
            Some(Realm { realm, kind: v.s("type").unwrap_or_default(), comment: v.s("comment").unwrap_or_default(), tfa: v.s("tfa").unwrap_or_default(), default: v.i("default").unwrap_or(0) != 0 })
        })
        .collect())
}

/// POST /access/ticket. `password` may also be a still-valid ticket (renewal).
pub async fn request_ticket(http: &reqwest::Client, base: &str, username: &str, password: &str) -> Result<Ticket, PveError> {
    post_ticket(http, base, &[("username", username), ("password", password)]).await
}

/// Answers a two-factor challenge: `response` is "totp:123456" or "recovery:KEY" (as the web UI sends).
pub async fn finish_tfa(http: &reqwest::Client, base: &str, username: &str, challenge: &str, response: &str) -> Result<Ticket, PveError> {
    post_ticket(http, base, &[("username", username), ("tfa-challenge", challenge), ("password", response)]).await
}

async fn post_ticket(http: &reqwest::Client, base: &str, fields: &[(&str, &str)]) -> Result<Ticket, PveError> {
    let u = check_url(&format!("{base}/api2/json/access/ticket"))?;
    let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(fields.iter()).finish();
    let r = http.post(u).header("Content-Type", "application/x-www-form-urlencoded").body(body).send().await.map_err(|e| PveError::from_reqwest(&e))?;
    let d = super::parse(r).await?;
    if !d.is_object() {
        return Err(PveError::NotProxmox(None));
    }
    Ok(Ticket {
        username: d.s("username").unwrap_or_default(),
        ticket: d.s("ticket").unwrap_or_default(),
        csrf: d.s("CSRFPreventionToken").unwrap_or_default(),
        need_tfa: d.i("NeedTFA").unwrap_or(0) != 0,
        cluster_name: d.s("clustername").unwrap_or_default(),
    })
}

pub fn totp(code: &str) -> String {
    format!("totp:{}", code.chars().filter(|c| c.is_ascii_digit()).collect::<String>())
}

pub fn recovery(key: &str) -> String {
    format!("recovery:{}", key.trim())
}

#[cfg(test)]
mod tests {
    /// Against the mock on the host: PROXCTRL_MOCK=https://127.0.0.1:18006 cargo test -- --ignored
    #[test]
    #[ignore]
    fn realms_with_pin() {
        let base = std::env::var("PROXCTRL_MOCK").unwrap_or_else(|_| "https://127.0.0.1:18006".into());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let info = super::super::tls::fetch_cert(&base).unwrap();
        eprintln!("cert {} {}", info.sha256, info.subject);
        let r = rt.block_on(super::realms(&super::super::http_client("", Some(10)), &base));
        eprintln!("without pin: {:?}", r.as_ref().err());
        let r = rt.block_on(super::realms(&super::super::http_client(&info.sha256, Some(10)), &base));
        eprintln!("with pin: {:?}", r.as_ref().map(|l| l.len()));
        assert!(r.is_ok());
    }
}
