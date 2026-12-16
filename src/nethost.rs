// SPDX-License-Identifier: GPL-3.0-only
//! Which addresses may be used over plain HTTP: only those that can't be on the internet. A new
//! server on a public address needs https://; one that was already saved keeps working.

use std::net::IpAddr;

const LOCAL_SUFFIXES: [&str; 5] = [".lan", ".local", ".home.arpa", ".internal", ".ts.net"];

/// What the app says when it refuses plain HTTP to a public address (translated by the caller).
pub const REFUSED: &str = "Plain HTTP is only allowed for addresses on your own network or VPN. Use https:// for this server.";

/// A host that can only be on your own network, your tailnet or this phone: a private, link-local,
/// carrier-grade NAT (Tailscale) or loopback address, a name without a dot, or a name ending in
/// .lan, .local, .home.arpa, .internal or .ts.net.
pub fn is_private_host(host: &str) -> bool {
    let h = host.trim().trim_matches(['[', ']']).to_lowercase();
    if let Ok(ip) = h.parse::<IpAddr>() {
        return is_private_ip(ip);
    }
    if !h.contains('.') {
        return !h.is_empty();
    }
    LOCAL_SUFFIXES.iter().any(|s| h.ends_with(s))
}

pub fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, ..] = v.octets();
            a == 10 || a == 127 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168) || (a == 169 && b == 254) || (a == 100 && (64..=127).contains(&b))
        }
        IpAddr::V6(v) => {
            let s = v.segments();
            v.is_loopback() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80
        }
    }
}

/// True for an `http://` address whose host is public: the one case that is refused for a new
/// server. Addresses without a scheme and https:// ones are never refused here.
pub fn public_plain_http(address: &str) -> bool {
    let a = address.trim();
    if !a.to_lowercase().starts_with("http://") {
        return false;
    }
    let rest = &a[7..];
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let hostport = authority.rsplit('@').next().unwrap_or("");
    let host = if let Some(end) = hostport.strip_prefix('[').and_then(|r| r.find(']')) {
        &hostport[1..=end]
    } else {
        hostport.split(':').next().unwrap_or("")
    };
    !is_private_host(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_http_only_at_home() {
        for a in [concat!("http://192.", "168.1.10:8080/x"), "http://10.0.0.2", "http://nas.local/", "http://router.lan", "http://pve:8006", "http://[fd00::1]:80/", "http://100.101.102.103", "http://box.tail1234.ts.net", "http://127.0.0.1:4533", "https://example.org", "example.org", "HTTP://172.20.1.1"] {
            assert!(!public_plain_http(a), "{a}");
        }
        for a in ["http://example.org", "http://8.8.8.8:8096/", "http://user@music.example.com/x", "http://[2001:db8::1]/", "http://172.32.0.1", "HTTP://Example.org", concat!("http://192.", "168.1.10.example.org/")] {
            assert!(public_plain_http(a), "{a}");
        }
    }
}
