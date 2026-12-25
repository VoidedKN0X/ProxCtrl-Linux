// SPDX-License-Identifier: GPL-3.0-only
//! Opens a TCP connection to a name with several addresses (RFC 8305, "happy eyeballs"). The same file
//! in every Ctrl app that opens its own sockets.
//!
//! With a VPN on, a phone often has an IPv6 address that leads nowhere: connecting to it isn't refused,
//! it just stays silent. Trying the addresses one after the other then costs the whole time limit
//! before IPv4 is asked. So the next address starts a moment after the one before it, and the first
//! that answers is used.

use std::io::{Error, ErrorKind, Result};
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::TcpStream;

/// How long one address may stay silent before the next one is tried beside it.
const NEXT_AFTER: Duration = Duration::from_millis(300);

/// Connects to `host` (a name or an address, without brackets) within `limit`.
pub async fn connect(host: &str, port: u16, limit: Duration) -> Result<TcpStream> {
    let all = async {
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await?.collect();
        first(addrs).await
    };
    tokio::time::timeout(limit, all).await.unwrap_or_else(|_| Err(ErrorKind::TimedOut.into()))
}

/// The same for code that blocks. Not from inside the async runtime's own threads.
#[allow(dead_code)]
pub fn connect_blocking(rt: &tokio::runtime::Runtime, host: &str, port: u16, limit: Duration) -> Result<std::net::TcpStream> {
    let s = rt.block_on(connect(host, port, limit))?.into_std()?;
    s.set_nonblocking(false)?;
    s.set_read_timeout(Some(limit))?;
    s.set_write_timeout(Some(limit))?;
    Ok(s)
}

/// The kinds of address in turn, the resolver's favourite first.
fn in_turn(addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let Some(six) = addrs.first().map(|a| a.is_ipv6()) else { return addrs };
    let (a, b): (Vec<_>, Vec<_>) = addrs.into_iter().partition(|x| x.is_ipv6() == six);
    let (mut a, mut b) = (a.into_iter(), b.into_iter());
    let mut out = Vec::new();
    loop {
        match (a.next(), b.next()) {
            (None, None) => return out,
            (x, y) => out.extend(x.into_iter().chain(y)),
        }
    }
}

/// How much a failure says about the server: refused means it is there.
fn says(e: &Error) -> u8 {
    match e.kind() {
        ErrorKind::ConnectionRefused => 3,
        ErrorKind::TimedOut => 2,
        _ => 1,
    }
}

/// The first of `addrs` that answers.
async fn first(addrs: Vec<SocketAddr>) -> Result<TcpStream> {
    let mut waiting = in_turn(addrs).into_iter();
    let mut tries = tokio::task::JoinSet::new();
    let mut worst: Option<Error> = None;
    loop {
        let next = waiting.next();
        let more = next.is_some();
        if let Some(a) = next {
            tries.spawn(TcpStream::connect(a));
        } else if tries.is_empty() {
            return Err(worst.unwrap_or_else(|| ErrorKind::NotFound.into()));
        }
        // A failure starts the next address at once, silence after a moment.
        let done = if more { tokio::time::timeout(NEXT_AFTER, tries.join_next()).await.ok().flatten() } else { tries.join_next().await };
        match done {
            // Dropping `tries` ends the others.
            Some(Ok(Ok(s))) => return Ok(s),
            Some(Ok(Err(e))) if worst.as_ref().is_none_or(|w| says(&e) >= says(w)) => worst = Some(e),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    /// An address that never answers: a listener whose queue is full drops what comes next.
    async fn silent() -> (SocketAddr, tokio::net::TcpListener, Vec<tokio::task::JoinHandle<()>>) {
        let s = tokio::net::TcpSocket::new_v4().unwrap();
        s.bind(a("127.0.0.1:0")).unwrap();
        let l = s.listen(1).unwrap();
        let addr = l.local_addr().unwrap();
        let fill = (0..6)
            .map(|_| {
                tokio::spawn(async move {
                    let _s = TcpStream::connect(addr).await;
                    std::future::pending::<()>().await;
                })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(200)).await;
        (addr, l, fill)
    }

    #[test]
    fn the_kinds_take_turns() {
        let got = in_turn(vec![a("[::1]:1"), a("[::2]:1"), a("10.0.0.1:1"), a("10.0.0.2:1"), a("10.0.0.3:1")]);
        assert_eq!(got, vec![a("[::1]:1"), a("10.0.0.1:1"), a("[::2]:1"), a("10.0.0.2:1"), a("10.0.0.3:1")]);
        assert!(in_turn(vec![]).is_empty());
    }

    #[tokio::test]
    async fn a_silent_address_first_costs_a_moment() {
        let (dead, _l, _fill) = silent().await;
        // It really is silent.
        assert!(tokio::time::timeout(Duration::from_millis(900), TcpStream::connect(dead)).await.is_err());
        let live = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = live.local_addr().unwrap();
        let t = std::time::Instant::now();
        let s = first(vec![dead, addr]).await.unwrap();
        assert_eq!(s.peer_addr().unwrap(), addr);
        assert!(t.elapsed() < Duration::from_millis(900), "{:?}", t.elapsed());
    }

    #[tokio::test]
    async fn a_refused_address_first_costs_nothing() {
        let gone = { std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap() };
        let live = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let t = std::time::Instant::now();
        assert!(first(vec![gone, live.local_addr().unwrap()]).await.is_ok());
        assert!(t.elapsed() < Duration::from_millis(250));
        assert_eq!(first(vec![gone]).await.unwrap_err().kind(), ErrorKind::ConnectionRefused);
        assert!(first(vec![]).await.is_err());
    }

    #[tokio::test]
    async fn all_silent_ends_at_the_limit() {
        let (dead, _l, _fill) = silent().await;
        let e = connect("127.0.0.1", dead.port(), Duration::from_millis(700)).await.unwrap_err();
        assert_eq!(e.kind(), ErrorKind::TimedOut);
    }
}
