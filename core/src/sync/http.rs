//! As much of HTTP/1.1 as the sync server needs, and no more: one request at
//! a time on a connection that stays open, a known length for every body,
//! and byte ranges, so that a download that broke off carries on.

use std::io::{self, Read, Write};

/// A request's head may be this long, and its body this long.
const HEAD_MAX: usize = 16 << 10;
const BODY_MAX: usize = 4 << 10;

#[derive(Debug, Default)]
pub struct Request {
    pub method: String,
    /// Without the query.
    pub path: String,
    /// Names in lower case.
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The peer wants the connection closed after the answer.
    pub close: bool,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
}

#[derive(Debug)]
pub enum Bad {
    /// The connection is over (closed, timed out, broken): nothing to answer.
    Gone,
    /// Not a request this server takes: answer with this status and close.
    Status(u16),
}

impl From<io::Error> for Bad {
    fn from(_: io::Error) -> Bad {
        Bad::Gone
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Read one request. `buf` holds what was read past the last one.
pub fn read(stream: &mut impl Read, buf: &mut Vec<u8>) -> Result<Request, Bad> {
    let mut fill = |buf: &mut Vec<u8>| -> Result<(), Bad> {
        let mut chunk = [0u8; 2048];
        match stream.read(&mut chunk)? {
            0 => Err(Bad::Gone),
            n => {
                buf.extend_from_slice(&chunk[..n]);
                Ok(())
            }
        }
    };
    let end = loop {
        if let Some(end) = find(buf, b"\r\n\r\n") {
            break end;
        }
        if buf.len() > HEAD_MAX {
            return Err(Bad::Status(431));
        }
        fill(buf)?;
    };
    let head = std::str::from_utf8(&buf[..end]).map_err(|_| Bad::Status(400))?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (method, target, version) = (first.next().unwrap_or_default(), first.next().unwrap_or_default(), first.next().unwrap_or_default());
    if method.is_empty() || !target.starts_with('/') || !version.starts_with("HTTP/1.") || first.next().is_some() {
        return Err(Bad::Status(400));
    }
    let mut req = Request { method: method.into(), path: target.split('?').next().unwrap_or_default().into(), close: version == "HTTP/1.0", ..Default::default() };
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(Bad::Status(400))?;
        req.headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    if let Some(c) = req.header("connection") {
        req.close = c.eq_ignore_ascii_case("close") || (req.close && !c.eq_ignore_ascii_case("keep-alive"));
    }
    // A body always says how long it is; chunks aren't read.
    if req.header("transfer-encoding").is_some() {
        return Err(Bad::Status(411));
    }
    let len = match req.header("content-length") {
        Some(n) => n.parse::<usize>().map_err(|_| Bad::Status(400))?,
        None => 0,
    };
    if len > BODY_MAX {
        return Err(Bad::Status(413));
    }
    let start = end + 4;
    while buf.len() < start + len {
        fill(buf)?;
    }
    req.body = buf[start..start + len].to_vec();
    buf.drain(..start + len);
    Ok(req)
}

pub enum Body {
    None,
    Bytes(Vec<u8>),
    /// `len` bytes of a file, from where it is now.
    File { file: std::fs::File, len: u64 },
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Body,
}

impl Response {
    pub fn status(status: u16) -> Response {
        Response { status, headers: Vec::new(), body: Body::None }
    }

    pub fn json(status: u16, json: Vec<u8>) -> Response {
        Response { status, headers: vec![("Content-Type", "application/json".into())], body: Body::Bytes(json) }
    }

    pub fn with(mut self, name: &'static str, value: String) -> Response {
        self.headers.push((name, value));
        self
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        206 => "Partial Content",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        411 => "Length Required",
        413 => "Content Too Large",
        416 => "Range Not Satisfiable",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

/// Send `res`. `head_only`: as for GET, without the body (HEAD). `sent` hears
/// of every piece of a file as it goes, and can stop it by returning false.
pub fn write(stream: &mut impl Write, res: Response, head_only: bool, close: bool, mut sent: impl FnMut(u64) -> bool) -> io::Result<()> {
    let len = match &res.body {
        Body::None => 0,
        Body::Bytes(b) => b.len() as u64,
        Body::File { len, .. } => *len,
    };
    let mut head = format!("HTTP/1.1 {} {}\r\n", res.status, reason(res.status));
    // Neither of these two has a body, by definition.
    if !matches!(res.status, 204 | 304) {
        head += &format!("Content-Length: {len}\r\n");
    }
    for (name, value) in &res.headers {
        head += &format!("{name}: {value}\r\n");
    }
    head += if close { "Connection: close\r\n\r\n" } else { "Connection: keep-alive\r\n\r\n" };
    stream.write_all(head.as_bytes())?;
    if !head_only {
        match res.body {
            Body::None => {}
            Body::Bytes(b) => stream.write_all(&b)?,
            Body::File { mut file, len } => {
                let mut buf = vec![0u8; 256 << 10];
                let mut left = len;
                while left > 0 {
                    let want = left.min(buf.len() as u64) as usize;
                    let n = file.read(&mut buf[..want])?;
                    // Shorter than it was when its length was sent: the peer must not take it for whole.
                    if n == 0 {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                    stream.write_all(&buf[..n])?;
                    left -= n as u64;
                    if !sent(n as u64) {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                }
            }
        }
    }
    stream.flush()
}

/// A `Range` header against a file of `size` bytes: where to start and how
/// many bytes. `Some(Err)`: it can't be met (416). None: not one range of
/// bytes, so the whole file is sent, as the standard allows.
pub fn range(header: &str, size: u64) -> Option<Result<(u64, u64), ()>> {
    let spec = header.trim().strip_prefix("bytes=")?.trim();
    let (from, to) = spec.split_once('-')?;
    let (from, to) = (from.trim(), to.trim());
    if from.is_empty() {
        // The last `n` bytes.
        let n: u64 = to.parse().ok()?;
        return Some(if n == 0 || size == 0 { Err(()) } else { Ok((size.saturating_sub(n), n.min(size))) });
    }
    let start: u64 = from.parse().ok()?;
    if start >= size {
        return Some(Err(()));
    }
    let end = if to.is_empty() { size - 1 } else { to.parse::<u64>().ok()?.min(size - 1) };
    (end >= start).then_some(Ok((start, end - start + 1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Request, Bad> {
        read(&mut text.as_bytes(), &mut Vec::new())
    }

    #[test]
    fn a_request_is_read_with_its_headers_and_body() {
        let text = "POST /v1/pair?x=1 HTTP/1.1\r\nHost: a\r\nContent-Length: 4\r\nAuthorization:  Bearer t \r\n\r\nbodyGET /v1/hello HTTP/1.1\r\nConnection: close\r\n\r\n";
        let (mut stream, mut buf) = (text.as_bytes(), Vec::new());
        let r = read(&mut stream, &mut buf).unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str(), r.body.as_slice(), r.close), ("POST", "/v1/pair", &b"body"[..], false));
        assert_eq!(r.header("authorization"), Some("Bearer t"));
        // The next one on the same connection, part of it read already.
        let r = read(&mut stream, &mut buf).unwrap();
        assert_eq!((r.path.as_str(), r.close), ("/v1/hello", true));
        assert!(matches!(read(&mut stream, &mut buf), Err(Bad::Gone)), "closed between requests");
    }

    #[test]
    fn what_is_no_request_is_refused() {
        assert!(matches!(parse("GET /a HTTP/1.0\r\n\r\n"), Ok(r) if r.close));
        assert!(matches!(parse("GET /a HTTP/1.0\r\nConnection: keep-alive\r\n\r\n"), Ok(r) if !r.close));
        for (text, status) in [
            ("hello\r\n\r\n", 400),
            ("GET a HTTP/1.1\r\n\r\n", 400),
            ("GET /a HTTP/2\r\n\r\n", 400),
            ("GET /a HTTP/1.1\r\nno colon\r\n\r\n", 400),
            ("POST /a HTTP/1.1\r\nContent-Length: x\r\n\r\n", 400),
            ("POST /a HTTP/1.1\r\nContent-Length: 999999\r\n\r\n", 413),
            ("POST /a HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n", 411),
        ] {
            assert!(matches!(parse(text), Err(Bad::Status(s)) if s == status), "{text}");
        }
        let long = format!("GET /a HTTP/1.1\r\nX: {}\r\n\r\n", "y".repeat(HEAD_MAX * 2));
        assert!(matches!(parse(&long[..HEAD_MAX + 4096]), Err(Bad::Status(431))), "a head with no end");
        assert!(matches!(parse("GET /a HTTP/1.1\r\nHost"), Err(Bad::Gone)), "cut off");
    }

    #[test]
    fn ranges_are_met_or_refused() {
        assert_eq!(range("bytes=0-", 10), Some(Ok((0, 10))));
        assert_eq!(range("bytes=4-", 10), Some(Ok((4, 6))));
        assert_eq!(range("bytes=4-5", 10), Some(Ok((4, 2))));
        assert_eq!(range("bytes=4-99", 10), Some(Ok((4, 6))), "past the end: up to it");
        assert_eq!(range("bytes=-3", 10), Some(Ok((7, 3))));
        assert_eq!(range("bytes=-30", 10), Some(Ok((0, 10))));
        assert_eq!(range("bytes=10-", 10), Some(Err(())), "nothing there");
        assert_eq!(range("bytes=0-", 0), Some(Err(())));
        assert_eq!(range("bytes=-0", 10), Some(Err(())));
        for whole in ["bytes=5-4", "bytes=0-1,4-5", "items=0-1", "bytes=a-b", "bytes=", ""] {
            assert_eq!(range(whole, 10), None, "{whole}");
        }
    }

    #[test]
    fn an_answer_says_how_long_it_is() {
        let text = |res: Response, head_only: bool, close: bool| {
            let mut out = Vec::new();
            write(&mut out, res, head_only, close, |_| true).unwrap();
            String::from_utf8(out).unwrap()
        };
        assert_eq!(text(Response::json(200, b"{}".to_vec()), false, false), "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Type: application/json\r\nConnection: keep-alive\r\n\r\n{}");
        assert_eq!(text(Response::json(200, b"{}".to_vec()), true, true), "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n");
        assert_eq!(text(Response::status(304).with("ETag", "\"x\"".into()), false, false), "HTTP/1.1 304 Not Modified\r\nETag: \"x\"\r\nConnection: keep-alive\r\n\r\n");
        assert_eq!(text(Response::status(401), false, false), "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: keep-alive\r\n\r\n", "no WWW-Authenticate: iOS would start its own sign-in");
    }
}
