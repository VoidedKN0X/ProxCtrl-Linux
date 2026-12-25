// SPDX-License-Identifier: GPL-3.0-only
//! Users, their API tokens and who may do what (AccessUsers.kt; Datacenter > Permissions). Proxmox only
//! sends what this sign-in may see. A user can be turned off and a token removed; making users or
//! tokens stays on Proxmox's own page, where the new token's secret is shown once.

use serde_json::Value;

use super::json::J;
use super::{Pve, PveError, form, seg};

pub const PRIV_MODIFY: &str = "User.Modify";
/// The path that privilege is checked on.
pub const ACL: &str = "/access/groups";

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub id: String,
    pub comment: String,
    /// Seconds since 1970; 0 never expires.
    pub expire: i64,
    /// With its own permissions; without, it may do everything its user may.
    pub separate: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct User {
    /// name@realm.
    pub id: String,
    pub name: String,
    pub email: String,
    pub comment: String,
    pub enabled: bool,
    pub expire: i64,
    pub groups: Vec<String>,
    /// Two-factor sign-in is blocked after too many wrong codes.
    pub locked: bool,
    pub tokens: Vec<Token>,
}

/// One line of the access list: `who` (a user, a group or a token) has `role` on `path`.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub path: String,
    pub who: String,
    pub role: String,
    pub propagate: bool,
}

fn parse_users(v: &Value, now: i64) -> Vec<User> {
    let on = |o: &Value, key: &str, default: bool| o.b(key).or_else(|| o.i(key).map(|n| n != 0)).unwrap_or(default);
    let mut l: Vec<User> = v
        .items()
        .iter()
        .filter_map(|o| {
            let mut tokens: Vec<Token> = o
                .a("tokens")
                .iter()
                .filter_map(|t| Some(Token { id: t.s("tokenid")?, comment: t.s("comment").unwrap_or_default(), expire: t.i("expire").unwrap_or(0), separate: on(t, "privsep", true) }))
                .collect();
            tokens.sort_by_key(|t| t.id.to_lowercase());
            Some(User {
                id: o.s("userid")?,
                name: [o.s("firstname"), o.s("lastname")].into_iter().flatten().filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join(" "),
                email: o.s("email").unwrap_or_default(),
                comment: o.s("comment").unwrap_or_default(),
                // Left out means on.
                enabled: on(o, "enable", true),
                expire: o.i("expire").unwrap_or(0),
                groups: o.s("groups").unwrap_or_default().split([',', ' ']).filter(|g| !g.is_empty()).map(str::to_string).collect(),
                locked: on(o, "totp-locked", false) || o.i("tfa-locked-until").unwrap_or(0) > now,
                tokens,
            })
        })
        .collect();
    l.sort_by_key(|u| u.id.to_lowercase());
    l
}

fn parse_rules(v: &Value) -> Vec<Rule> {
    let mut l: Vec<Rule> = v
        .items()
        .iter()
        .filter_map(|o| Some(Rule { path: o.s("path")?, who: o.s("ugid")?, role: o.s("roleid").unwrap_or_default(), propagate: o.b("propagate").or_else(|| o.i("propagate").map(|n| n != 0)).unwrap_or(true) }))
        .collect();
    l.sort_by_key(|r| (r.path.clone(), r.who.to_lowercase()));
    l
}

pub async fn users(pve: &Pve) -> Result<Vec<User>, PveError> {
    Ok(parse_users(&pve.get_q("/access/users", &[("full", "1")]).await?, crate::fmt::now()))
}

pub async fn rules(pve: &Pve) -> Result<Vec<Rule>, PveError> {
    Ok(parse_rules(&pve.get("/access/acl").await?))
}

/// Turns a user on or off; Proxmox leaves everything else about the user as it is.
pub async fn set_enabled(pve: &Pve, user: &str, on: bool) -> Result<(), PveError> {
    pve.put(&format!("/access/users/{}", seg(user)), form(&[("enable", if on { "1" } else { "0" })])).await.map(|_| ())
}

