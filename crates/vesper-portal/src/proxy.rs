//! Forwarding to a user's vesperd. The request is rebuilt, not copied:
//! vesperd lets a request skip its token only when it comes from its own
//! machine *and* names no proxy, and everything the portal forwards comes
//! from its machine. So what a client says about proxies (`X-Forwarded-*`,
//! `Forwarded`, `X-Vesper-Proxy`) is dropped and the portal's own headers
//! are added to every request. Then one answer comes back; bytes go both
//! ways only once vesperd accepts a WebSocket upgrade, so no second request
//! ever reaches vesperd without the rewrite.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::auth::COOKIE;
use crate::http::{find, Request, MAX_HEAD};

/// Headers never passed on: what a client claims about proxies (the portal
/// says it itself), and the hop-by-hop ones the portal sets itself.
const DROPPED: &[&str] = &[
    "x-forwarded-for",
    "x-forwarded-proto",
    "x-forwarded-host",
    "x-forwarded-prefix",
    "forwarded",
    "x-vesper-proxy",
    "connection",
    "upgrade",
    "keep-alive",
    "proxy-connection",
    "transfer-encoding",
    "te",
    "trailer",
    "content-length",
    "expect",
];

/// `req` as vesperd gets it, at `path` (query included): its headers but
/// the [`DROPPED`] ones and the portal's session cookie, then
/// `X-Forwarded-For` (the client's address), `X-Forwarded-Proto`,
/// `X-Forwarded-Host`, `X-Forwarded-Prefix` (`prefix`, for a public
/// `/u/<route>` path) and `X-Vesper-Proxy: 1`; the body as it came.
pub fn upstream(req: &Request, path: &str, prefix: Option<&str>) -> Vec<u8> {
    let mut head = format!("{} {path} {}\r\n", req.method, req.version);
    for (name, value) in &req.headers {
        match name.as_str() {
            n if DROPPED.contains(&n) => {}
            "cookie" => {
                if let Some(kept) = without_cookie(value, COOKIE) {
                    head.push_str(&format!("cookie: {kept}\r\n"));
                }
            }
            _ => head.push_str(&format!("{name}: {value}\r\n")),
        }
    }
    // One request per connection; a WebSocket keeps its upgrade.
    head.push_str(if req.is_upgrade() { "Connection: Upgrade\r\nUpgrade: websocket\r\n" } else { "Connection: close\r\n" });
    if !req.body.is_empty() || req.header("content-length").is_some() {
        head.push_str(&format!("Content-Length: {}\r\n", req.body.len()));
    }
    head.push_str(&format!("X-Forwarded-For: {}\r\n", req.ip()));
    head.push_str(&format!("X-Forwarded-Proto: {}\r\n", if req.https() { "https" } else { "http" }));
    if let Some(host) = req.header("host") {
        head.push_str(&format!("X-Forwarded-Host: {host}\r\n"));
    }
    if let Some(prefix) = prefix {
        head.push_str(&format!("X-Forwarded-Prefix: {prefix}\r\n"));
    }
    head.push_str("X-Vesper-Proxy: 1\r\n\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(&req.body);
    bytes
}

/// A `Cookie` header without the cookie `name` (`None`: nothing left):
/// the portal's session never leaves the portal.
fn without_cookie(header: &str, name: &str) -> Option<String> {
    let kept: Vec<&str> = header.split(';').map(str::trim).filter(|kv| !kv.is_empty() && kv.split_once('=').map_or(*kv, |(k, _)| k).trim() != name).collect();
    (!kept.is_empty()).then(|| kept.join("; "))
}

/// Send `request` (from [`upstream`]) to vesperd, then its answer back to
/// `client`. An `upgrade` vesperd accepts (101) carries bytes both ways from
/// then on; anything else ends with the answer, and whatever else the
/// client sends is never read.
pub async fn relay(client: &mut TcpStream, mut vesperd: TcpStream, request: &[u8], upgrade: bool) -> std::io::Result<()> {
    vesperd.write_all(request).await?;
    if upgrade {
        let (head, switched) = answer_head(&mut vesperd).await?;
        client.write_all(&head).await?;
        if switched {
            tokio::io::copy_bidirectional(client, &mut vesperd).await?;
            return Ok(());
        }
    }
    tokio::io::copy(&mut vesperd, client).await?;
    client.shutdown().await
}

/// vesperd's answer up to the end of its head (with whatever came along),
/// and whether it switched protocols.
async fn answer_head(vesperd: &mut TcpStream) -> std::io::Result<(Vec<u8>, bool)> {
    let mut head = Vec::new();
    let mut chunk = [0u8; 4096];
    while find(&head, b"\r\n\r\n").is_none() && head.len() <= MAX_HEAD {
        let n = vesperd.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&chunk[..n]);
    }
    let switched = find(&head, b"\r\n\r\n").is_some() && head.split(|&b| b == b' ').nth(1) == Some(b"101");
    Ok((head, switched))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    use super::*;

    /// `bytes` split at its blank line, the head parsed back.
    fn sent(bytes: &[u8]) -> (Request, Vec<u8>) {
        let end = find(bytes, b"\r\n\r\n").unwrap() + 4;
        (Request::parse(&bytes[..end], "127.0.0.1:1".parse().unwrap()).unwrap(), bytes[end..].to_vec())
    }

    fn all<'a>(req: &'a Request, name: &str) -> Vec<&'a str> {
        req.headers.iter().filter(|(k, _)| k == name).map(|(_, v)| v.as_str()).collect()
    }

    #[test]
    fn a_forwarded_request_says_what_the_portal_knows_and_nothing_a_client_made_up() {
        let head = "POST /u/1a0f5da0e3889bd0/a2a?x=1 HTTP/1.1\r\nHost: v.example.com\r\nX-Forwarded-For: 6.6.6.6\r\nX-Forwarded-Host: evil.example\r\n\
                    X-Forwarded-Prefix: /evil\r\nForwarded: for=6.6.6.6\r\nX-Vesper-Proxy: 0\r\nx-vesper-proxy: 0\r\nConnection: keep-alive\r\n\
                    Authorization: Bearer vsp_abc\r\nCookie: theme=dark; vesper_session=secret\r\nContent-Type: application/json\r\nContent-Length: 9\r\n\r\n";
        let mut req = Request::parse(head.as_bytes(), "203.0.113.9:5000".parse().unwrap()).unwrap();
        req.body = b"{\"a\":\r\n1}".to_vec();
        let (out, body) = sent(&upstream(&req, "/a2a?x=1", Some("/u/1a0f5da0e3889bd0")));
        assert_eq!((out.method.as_str(), out.path.as_str()), ("POST", "/a2a?x=1"));
        assert_eq!(body, req.body, "the body as it came");
        assert_eq!(all(&out, "x-forwarded-for"), ["203.0.113.9"], "the peer, not what it claimed");
        assert_eq!(all(&out, "x-forwarded-host"), ["v.example.com"]);
        assert_eq!(all(&out, "x-forwarded-prefix"), ["/u/1a0f5da0e3889bd0"]);
        assert_eq!(all(&out, "x-forwarded-proto"), ["http"]);
        assert_eq!(all(&out, "x-vesper-proxy"), ["1"]);
        assert_eq!(all(&out, "forwarded"), Vec::<&str>::new());
        assert_eq!(all(&out, "connection"), ["close"]);
        assert_eq!(all(&out, "content-length"), ["9"]);
        assert_eq!(all(&out, "authorization"), ["Bearer vsp_abc"]);
        assert_eq!(all(&out, "cookie"), ["theme=dark"], "the portal's session stays with the portal");
        assert_eq!(all(&out, "content-type"), ["application/json"]);
    }

    #[test]
    fn behind_a_proxy_on_this_machine_its_client_and_https_are_passed_on() {
        let head = "GET /api/history HTTP/1.1\r\nHost: v.example.com\r\nX-Forwarded-For: 198.51.100.7, 10.0.0.1\r\nX-Forwarded-Proto: https\r\nCookie: vesper_session=secret\r\n\r\n";
        let req = Request::parse(head.as_bytes(), "127.0.0.1:5000".parse().unwrap()).unwrap();
        let (out, body) = sent(&upstream(&req, &req.path, None));
        assert_eq!(out.path, "/api/history");
        assert!(body.is_empty());
        assert_eq!(all(&out, "x-forwarded-for"), ["198.51.100.7"]);
        assert_eq!(all(&out, "x-forwarded-proto"), ["https"]);
        assert_eq!(all(&out, "x-forwarded-prefix"), Vec::<&str>::new(), "not a /u/ path");
        assert_eq!(all(&out, "content-length"), Vec::<&str>::new(), "no body, none said");
        assert_eq!(all(&out, "cookie"), Vec::<&str>::new());
        assert_eq!(all(&out, "x-vesper-proxy"), ["1"]);
    }

    #[test]
    fn a_websocket_upgrade_keeps_its_handshake() {
        let head = "GET /telephony/twilio/media HTTP/1.1\r\nHost: v.example.com\r\nConnection: keep-alive, Upgrade\r\nUpgrade: websocket\r\n\
                    Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Protocol: audio\r\nX-Twilio-Signature: abc=\r\n\r\n";
        let req = Request::parse(head.as_bytes(), "127.0.0.1:5000".parse().unwrap()).unwrap();
        let (out, _) = sent(&upstream(&req, "/telephony/twilio/media", Some("/u/1a0f5da0e3889bd0")));
        assert!(out.is_upgrade());
        assert_eq!(all(&out, "connection"), ["Upgrade"]);
        assert_eq!(all(&out, "sec-websocket-key"), ["dGhlIHNhbXBsZSBub25jZQ=="]);
        assert_eq!(all(&out, "sec-websocket-version"), ["13"]);
        assert_eq!(all(&out, "sec-websocket-protocol"), ["audio"]);
        assert_eq!(all(&out, "x-twilio-signature"), ["abc="]);
        assert_eq!(all(&out, "x-vesper-proxy"), ["1"]);
    }

    #[test]
    fn only_the_session_cookie_is_taken_out() {
        assert_eq!(without_cookie("a=1; vesper_session=x; b=2", COOKIE).as_deref(), Some("a=1; b=2"));
        assert_eq!(without_cookie("vesper_session=x", COOKIE), None);
        assert_eq!(without_cookie("vesper_session_old=1", COOKIE).as_deref(), Some("vesper_session_old=1"));
    }

    /// Everything `s` sends until it pauses for 300 ms (or closes).
    async fn drain(s: &mut TcpStream) -> Vec<u8> {
        let mut got = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(300), s.read(&mut buf)).await {
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        got
    }

    /// A stand-in vesperd: one connection; `answer` once the request is in,
    /// then (unless it switched) it keeps listening a while, and returns all it got.
    async fn vesperd(answer: &'static [u8]) -> (u16, JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut got = drain(&mut s).await;
            s.write_all(answer).await.unwrap();
            if answer.starts_with(b"HTTP/1.1 101") {
                let mut ping = [0u8; 4];
                s.read_exact(&mut ping).await.unwrap();
                s.write_all(b"pong").await.unwrap();
            }
            got.extend(drain(&mut s).await);
            got
        });
        (port, task)
    }

    /// A portal relaying one connection to the vesperd on `port`.
    async fn portal(port: u16) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, peer) = listener.accept().await.unwrap();
            let req = Request::read(&mut s, peer).await.unwrap().unwrap();
            let up = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            let _ = relay(&mut s, up, &upstream(&req, &req.path, None), req.is_upgrade()).await;
        });
        addr
    }

    #[tokio::test]
    async fn nothing_after_the_first_request_reaches_vesperd() {
        let (port, seen) = vesperd(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await;
        let mut client = TcpStream::connect(portal(port).await).await.unwrap();
        client.write_all(b"POST /mcp HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\n\r\nbodyGET /api/secret HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
        let mut answer = Vec::new();
        let _ = client.read_to_end(&mut answer).await;
        let seen = String::from_utf8(seen.await.unwrap()).unwrap();
        assert!(answer.ends_with(b"\r\n\r\nok"));
        assert!(seen.starts_with("POST /mcp HTTP/1.1\r\n") && seen.ends_with("X-Vesper-Proxy: 1\r\n\r\nbody"), "{seen}");
    }

    #[tokio::test]
    async fn after_a_refused_upgrade_the_client_is_not_heard() {
        let (port, seen) = vesperd(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").await;
        let mut client = TcpStream::connect(portal(port).await).await.unwrap();
        client.write_all(b"GET /x HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n").await.unwrap();
        let mut head = [0u8; 12];
        client.read_exact(&mut head).await.unwrap();
        assert_eq!(&head, b"HTTP/1.1 404");
        client.write_all(b"GET /api/secret HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
        let seen = String::from_utf8(seen.await.unwrap()).unwrap();
        assert!(!seen.contains("/api/secret"), "{seen}");
    }

    #[tokio::test]
    async fn an_accepted_upgrade_carries_bytes_both_ways() {
        let (port, _seen) = vesperd(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n").await;
        let mut client = TcpStream::connect(portal(port).await).await.unwrap();
        client.write_all(b"GET /telephony/twilio/media HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n").await.unwrap();
        let mut head = vec![0u8; 4096];
        let mut n = 0;
        while find(&head[..n], b"\r\n\r\n").is_none() {
            n += client.read(&mut head[n..]).await.unwrap();
        }
        assert!(head.starts_with(b"HTTP/1.1 101"));
        client.write_all(b"ping").await.unwrap();
        let mut pong = [0u8; 4];
        client.read_exact(&mut pong).await.unwrap();
        assert_eq!(&pong, b"pong");
    }
}
