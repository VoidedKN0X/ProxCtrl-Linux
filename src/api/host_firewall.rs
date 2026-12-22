// SPDX-License-Identifier: GPL-3.0-only
//! The datacenter's and a node's firewall (HostFirewall.kt; pve-firewall: PVE::API2::Firewall::Cluster,
//! ::Host, ::Aliases, ::IPSet, ::Groups). Reading needs Sys.Audit, every change Sys.Modify, on "/" or
//! on /nodes/{node}. The rules themselves are read and changed as a guest's are (guests.rs).

use serde_json::Value;

use super::guests::{FirewallOptions, parse_firewall_options};
use super::json::J;
use super::{Form, Pve, PveError, form, seg};

pub const PRIV_MODIFY: &str = "Sys.Modify";

const ALIASES: &str = "/cluster/firewall/aliases";
const IP_SETS: &str = "/cluster/firewall/ipset";
const GROUPS: &str = "/cluster/firewall/groups";

/// Whose firewall a page shows: the whole datacenter's, one node's, or the rules of a security group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Datacenter,
    Node(String),
    Group(String),
}

impl Scope {
    /// Where the rules are read and changed (a security group's sit directly under the group).
    pub fn rules_path(&self) -> String {
        match self {
            Scope::Datacenter => "/cluster/firewall/rules".into(),
            Scope::Node(n) => format!("/nodes/{n}/firewall/rules"),
            Scope::Group(g) => format!("{GROUPS}/{g}"),
        }
    }
    /// Where on/off and the policies live; a security group has none.
    pub fn options_path(&self) -> Option<String> {
        match self {
            Scope::Datacenter => Some("/cluster/firewall/options".into()),
            Scope::Node(n) => Some(format!("/nodes/{n}/firewall/options")),
            Scope::Group(_) => None,
        }
    }
    /// The path the privileges are checked on.
    pub fn acl(&self) -> String {
        match self {
            Scope::Node(n) => super::node::acl(n),
            _ => "/".into(),
        }
    }
}

/// A named address or network, to use in rules.
#[derive(Clone, Debug, PartialEq)]
pub struct Alias {
    pub name: String,
    pub cidr: String,
    pub comment: String,
    pub digest: Option<String>,
}

/// A named list of addresses, or a security group: a name and a comment.
#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub name: String,
    pub comment: String,
}

/// One address or network in an IP set; `no_match` entries are exceptions.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub cidr: String,
    pub comment: String,
    pub no_match: bool,
}

/// Names Proxmox accepts for aliases, IP sets and security groups: a letter first, then letters, digits, - and _.
pub fn valid_name(name: &str) -> bool {
    let mut c = name.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic()) && (2..=64).contains(&name.len()) && c.all(|x| x.is_ascii_alphanumeric() || x == '-' || x == '_')
}

pub async fn options(pve: &Pve, scope: &Scope) -> Result<Option<FirewallOptions>, PveError> {
    let Some(path) = scope.options_path() else { return Ok(None) };
    Ok(Some(parse_firewall_options(&pve.get(&path).await?, matches!(scope, Scope::Node(_)))))
}

pub async fn set_enabled(pve: &Pve, scope: &Scope, on: bool) -> Result<(), PveError> {
    let Some(path) = scope.options_path() else { return Ok(()) };
    pve.put(&path, form(&[("enable", if on { "1" } else { "0" })])).await.map(|_| ())
}

fn comment(o: &Value) -> String {
    o.s("comment").unwrap_or_default()
}

fn parse_aliases(v: &Value) -> Vec<Alias> {
    let mut l: Vec<Alias> = v.items().iter().filter_map(|o| Some(Alias { name: o.s("name")?, cidr: o.s("cidr").unwrap_or_default(), comment: comment(o), digest: o.s("digest") })).collect();
    l.sort_by_key(|a| a.name.to_lowercase());
    l
}

fn parse_named(v: &Value, key: &str) -> Vec<Named> {
    let mut l: Vec<Named> = v.items().iter().filter_map(|o| Some(Named { name: o.s(key)?, comment: comment(o) })).collect();
    l.sort_by_key(|a| a.name.to_lowercase());
    l
}

fn parse_entries(v: &Value) -> Vec<Entry> {
    v.items().iter().filter_map(|o| Some(Entry { cidr: o.s("cidr")?, comment: comment(o), no_match: o.i("nomatch").unwrap_or(0) != 0 })).collect()
}

/// The form for something new: `key` = `value`, and a comment when there is one.
fn new_form(fields: &[(&str, &str)], comment: &str) -> Form {
    let mut f = form(fields);
    if !comment.trim().is_empty() {
        f.push(("comment".into(), comment.trim().into()));
    }
    f
}

pub async fn aliases(pve: &Pve) -> Result<Vec<Alias>, PveError> {
    Ok(parse_aliases(&pve.get(ALIASES).await?))
}

