//! A small blocking HTTPS/1.1 client for calendar services.
//!
//! It deliberately does only what the calendar code needs: arbitrary methods
//! (PROPFIND/REPORT for CalDAV), no automatic redirects (callers re-check each
//! hop), size-limited bodies, timeouts, and an optional address filter that is
//! applied to the resolved IP actually connected to.
use native_tls::TlsConnector;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub url: Url,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Debug)]
pub enum HttpError {
    /// The response exceeded the caller's size limit.
    TooLarge,
    /// The destination address was refused by the caller's filter.
    Blocked,
    Failed(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge => write!(f, "response too large"),
            Self::Blocked => write!(f, "destination not allowed"),
            Self::Failed(error) => write!(f, "{error}"),
        }
    }
}

pub struct Request<'a> {
    pub method: &'a str,
    pub url: &'a Url,
    pub headers: &'a [(&'a str, String)],
    pub body: Option<&'a [u8]>,
    pub limit: usize,
    /// Only connect to addresses this returns true for.
    pub allow_address: Option<&'a dyn Fn(&IpAddr) -> bool>,
}

/// True for addresses on the public internet (not loopback, private,
/// link-local, multicast, documentation, CGNAT or unique-local ranges).
pub fn is_public(address: &IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || a == 0
                || (a == 100 && (64..=127).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && (b == 18 || b == 19))
                || a >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(&IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80
                || first == 0x2001 && v6.segments()[1] == 0x0db8)
        }
    }
}

pub fn send(request: &Request<'_>) -> Result<Response, HttpError> {
    let url = request.url;
    if url.scheme() != "https" {
        return Err(HttpError::Blocked);
    }
    let host = url.host_str().ok_or(HttpError::Blocked)?.to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    let addresses: Vec<SocketAddr> = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|error| HttpError::Failed(format!("could not resolve {host}: {error}")))?
        .collect();
    if addresses.is_empty() {
        return Err(HttpError::Failed(format!("could not resolve {host}")));
    }
    if let Some(allow) = request.allow_address
        && addresses.iter().any(|address| !allow(&address.ip()))
    {
        return Err(HttpError::Blocked);
    }
    let mut last_error = None;
    let mut stream = None;
    for address in &addresses {
        match TcpStream::connect_timeout(address, TIMEOUT) {
            Ok(connected) => {
                stream = Some(connected);
                break;
            }
            Err(error) => last_error = Some(error),
        }
    }
    let stream = stream.ok_or_else(|| {
        HttpError::Failed(format!(
            "could not connect to {host}: {}",
            last_error.map(|e| e.to_string()).unwrap_or_default()
        ))
    })?;
    stream.set_read_timeout(Some(TIMEOUT)).ok();
    stream.set_write_timeout(Some(TIMEOUT)).ok();
    let connector = TlsConnector::new().map_err(|e| HttpError::Failed(e.to_string()))?;
    let mut tls = connector
        .connect(&host, stream)
        .map_err(|e| HttpError::Failed(format!("secure connection to {host} failed: {e}")))?;

    let mut target = url.path().to_string();
    if target.is_empty() {
        target.push('/');
    }
    if let Some(query) = url.query() {
        target.push('?');
        target.push_str(query);
    }
    let body = request.body.unwrap_or_default();
    let mut head = format!(
        "{} {target} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Omarchy-Mail/0.1\r\nAccept-Encoding: identity\r\nConnection: close\r\n",
        request.method
    );
    for (name, value) in request.headers {
        if value.contains(['\r', '\n']) {
            return Err(HttpError::Failed("invalid header".into()));
        }
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if request.body.is_some() || !matches!(request.method, "GET" | "HEAD" | "DELETE") {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    tls.write_all(head.as_bytes())
        .and_then(|_| tls.write_all(body))
        .and_then(|_| tls.flush())
        .map_err(|e| HttpError::Failed(e.to_string()))?;

    read_response(
        &mut tls,
        request.limit,
        request.method == "HEAD",
        url.clone(),
    )
}

fn read_response(
    stream: &mut impl Read,
    limit: usize,
    head_only: bool,
    url: Url,
) -> Result<Response, HttpError> {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 16 * 1024];
    let header_end = loop {
        if let Some(end) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            break end;
        }
        if buffer.len() > 64 * 1024 {
            return Err(HttpError::Failed("response headers too large".into()));
        }
        let read = stream
            .read(&mut chunk)
            .map_err(|e| HttpError::Failed(e.to_string()))?;
        if read == 0 {
            return Err(HttpError::Failed("connection closed early".into()));
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| HttpError::Failed("invalid HTTP response".into()))?;
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_string(), value.trim().to_string()))
        .collect::<Vec<_>>();
    let mut response = Response {
        status,
        headers,
        body: Vec::new(),
        url,
    };
    if head_only || status == 204 || status == 304 || (100..200).contains(&status) {
        return Ok(response);
    }
    let mut rest = buffer[header_end + 4..].to_vec();
    let chunked = response
        .header("Transfer-Encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
    let length = response
        .header("Content-Length")
        .and_then(|value| value.parse::<usize>().ok());
    if length.is_some_and(|length| length > limit) {
        return Err(HttpError::TooLarge);
    }
    // Read the remaining body, bounded by the limit (chunk framing adds a little).
    let ceiling = limit + if chunked { 64 * 1024 } else { 0 };
    loop {
        if length.is_some_and(|length| rest.len() >= length) {
            break;
        }
        if chunked && rest.ends_with(b"0\r\n\r\n") {
            break;
        }
        if rest.len() > ceiling {
            return Err(HttpError::TooLarge);
        }
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => rest.extend_from_slice(&chunk[..read]),
            // TLS servers often close without close_notify after the body.
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(HttpError::Failed(error.to_string())),
        }
    }
    let body = if chunked {
        decode_chunked(&rest)?
    } else {
        rest
    };
    if body.len() > limit {
        return Err(HttpError::TooLarge);
    }
    response.body = match length {
        Some(length) if !chunked => body.into_iter().take(length).collect(),
        _ => body,
    };
    Ok(response)
}