/// Removes an API token: whatever signs in with it stops working at once.
pub async fn remove_token(pve: &Pve, user: &str, token: &str) -> Result<(), PveError> {
    pve.delete(&format!("/access/users/{}/token/{}", seg(user), seg(token)), &[]).await.map(|_| ())
}

/// Whether `user` must keep working: root@pam is Proxmox's own way back in, and the user this app signs
/// in as (or whose token it uses, "user@realm!token") would lock the app out.
pub fn is_protected(user: &str, signed_in_as: &str) -> bool {
    user.eq_ignore_ascii_case("root@pam") || user.eq_ignore_ascii_case(signed_in_as.split('!').next().unwrap_or(""))
}

pub fn is_own_token(user: &str, token: &str, signed_in_as: &str) -> bool {
    format!("{user}!{token}").eq_ignore_ascii_case(signed_in_as)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The question goes behind the address, not in it: Proxmox knows no page "/access/users%3Ffull=1".
    #[tokio::test]
    async fn asks_for_the_users() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        let asked = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut b = [0u8; 4096];
            let n = c.read(&mut b).unwrap();
            let body = r#"{"data":[{"userid":"sam@pve"}]}"#;
            write!(c, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            String::from_utf8_lossy(&b[..n]).lines().next().unwrap_or("").to_string()
        });
        let pve = Pve::new(crate::data::servers::Server { url: format!("http://{at}"), ..Default::default() }, Some(crate::data::servers::Secrets { token_secret: "x".into(), ..Default::default() }));
        assert_eq!(users(&pve).await.unwrap()[0].id, "sam@pve");
        assert_eq!(asked.join().unwrap(), "GET /api2/json/access/users?full=1 HTTP/1.1");
    }

    #[test]
    fn reads_users_and_their_tokens() {
        let l = parse_users(
            &json!([{"userid": "sam@pve", "enable": 0, "expire": 1700000000, "firstname": "Sam", "lastname": "Example", "groups": "admins,ops", "tfa-locked-until": 50,
                "tokens": [{"tokenid": "phone", "privsep": 0, "expire": 0, "comment": "Phone"}, {"tokenid": "backup"}]},
                {"userid": "alice@pam", "totp-locked": true}, {"comment": "no id"}]),
            100,
        );
        assert_eq!(l.iter().map(|u| u.id.as_str()).collect::<Vec<_>>(), ["alice@pam", "sam@pve"]);
        // On unless it says otherwise.
        assert!(l[0].enabled && l[0].locked);
        let sam = &l[1];
        assert!(!sam.enabled && !sam.locked);
        assert_eq!((sam.name.as_str(), sam.groups.len()), ("Sam Example", 2));
        assert_eq!(sam.tokens.iter().map(|t| (t.id.as_str(), t.separate)).collect::<Vec<_>>(), [("backup", true), ("phone", false)]);
        assert!(parse_users(&json!({}), 0).is_empty());
    }

    #[test]
    fn reads_the_access_list() {
        let r = parse_rules(&json!([{"path": "/vms", "ugid": "ops", "type": "group", "roleid": "PVEVMAdmin", "propagate": 1}, {"path": "/", "ugid": "sam@pve", "type": "user", "roleid": "PVEAuditor", "propagate": 0}]));
        assert_eq!(r.iter().map(|r| (r.path.as_str(), r.propagate)).collect::<Vec<_>>(), [("/", false), ("/vms", true)]);
        assert!(parse_rules(&Value::Null).is_empty());
    }

    #[test]
    fn never_offers_to_lock_out_root_or_the_app_itself() {
        assert!(is_protected("root@pam", "sam@pve") && is_protected("sam@pve", "sam@pve") && is_protected("sam@pve", "sam@pve!phone"));
        assert!(!is_protected("alice@pve", "sam@pve!phone"));
        assert!(is_own_token("sam@pve", "phone", "sam@pve!phone") && !is_own_token("sam@pve", "backup", "sam@pve!phone"));
    }
}
