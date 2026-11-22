//! Just enough HTTP/1.1: read one request (head + body), write one response.
//! What goes on to a user's vesperd is rebuilt from the parsed request (see
//! [`crate::proxy`]), so the parsing here is strict: vesperd only ever gets
//! what the portal understood.

use std::net::SocketAddr;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// The longest head read.
pub const MAX_HEAD: usize = 16 * 1024;
/// The longest body read (agents' A2A messages are the biggest).
const MAX_BODY: usize = 256 * 1024;

pub struct Request {
    pub method: String,
    /// Query included.
    pub path: String,
    /// `HTTP/1.0` or `HTTP/1.1`.
    pub version: String,
    /// Names lower-cased, in the order sent.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub peer: SocketAddr,
}

/// Where `needle` first is in `haystack`.
pub fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// An HTTP token (a method, a header name).
fn token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// No control characters but tabs: a bare CR or LF would let one header
/// hide inside another.
fn clean(s: &str) -> bool {
    !s.chars().any(|c| c.is_ascii_control() && c != '\t')
}

/// Answer `status` with `message` before giving up on the request.
async fn refuse(stream: &mut TcpStream, status: u16, message: &str) -> std::io::Result<Option<Request>> {
    stream.write_all(&Response::json(status, &serde_json::json!({ "error": message })).bytes()).await?;
    Ok(None)
}