fn decode_chunked(mut body: &[u8]) -> Result<Vec<u8>, HttpError> {
    let mut decoded = Vec::new();
    loop {
        let Some(line_end) = body.windows(2).position(|w| w == b"\r\n") else {
            return Ok(decoded);
        };
        let size_text = String::from_utf8_lossy(&body[..line_end]);
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| HttpError::Failed("invalid chunked response".into()))?;
        body = &body[line_end + 2..];
        if size == 0 {
            return Ok(decoded);
        }
        if body.len() < size {
            return Err(HttpError::Failed("truncated chunked response".into()));
        }
        decoded.extend_from_slice(&body[..size]);
        body = body.get(size + 2..).unwrap_or_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_public_and_private_addresses() {
        for private in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.1.130",
            "172.16.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "fd00::1",
            "::ffff:10.0.0.1",
            "224.0.0.1",
        ] {
            assert!(!is_public(&private.parse().unwrap()), "{private}");
        }
        for public in ["1.1.1.1", "17.253.144.10", "2a00:1450:4009:81a::200e"] {
            assert!(is_public(&public.parse().unwrap()), "{public}");
        }
    }

    #[test]
    fn reads_length_chunked_and_close_delimited_bodies() {
        let url = Url::parse("https://example.com/").unwrap();
        let fixed = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nETag: \"v1\"\r\n\r\nhelloEXTRA";
        let response = read_response(&mut &fixed[..], 100, false, url.clone()).unwrap();
        assert_eq!(
            (response.status, response.body.as_slice()),
            (200, &b"hello"[..])
        );
        assert_eq!(response.header("etag"), Some("\"v1\""));
        let chunked = b"HTTP/1.1 207 Multi\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nab\r\n\r\n3\r\ncde\r\n0\r\n\r\n";
        let response = read_response(&mut &chunked[..], 100, false, url.clone()).unwrap();
        assert_eq!(response.body, b"ab\r\ncde");
        let closed = b"HTTP/1.0 200 OK\r\n\r\nall of it";
        assert_eq!(
            read_response(&mut &closed[..], 100, false, url.clone())
                .unwrap()
                .body,
            b"all of it"
        );
        let big = b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\n";
        assert!(matches!(
            read_response(&mut &big[..], 100, false, url.clone()),
            Err(HttpError::TooLarge)
        ));
        let no_content = b"HTTP/1.1 204 No Content\r\n\r\n";
        assert!(
            read_response(&mut &no_content[..], 100, false, url)
                .unwrap()
                .body
                .is_empty()
        );
    }
}
