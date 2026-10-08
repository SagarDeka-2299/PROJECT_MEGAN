//! Just enough HTTP/1.1: read one request (head + a small body), write one
//! response. Everything past the sign-in is forwarded to the user's vesperd
//! byte for byte (WebSocket included), so the portal never needs more.

use std::net::SocketAddr;

use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;

/// The longest head, and body, read.
const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;

pub struct Request {
    pub method: String,
    /// Query included.
    pub path: String,
    /// Names lower-cased.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Every byte read so far (head and body), to forward as is.
    pub raw: Vec<u8>,
    pub peer: SocketAddr,
}

impl Request {
    /// The next request on `stream`; `None` when it closed first or sent
    /// something that is not HTTP (or too big).
    pub async fn read(stream: &mut TcpStream, peer: SocketAddr) -> std::io::Result<Option<Self>> {
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        let end = loop {
            if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            let n = stream.read(&mut chunk).await?;
            if n == 0 || raw.len() > MAX_HEAD {
                return Ok(None);
            }
            raw.extend_from_slice(&chunk[..n]);
        };
        let head = String::from_utf8_lossy(&raw[..end]).into_owned();
        let mut lines = head.split("\r\n");
        let mut first = lines.next().unwrap_or_default().split_whitespace();
        let (Some(method), Some(path)) = (first.next(), first.next()) else { return Ok(None) };
        let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())).collect();
        let mut req = Self { method: method.into(), path: path.into(), headers, body: Vec::new(), raw, peer };
        let want = req.header("content-length").and_then(|l| l.parse::<usize>().ok()).unwrap_or(0);
        if want > MAX_BODY {
            return Ok(None);
        }
        while req.raw.len() < end + want {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                return Ok(None);
            }
            req.raw.extend_from_slice(&chunk[..n]);
        }
        req.body = req.raw[end..end + want].to_vec();
        Ok(Some(req))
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
        match self.header("x-forwarded-for").and_then(|f| f.split(',').next()) {
            Some(f) if self.peer.ip().is_loopback() => f.trim().to_string(),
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