impl Request {
    /// The next request on `stream`; `None` when it closed first or sent
    /// something that is not clean HTTP/1.x (a body too big, or chunked, is
    /// told so first). Nothing past the body is read.
    pub async fn read(stream: &mut TcpStream, peer: SocketAddr) -> std::io::Result<Option<Self>> {
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        let end = loop {
            if let Some(i) = find(&raw, b"\r\n\r\n") {
                break i + 4;
            }
            let n = stream.read(&mut chunk).await?;
            if n == 0 || raw.len() > MAX_HEAD {
                return Ok(None);
            }
            raw.extend_from_slice(&chunk[..n]);
        };
        let Some(mut req) = Self::parse(&raw[..end], peer) else { return Ok(None) };
        // Bodies come with a Content-Length: no chunked uploads to frame differently.
        if req.header("transfer-encoding").is_some() {
            return refuse(stream, 411, "Send the body with a Content-Length.").await;
        }
        let Some(want) = req.content_length() else { return Ok(None) };
        if want > MAX_BODY {
            return refuse(stream, 413, "The body is too big.").await;
        }
        if raw.len() < end + want && req.header("expect").is_some_and(|e| e.eq_ignore_ascii_case("100-continue")) {
            stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
        }
        while raw.len() < end + want {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                return Ok(None);
            }
            raw.extend_from_slice(&chunk[..n]);
        }
        req.body = raw[end..end + want].to_vec();
        Ok(Some(req))
    }

    /// A request head (through its blank line); `None` unless it is clean
    /// HTTP/1.x: a path from the root, header names that are tokens, no
    /// control characters.
    pub fn parse(head: &[u8], peer: SocketAddr) -> Option<Self> {
        let head = String::from_utf8_lossy(head);
        let mut lines = head.strip_suffix("\r\n\r\n")?.split("\r\n");
        let mut first = lines.next()?.split(' ');
        let (method, path, version) = (first.next()?, first.next()?, first.next()?);
        if first.next().is_some() || !token(method) || !path.starts_with('/') || !path.bytes().all(|b| b.is_ascii_graphic()) || !matches!(version, "HTTP/1.0" | "HTTP/1.1") {
            return None;
        }
        let mut headers = Vec::new();
        for line in lines {
            let (name, value) = line.split_once(':')?;
            if !token(name) || !clean(value) {
                return None;
            }
            headers.push((name.to_ascii_lowercase(), value.trim_matches([' ', '\t']).to_string()));
        }
        Some(Self { method: method.into(), path: path.into(), version: version.into(), headers, body: Vec::new(), peer })
    }

    /// The body's length: every `Content-Length` the same number (none: 0);
    /// `None` when they disagree or are not numbers.
    fn content_length(&self) -> Option<usize> {
        let mut lengths = self.headers.iter().filter(|(k, _)| k == "content-length").map(|(_, v)| Some(v).filter(|v| v.bytes().all(|b| b.is_ascii_digit())).and_then(|v| v.parse::<usize>().ok()));
        let first = lengths.next().unwrap_or(Some(0))?;
        lengths.all(|l| l == Some(first)).then_some(first)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn cookie(&self, name: &str) -> Option<&str> {
        self.header("cookie")?.split(';').find_map(|kv| kv.trim().strip_prefix(name)?.strip_prefix('='))
    }

    /// Path without the query.
    pub fn route(&self) -> &str {
        self.path.split('?').next().unwrap_or("/")
    }

    pub fn is_upgrade(&self) -> bool {
        self.header("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"))
    }

    /// No `Origin`, or one on this request's own host: a page elsewhere
    /// cannot use the visitor's session here.
    pub fn same_origin(&self) -> bool {
        match (self.header("origin"), self.header("host")) {
            (None, _) => true,
            (Some(origin), Some(host)) => origin.split_once("://").is_some_and(|(_, o)| o.eq_ignore_ascii_case(host)),
            (Some(_), None) => false,
        }
    }

    /// Behind an HTTPS proxy (cookies then get `Secure`).
    pub fn https(&self) -> bool {
        self.header("x-forwarded-proto").is_some_and(|p| p.eq_ignore_ascii_case("https"))
    }

    /// Where it came from: the proxy's `X-Forwarded-For` when the peer is
    /// this machine (the proxy), else the peer.
    pub fn ip(&self) -> String {
        match self.header("x-forwarded-for").and_then(|f| f.split(',').next()).map(str::trim).filter(|f| !f.is_empty()) {
            Some(f) if self.peer.ip().is_loopback() => f.to_string(),
            _ => self.peer.ip().to_string(),
        }
    }
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn new(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Self {
        Self { status, headers: vec![("Content-Type".into(), content_type.into())], body: body.into() }
    }

    pub fn json(status: u16, value: &serde_json::Value) -> Self {
        Self::new(status, "application/json", value.to_string())
    }

    pub fn page(html: impl Into<Vec<u8>>) -> Self {
        Self::new(200, "text/html; charset=utf-8", html).header("X-Frame-Options", "DENY").header("Referrer-Policy", "same-origin")
    }

    pub fn redirect(to: &str) -> Self {
        Self::new(302, "text/plain", "").header("Location", to)
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn bytes(&self) -> Vec<u8> {
        let reason = match self.status {
            200 => "OK",
            302 => "Found",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            411 => "Length Required",
            413 => "Content Too Large",
            429 => "Too Many Requests",
            502 => "Bad Gateway",
            _ => "Status",
        };
        let mut out = format!("HTTP/1.1 {} {reason}\r\n", self.status);
        for (k, v) in &self.headers {
            out.push_str(&format!("{k}: {v}\r\n"));
        }
        out.push_str(&format!("Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", self.body.len()));
        let mut bytes = out.into_bytes();
        bytes.extend_from_slice(&self.body);
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(head: &str) -> Option<Request> {
        Request::parse(head.as_bytes(), "203.0.113.9:5000".parse().unwrap())
    }

    #[test]
    fn only_clean_heads_are_understood() {
        let req = parse("POST /mcp?x=1 HTTP/1.1\r\nHost: v.example.com\r\nX-Note:  hi there \r\n\r\n").unwrap();
        assert_eq!((req.method.as_str(), req.path.as_str(), req.version.as_str(), req.route()), ("POST", "/mcp?x=1", "HTTP/1.1", "/mcp"));
        assert_eq!(req.header("x-note"), Some("hi there"));
        for bad in [
            "GET /u/r/healthz HTTP/1.1\r\nX-A: 1\nUpgrade: websocket\r\n\r\n", // a header hidden behind a bare LF
            "GET / HTTP/1.1\r\nX-A: 1\rX-Vesper-Proxy: 0\r\n\r\n",            // or a bare CR
            "GET / HTTP/1.1\r\nX-A: a\0b\r\n\r\n",
            "GET / HTTP/1.1\r\nUpgrade : websocket\r\n\r\n", // a name is a token
            "GET / HTTP/1.1\r\n folded: on\r\n\r\n",
            "GET / HTTP/1.1\r\nno colon\r\n\r\n",
            "GET / HTTP/2.0\r\n\r\n",
            "GET /\r\n\r\n",
            "GET http://elsewhere/ HTTP/1.1\r\n\r\n",
            "GET /a b HTTP/1.1\r\n\r\n",
        ] {
            assert!(parse(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn a_body_length_is_one_plain_number() {
        let len = |h: &str| parse(&format!("POST / HTTP/1.1\r\n{h}\r\n\r\n")).unwrap().content_length();
        assert_eq!(len("Host: x"), Some(0));
        assert_eq!(len("Content-Length: 12"), Some(12));
        assert_eq!(len("Content-Length: 12\r\nContent-Length: 12"), Some(12));
        assert_eq!(len("Content-Length: 12\r\nContent-Length: 13"), None, "they disagree");
        assert_eq!(len("Content-Length: +12"), None);
        assert_eq!(len("Content-Length: 1, 2"), None);
    }

    #[test]
    fn the_client_address_is_the_proxys_word_only_from_this_machine() {
        let mut req = parse("GET / HTTP/1.1\r\nX-Forwarded-For: 198.51.100.7, 10.0.0.1\r\n\r\n").unwrap();
        assert_eq!(req.ip(), "203.0.113.9", "a client elsewhere cannot say who it is");
        req.peer = "127.0.0.1:4000".parse().unwrap();
        assert_eq!(req.ip(), "198.51.100.7");
        req.headers = vec![("x-forwarded-for".into(), " , 1.2.3.4".into())];
        assert_eq!(req.ip(), "127.0.0.1", "an empty first address is no address");
    }

    /// What the portal answers `sent` with (the client stays open while it reads).
    async fn exchange(sent: &'static [u8], then: Option<&'static [u8]>) -> (Option<Request>, Vec<u8>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = tokio::spawn(async move {
            let mut c = TcpStream::connect(addr).await.unwrap();
            c.write_all(sent).await.unwrap();
            let mut got = vec![0u8; 4096];
            let n = c.read(&mut got).await.unwrap_or(0);
            if let Some(rest) = then {
                c.write_all(rest).await.unwrap();
            }
            got.truncate(n);
            got
        });
        let (mut s, peer) = listener.accept().await.unwrap();
        let req = Request::read(&mut s, peer).await.unwrap();
        drop(s);
        (req, client.await.unwrap())
    }

    #[tokio::test]
    async fn chunked_and_oversized_bodies_are_refused_and_expect_is_met() {
        let (req, answer) = exchange(b"POST /a2a HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n", None).await;
        assert!(req.is_none() && answer.starts_with(b"HTTP/1.1 411 "), "{}", String::from_utf8_lossy(&answer));
        let (req, answer) = exchange(b"POST /a2a HTTP/1.1\r\nHost: x\r\nContent-Length: 999999\r\n\r\n", None).await;
        assert!(req.is_none() && answer.starts_with(b"HTTP/1.1 413 "));
        let (req, answer) = exchange(b"POST /a2a HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\nContent-Length: 4\r\n\r\n", Some(b"body")).await;
        assert_eq!(answer, b"HTTP/1.1 100 Continue\r\n\r\n");
        assert_eq!(req.unwrap().body, b"body");
    }
}