pub async fn create_alias(pve: &Pve, name: &str, cidr: &str, comment: &str) -> Result<(), PveError> {
    pve.post(ALIASES, new_form(&[("name", name), ("cidr", cidr)], comment)).await.map(|_| ())
}

pub async fn delete_alias(pve: &Pve, a: &Alias) -> Result<(), PveError> {
    let q: Vec<(&str, &str)> = a.digest.as_deref().filter(|d| !d.is_empty()).map(|d| ("digest", d)).into_iter().collect();
    pve.delete(&format!("{ALIASES}/{}", a.name), &q).await.map(|_| ())
}

pub async fn ip_sets(pve: &Pve) -> Result<Vec<Named>, PveError> {
    Ok(parse_named(&pve.get(IP_SETS).await?, "name"))
}

pub async fn create_ip_set(pve: &Pve, name: &str, comment: &str) -> Result<(), PveError> {
    pve.post(IP_SETS, new_form(&[("name", name)], comment)).await.map(|_| ())
}

/// Proxmox only deletes an IP set that has no entries left.
pub async fn delete_ip_set(pve: &Pve, name: &str) -> Result<(), PveError> {
    pve.delete(&format!("{IP_SETS}/{name}"), &[]).await.map(|_| ())
}

pub async fn entries(pve: &Pve, set: &str) -> Result<Vec<Entry>, PveError> {
    Ok(parse_entries(&pve.get(&format!("{IP_SETS}/{set}")).await?))
}

pub async fn add_entry(pve: &Pve, set: &str, cidr: &str, comment: &str) -> Result<(), PveError> {
    pve.post(&format!("{IP_SETS}/{set}"), new_form(&[("cidr", cidr)], comment)).await.map(|_| ())
}

/// The address is a part of the path: a network's "/" is escaped there.
pub async fn remove_entry(pve: &Pve, set: &str, cidr: &str) -> Result<(), PveError> {
    pve.delete(&format!("{IP_SETS}/{set}/{}", seg(cidr)), &[]).await.map(|_| ())
}

pub async fn groups(pve: &Pve) -> Result<Vec<Named>, PveError> {
    Ok(parse_named(&pve.get(GROUPS).await?, "group"))
}

pub async fn create_group(pve: &Pve, name: &str, comment: &str) -> Result<(), PveError> {
    pve.post(GROUPS, new_form(&[("group", name)], comment)).await.map(|_| ())
}

/// Proxmox only deletes a security group that has no rules left.
pub async fn delete_group(pve: &Pve, name: &str) -> Result<(), PveError> {
    pve.delete(&format!("{GROUPS}/{name}"), &[]).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names() {
        for ok in ["web", "dc-lan_2", "Ab"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", "a", "2web", "-web", "web servers", "wéb", "a/b", &"a".repeat(65)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_node_is_on_unless_it_says_off() {
        assert!(parse_firewall_options(&json!({}), true).enabled);
        assert!(!parse_firewall_options(&json!({"enable": 0}), true).enabled);
        assert!(!parse_firewall_options(&json!({}), false).enabled);
        let o = parse_firewall_options(&json!({"enable": 1, "policy_in": "DROP", "digest": "x", "ebtables": 1}), false);
        assert!(o.enabled);
        assert_eq!(o.policy_in.as_deref(), Some("DROP"));
        assert_eq!(o.other, vec![("ebtables".to_string(), "1".to_string())]);
    }

    #[test]
    fn lists() {
        let a = parse_aliases(&json!([{"name": "web", "cidr": "10.0.0.8", "digest": "d1"}, {"name": "Admin", "cidr": "10.0.0.0/24", "comment": "desk"}, {"cidr": "10.0.0.9"}]));
        assert_eq!(a.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["Admin", "web"]);
        assert_eq!(a[1].digest.as_deref(), Some("d1"));
        assert_eq!(parse_named(&json!([{"group": "ssh", "comment": "in"}]), "group"), vec![Named { name: "ssh".into(), comment: "in".into() }]);
        let e = parse_entries(&json!([{"cidr": "10.0.0.0/24"}, {"cidr": "10.0.0.5", "nomatch": 1}]));
        assert_eq!((e[0].no_match, e[1].no_match), (false, true));
        assert_eq!(new_form(&[("name", "web")], "  "), form(&[("name", "web")]));
        assert_eq!(new_form(&[("name", "web")], " x "), form(&[("name", "web"), ("comment", "x")]));
    }

    #[test]
    fn paths() {
        assert_eq!(Scope::Group("ssh".into()).rules_path(), "/cluster/firewall/groups/ssh");
        assert_eq!(Scope::Group("ssh".into()).options_path(), None);
        assert_eq!(Scope::Node("pve".into()).rules_path(), "/nodes/pve/firewall/rules");
        assert_eq!(Scope::Node("pve".into()).acl(), "/nodes/pve");
        assert_eq!(Scope::Datacenter.acl(), "/");
    }
}
