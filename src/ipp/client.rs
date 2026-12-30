//! Pure-Rust HTTP/1.1 IPP client over TCP (`ipp://`, `http://`) and Unix domain sockets.

use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::error::PrintError;
use crate::ipp::wire::{
    IPP_V1_1, IppAttributeGroup, IppRequest, IppResponse, IppValue, OP_CANCEL_JOB, OP_CUPS_GET_DEFAULT,
    OP_CUPS_GET_PRINTERS, OP_GET_JOBS, OP_GET_PRINTER_ATTRIBUTES, OP_PRINT_JOB,
    STATUS_CLIENT_ERROR_NOT_FOUND, TAG_JOB_ATTRIBUTES, TAG_PRINTER_ATTRIBUTES, decode_response,
    encode_request, status_code_name,
};
use crate::types::{
    JobState, PrintJob, PrintOptions, PrintResult, PrinterCapabilities, PrinterInfo, PrinterState,
};

/// Default IPP transport timeout in milliseconds.
pub const DEFAULT_IPP_TIMEOUT_MS: u32 = 10_000;

/// Default IPP TCP port (RFC 8010).
pub const DEFAULT_IPP_PORT: u16 = 631;

const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;
const MAX_HTTP_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_INTERIM_RESPONSES: usize = 4;

static REQUEST_COUNTER: AtomicU32 = AtomicU32::new(1);

fn next_request_id() -> u32 {
    let raw = REQUEST_COUNTER.fetch_add(1, Ordering::Relaxed);
    // RFC 8010 §3.1.1: request-id must be in 1..=2^31 - 1.
    let masked = raw & 0x7FFF_FFFF;
    if masked == 0 { 1 } else { masked }
}

pub(crate) enum IppCallError {
    /// Failed before establishing a connection or sending any request bytes (safe to fall back).
    ConnectFailed(PrintError),
    /// Failed after connecting/sending bytes or at the protocol/IPP layer (do not blindly retry mutating ops).
    AfterSend(PrintError),
}

impl IppCallError {
    pub(crate) fn into_error(self) -> PrintError {
        match self {
            Self::ConnectFailed(e) | Self::AfterSend(e) => e,
        }
    }
}

fn has_control_or_ws(s: &str) -> bool {
    s.bytes().any(|b| b <= 0x20 || b == 0x7F)
}

fn validate_http_host(host: &str) -> Result<(), PrintError> {
    if host.is_empty() || has_control_or_ws(host) || host.contains(['@', '/', '?', '#', '\\', '[', ']']) {
        return Err(PrintError::InvalidArgument(format!("invalid host in IPP endpoint: '{host}'")));
    }
    Ok(())
}

fn validate_host_header(host_header: &str) -> Result<(), PrintError> {
    if host_header.is_empty()
        || has_control_or_ws(host_header)
        || host_header.contains(['@', '/', '?', '#', '\\'])
    {
        return Err(PrintError::InvalidArgument(format!(
            "invalid HTTP Host header value: '{host_header}'"
        )));
    }
    Ok(())
}

fn decode_percent_segment(seg: &str) -> Result<String, PrintError> {
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(PrintError::InvalidArgument(format!(
                    "malformed percent-encoding in IPP path segment '{seg}'"
                )));
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).map_err(|_| {
                PrintError::InvalidArgument(format!("malformed percent-encoding in IPP path segment '{seg}'"))
            })?;
            let decoded = u8::from_str_radix(hex, 16).map_err(|_| {
                PrintError::InvalidArgument(format!("malformed percent-encoding in IPP path segment '{seg}'"))
            })?;
            if decoded <= 0x1F || decoded == 0x7F || decoded == b'/' || decoded == b'\\' {
                return Err(PrintError::InvalidArgument(format!(
                    "forbidden percent-encoded byte 0x{decoded:02X} in IPP path segment '{seg}'"
                )));
            }
            out.push(decoded);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn validate_http_path(path: &str) -> Result<(), PrintError> {
    if !path.starts_with('/') || has_control_or_ws(path) || path.contains(['#', '\\']) {
        return Err(PrintError::InvalidArgument(format!(
            "invalid HTTP request path in IPP endpoint: '{path}'"
        )));
    }
    let path_only = path.split('?').next().unwrap_or(path);
    for seg in path_only.split('/') {
        let decoded = decode_percent_segment(seg)?;
        if decoded == "." || decoded == ".." {
            return Err(PrintError::InvalidArgument(format!(
                "dot-segments are not permitted in IPP endpoint path: '{path}'"
            )));
        }
    }
    Ok(())
}

fn resolve_socket_addrs_with_deadline(
    host: &str,
    port: u16,
    deadline: Instant,
    timeout: Duration,
) -> Result<Vec<SocketAddr>, PrintError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let rem = remaining_budget(deadline, timeout)?;
    let host_owned = host.to_owned();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let res = (host_owned.as_str(), port)
            .to_socket_addrs()
            .map(Iterator::collect::<Vec<_>>);
        let _ = tx.send(res);
    });
    match rx.recv_timeout(rem) {
        Ok(Ok(addrs)) => Ok(addrs),
        Ok(Err(err)) => Err(PrintError::Io(std::io::Error::new(
            err.kind(),
            format!("resolve {host}:{port}: {err}"),
        ))),
        Err(_) => Err(PrintError::Timeout(format!(
            "resolving {host}:{port} timed out after {} ms",
            timeout.as_millis()
        ))),
    }
}

fn validate_unix_socket_path(socket_path: &str) -> Result<(), PrintError> {
    if socket_path.is_empty() || socket_path.bytes().any(|b| b <= 0x1F || b == 0x7F) {
        return Err(PrintError::InvalidArgument(
            "unix:// IPP URI requires a valid socket path without control characters".to_owned(),
        ));
    }
    Ok(())
}

/// Parsed IPP transport target extracted from an `ipp://`, `http://`, or `unix://` URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IppEndpoint {
    /// TCP HTTP/1.1 transport (`ipp://host[:port]/path` or `http://host[:port]/path`).
    Tcp {
        /// Original scheme (`"ipp"` or `"http"`).
        scheme: String,
        /// Target hostname or IP literal (without brackets).
        host: String,
        /// Target TCP port.
        port: u16,
        /// HTTP request path beginning with `/`.
        path: String,
        /// Canonical `ipp://...` URI sent in the IPP `printer-uri` attribute.
        ipp_uri: String,
    },
    /// Unix domain socket transport (`unix:///run/cups/cups.sock[#/printers/name]`).
    Unix {
        /// Filesystem path of the Unix domain socket.
        socket_path: String,
        /// HTTP request path beginning with `/`.
        path: String,
        /// Canonical `ipp://localhost/...` URI sent in the IPP `printer-uri` attribute.
        ipp_uri: String,
    },
}

impl IppEndpoint {
    /// Returns the canonical IPP URI used in `printer-uri` operation attributes.
    pub fn ipp_uri(&self) -> &str {
        match self {
            Self::Tcp { ipp_uri, .. } | Self::Unix { ipp_uri, .. } => ipp_uri,
        }
    }

    /// Returns an `http://host:port/path` representation for TCP endpoints, or `None` for Unix sockets.
    pub fn http_url(&self) -> Option<String> {
        match self {
            Self::Tcp { host, port, path, .. } => {
                let host_part = if host.contains(':') {
                    format!("[{host}]")
                } else {
                    host.clone()
                };
                Some(format!("http://{host_part}:{port}{path}"))
            },
            Self::Unix { .. } => None,
        }
    }
}

/// Parses an `ipp://`, `http://`, or `unix://` endpoint URI into an [`IppEndpoint`].
pub fn parse_ipp_uri(uri: &str) -> Result<IppEndpoint, PrintError> {
    let trimmed = uri.trim();
    if trimmed.is_empty() {
        return Err(PrintError::InvalidArgument("IPP endpoint URI must not be empty".to_owned()));
    }

    if let Some(rest) = trimmed.strip_prefix("unix://") {
        let (socket_path, raw_http_path) = match rest.split_once('#') {
            Some((sock, path)) => (sock, path),
            None => (rest, "/"),
        };
        validate_unix_socket_path(socket_path)?;
        let path = if raw_http_path.is_empty() || !raw_http_path.starts_with('/') {
            format!("/{raw_http_path}")
        } else {
            raw_http_path.to_owned()
        };
        validate_http_path(&path)?;
        let ipp_uri = format!("ipp://localhost{path}");
        return Ok(IppEndpoint::Unix {
            socket_path: socket_path.to_owned(),
            path,
            ipp_uri,
        });
    }

    let (scheme, default_port, rest) = if let Some(rest) = trimmed.strip_prefix("ipp://") {
        ("ipp", DEFAULT_IPP_PORT, rest)
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        ("http", 80u16, rest)
    } else {
        return Err(PrintError::InvalidArgument(format!(
            "unsupported IPP URI scheme in '{trimmed}' (expected ipp://, http://, or unix://)"
        )));
    };

    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_owned()),
        None => (rest, "/".to_owned()),
    };

    if authority.is_empty() {
        return Err(PrintError::InvalidArgument(format!("IPP URI '{trimmed}' is missing a host")));
    }

    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let close_idx = after_open.find(']').ok_or_else(|| {
            PrintError::InvalidArgument(format!("unclosed IPv6 literal in IPP URI '{trimmed}'"))
        })?;
        let host = &after_open[..close_idx];
        let port_part = &after_open[close_idx + 1..];
        let port = if port_part.is_empty() {
            default_port
        } else if let Some(p) = port_part.strip_prefix(':') {
            p.parse::<u16>().map_err(|_| {
                PrintError::InvalidArgument(format!("invalid port '{p}' in IPP URI '{trimmed}'"))
            })?
        } else {
            return Err(PrintError::InvalidArgument(format!(
                "malformed IPv6 authority in IPP URI '{trimmed}'"
            )));
        };
        (host.to_owned(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p
            .parse::<u16>()
            .map_err(|_| PrintError::InvalidArgument(format!("invalid port '{p}' in IPP URI '{trimmed}'")))?;
        (h.to_owned(), port)
    } else {
        (authority.to_owned(), default_port)
    };

    validate_http_host(&host)?;
    validate_http_path(&path)?;
    if port == 0 {
        return Err(PrintError::InvalidArgument(format!("IPP URI '{trimmed}' has port 0")));
    }

    let formatted_host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    let ipp_uri = format!("ipp://{formatted_host}:{port}{path}");

    Ok(IppEndpoint::Tcp {
        scheme: scheme.to_owned(),
        host,
        port,
        path,
        ipp_uri,
    })
}

/// Sends a raw [`IppRequest`] over HTTP/1.1 to `endpoint` and decodes the [`IppResponse`].
pub fn execute_ipp_request(
    endpoint: &IppEndpoint,
    request: &IppRequest,
    timeout_ms: Option<u32>,
) -> Result<IppResponse, PrintError> {
    execute_ipp_request_detailed(endpoint, request, timeout_ms).map_err(IppCallError::into_error)
}

fn remaining_budget(deadline: Instant, timeout: Duration) -> Result<Duration, PrintError> {
    let rem = deadline.saturating_duration_since(Instant::now());
    if rem.is_zero() {
        return Err(PrintError::Timeout(format!(
            "IPP transport timed out after {} ms",
            timeout.as_millis()
        )));
    }
    Ok(rem)
}

pub(crate) fn execute_ipp_request_detailed(
    endpoint: &IppEndpoint,
    request: &IppRequest,
    timeout_ms: Option<u32>,
) -> Result<IppResponse, IppCallError> {
    let body = encode_request(request).map_err(IppCallError::ConnectFailed)?;
    let timeout = Duration::from_millis(u64::from(timeout_ms.unwrap_or(DEFAULT_IPP_TIMEOUT_MS).max(1)));
    let deadline = Instant::now() + timeout;

    let (status_code, response_body) = match endpoint {
        IppEndpoint::Tcp { host, port, path, .. } => {
            validate_http_host(host).map_err(IppCallError::ConnectFailed)?;
            validate_http_path(path).map_err(IppCallError::ConnectFailed)?;
            if *port == 0 {
                return Err(IppCallError::ConnectFailed(PrintError::InvalidArgument(
                    "IPP endpoint TCP port must be non-zero".to_owned(),
                )));
            }
            let host_header = if host.contains(':') {
                format!("[{host}]:{port}")
            } else {
                format!("{host}:{port}")
            };
            validate_host_header(&host_header).map_err(IppCallError::ConnectFailed)?;
            let addrs = resolve_socket_addrs_with_deadline(host, *port, deadline, timeout)
                .map_err(IppCallError::ConnectFailed)?;
            if addrs.is_empty() {
                return Err(IppCallError::ConnectFailed(PrintError::InvalidArgument(format!(
                    "no socket addresses resolved for {host}:{port}"
                ))));
            }
            let mut connected = None;
            let mut last_err: Option<std::io::Error> = None;
            for addr in addrs {
                let rem = match remaining_budget(deadline, timeout) {
                    Ok(d) => d,
                    Err(timeout_err) => {
                        if let Some(err) = last_err
                            && err.kind() != std::io::ErrorKind::TimedOut
                        {
                            return Err(IppCallError::ConnectFailed(PrintError::Io(err)));
                        }
                        return Err(IppCallError::ConnectFailed(timeout_err));
                    },
                };
                match TcpStream::connect_timeout(&addr, rem) {
                    Ok(s) => {
                        connected = Some(s);
                        break;
                    },
                    Err(err) => last_err = Some(err),
                }
            }
            let mut stream = match connected {
                Some(s) => s,
                None => {
                    let err = last_err.unwrap_or_else(|| std::io::Error::other("connection failed"));
                    return Err(IppCallError::ConnectFailed(map_io_timeout(err, timeout)));
                },
            };
            let _ = stream.set_nodelay(true);
            send_and_read_http(&mut stream, &host_header, path, &body, deadline, timeout)?
        },
        IppEndpoint::Unix {
            socket_path, path, ..
        } => {
            validate_unix_socket_path(socket_path).map_err(IppCallError::ConnectFailed)?;
            validate_http_path(path).map_err(IppCallError::ConnectFailed)?;
            #[cfg(unix)]
            {
                let mut stream = UnixStream::connect(socket_path).map_err(|err| {
                    IppCallError::ConnectFailed(PrintError::Unavailable(format!(
                        "connect Unix IPP socket '{socket_path}': {err}"
                    )))
                })?;
                send_and_read_http(&mut stream, "localhost", path, &body, deadline, timeout)?
            }
            #[cfg(not(unix))]
            {
                let _ = (socket_path, path);
                return Err(IppCallError::ConnectFailed(PrintError::Unavailable(
                    "Unix domain socket IPP transport is only supported on Unix targets".to_owned(),
                )));
            }
        },
    };

    if !(200..300).contains(&status_code) {
        return Err(IppCallError::AfterSend(PrintError::Protocol(format!(
            "IPP HTTP endpoint returned status {status_code}"
        ))));
    }
    let resp = decode_response(&response_body).map_err(IppCallError::AfterSend)?;
    if resp.request_id != request.request_id {
        return Err(IppCallError::AfterSend(PrintError::Protocol(format!(
            "IPP response request-id mismatch: expected {}, got {}",
            request.request_id, resp.request_id
        ))));
    }
    Ok(resp)
}

fn map_io_timeout(err: std::io::Error, timeout: Duration) -> PrintError {
    if err.kind() == std::io::ErrorKind::TimedOut || err.kind() == std::io::ErrorKind::WouldBlock {
        PrintError::Timeout(format!("IPP transport timed out after {} ms", timeout.as_millis()))
    } else {
        PrintError::Io(err)
    }
}

trait TimedStream: Read + Write {
    fn set_read_budget(&self, dur: Option<Duration>) -> std::io::Result<()>;
    fn set_write_budget(&self, dur: Option<Duration>) -> std::io::Result<()>;
}

impl TimedStream for TcpStream {
    fn set_read_budget(&self, dur: Option<Duration>) -> std::io::Result<()> {
        self.set_read_timeout(dur)
    }

    fn set_write_budget(&self, dur: Option<Duration>) -> std::io::Result<()> {
        self.set_write_timeout(dur)
    }
}

#[cfg(unix)]
impl TimedStream for UnixStream {
    fn set_read_budget(&self, dur: Option<Duration>) -> std::io::Result<()> {
        self.set_read_timeout(dur)
    }

    fn set_write_budget(&self, dur: Option<Duration>) -> std::io::Result<()> {
        self.set_write_timeout(dur)
    }
}

fn write_all_with_deadline<S: TimedStream>(
    stream: &mut S,
    bytes: &[u8],
    deadline: Instant,
    timeout: Duration,
    wrote_any: &mut bool,
) -> Result<(), IppCallError> {
    let mut offset = 0usize;
    while offset < bytes.len() {
        let rem = remaining_budget(deadline, timeout).map_err(|e| {
            if *wrote_any {
                IppCallError::AfterSend(e)
            } else {
                IppCallError::ConnectFailed(e)
            }
        })?;
        stream.set_write_budget(Some(rem)).map_err(|e| {
            let err = PrintError::Io(e);
            if *wrote_any {
                IppCallError::AfterSend(err)
            } else {
                IppCallError::ConnectFailed(err)
            }
        })?;
        match stream.write(&bytes[offset..]) {
            Ok(0) => {
                let err = PrintError::Io(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "IPP peer closed connection while writing request",
                ));
                return Err(if *wrote_any {
                    IppCallError::AfterSend(err)
                } else {
                    IppCallError::ConnectFailed(err)
                });
            },
            Ok(n) => {
                *wrote_any = true;
                offset += n;
            },
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                let mapped = map_io_timeout(err, timeout);
                return Err(if *wrote_any {
                    IppCallError::AfterSend(mapped)
                } else {
                    IppCallError::ConnectFailed(mapped)
                });
            },
        }
    }
    Ok(())
}

fn read_more_with_deadline<S: TimedStream>(
    stream: &mut S,
    buf: &mut Vec<u8>,
    max_len: usize,
    deadline: Instant,
    timeout: Duration,
) -> Result<usize, PrintError> {
    let rem = remaining_budget(deadline, timeout)?;
    stream.set_read_budget(Some(rem))?;
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(0),
            Ok(n) => {
                if buf.len().saturating_add(n) > max_len {
                    return Err(PrintError::Protocol(format!(
                        "IPP HTTP response exceeds maximum allowed size ({max_len} bytes)"
                    )));
                }
                buf.extend_from_slice(&chunk[..n]);
                return Ok(n);
            },
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {
                let rem = remaining_budget(deadline, timeout)?;
                stream.set_read_budget(Some(rem))?;
            },
            Err(err) => return Err(map_io_timeout(err, timeout)),
        }
    }
}

enum HttpBodyFraming {
    Chunked,
    ContentLength(usize),
    CloseDelimited,
}

fn parse_http_headers(header_bytes: &[u8]) -> Result<(u16, HttpBodyFraming), PrintError> {
    let header_str = String::from_utf8_lossy(header_bytes);
    let mut lines = header_str.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| PrintError::Protocol("empty HTTP status line".to_owned()))?;
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| PrintError::Protocol(format!("invalid HTTP status line '{status_line}'")))?;

    let mut is_chunked = false;
    let mut content_length: Option<usize> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("transfer-encoding") {
                if val
                    .split(',')
                    .any(|tok| tok.trim().eq_ignore_ascii_case("chunked"))
                {
                    is_chunked = true;
                }
            } else if key.eq_ignore_ascii_case("content-length") {
                let parsed = val.parse::<usize>().map_err(|_| {
                    PrintError::Protocol(format!("invalid HTTP Content-Length header '{val}'"))
                })?;
                if let Some(prev) = content_length
                    && prev != parsed
                {
                    return Err(PrintError::Protocol("conflicting HTTP Content-Length headers".to_owned()));
                }
                content_length = Some(parsed);
            }
        }
    }

    let framing = if is_chunked {
        HttpBodyFraming::Chunked
    } else if let Some(len) = content_length {
        HttpBodyFraming::ContentLength(len)
    } else {
        HttpBodyFraming::CloseDelimited
    };
    Ok((status_code, framing))
}

fn send_and_read_http<S: TimedStream>(
    stream: &mut S,
    host_header: &str,
    path: &str,
    body: &[u8],
    deadline: Instant,
    timeout: Duration,
) -> Result<(u16, Vec<u8>), IppCallError> {
    validate_host_header(host_header).map_err(IppCallError::ConnectFailed)?;
    validate_http_path(path).map_err(IppCallError::ConnectFailed)?;

    let header = format!(
        "POST {path} HTTP/1.1\r\n\
         Host: {host_header}\r\n\
         Content-Type: application/ipp\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n",
        body.len()
    );

    let mut wrote_any = false;
    write_all_with_deadline(stream, header.as_bytes(), deadline, timeout, &mut wrote_any)?;
    write_all_with_deadline(stream, body, deadline, timeout, &mut wrote_any)?;
    let rem = remaining_budget(deadline, timeout).map_err(IppCallError::AfterSend)?;
    stream
        .set_write_budget(Some(rem))
        .map_err(|e| IppCallError::AfterSend(PrintError::Io(e)))?;
    stream
        .flush()
        .map_err(|e| IppCallError::AfterSend(map_io_timeout(e, timeout)))?;

    read_http_response(stream, deadline, timeout).map_err(IppCallError::AfterSend)
}

fn read_http_response<S: TimedStream>(
    stream: &mut S,
    deadline: Instant,
    timeout: Duration,
) -> Result<(u16, Vec<u8>), PrintError> {
    let mut raw = Vec::new();
    let mut interim_count = 0usize;

    let (status_code, framing, mut body_buf) = loop {
        let header_end = loop {
            if let Some(pos) = find_subsequence(&raw, b"\r\n\r\n") {
                if pos > MAX_HTTP_HEADER_BYTES {
                    return Err(PrintError::Protocol(format!(
                        "IPP HTTP response header exceeds {MAX_HTTP_HEADER_BYTES} bytes"
                    )));
                }
                break pos;
            }
            if raw.len() > MAX_HTTP_HEADER_BYTES {
                return Err(PrintError::Protocol(format!(
                    "IPP HTTP response header exceeds {MAX_HTTP_HEADER_BYTES} bytes"
                )));
            }
            let n = read_more_with_deadline(
                stream,
                &mut raw,
                MAX_HTTP_HEADER_BYTES.saturating_add(MAX_HTTP_RESPONSE_BYTES),
                deadline,
                timeout,
            )?;
            if n == 0 {
                return Err(PrintError::Protocol(
                    "malformed HTTP response: missing header terminator".to_owned(),
                ));
            }
        };

        let (status_code, framing) = parse_http_headers(&raw[..header_end])?;
        let remainder = raw.split_off(header_end + 4);
        if status_code == 101 {
            return Err(PrintError::Protocol(
                "IPP HTTP endpoint returned unsupported 101 Switching Protocols".to_owned(),
            ));
        }
        if (100..200).contains(&status_code) {
            interim_count += 1;
            if interim_count > MAX_INTERIM_RESPONSES {
                return Err(PrintError::Protocol("too many HTTP 1xx interim responses".to_owned()));
            }
            raw = remainder;
            continue;
        }
        break (status_code, framing, remainder);
    };

    let decoded_body = match framing {
        HttpBodyFraming::ContentLength(len) => {
            if len > MAX_HTTP_RESPONSE_BYTES {
                return Err(PrintError::Protocol(format!(
                    "IPP HTTP Content-Length ({len}) exceeds maximum allowed size ({MAX_HTTP_RESPONSE_BYTES} bytes)"
                )));
            }
            while body_buf.len() < len {
                let n = read_more_with_deadline(
                    stream,
                    &mut body_buf,
                    MAX_HTTP_RESPONSE_BYTES.saturating_add(4096),
                    deadline,
                    timeout,
                )?;
                if n == 0 {
                    return Err(PrintError::Protocol(format!(
                        "truncated HTTP body: expected {len} bytes, got {}",
                        body_buf.len()
                    )));
                }
            }
            body_buf.truncate(len);
            body_buf
        },
        HttpBodyFraming::Chunked => read_chunked_body_incremental(stream, body_buf, deadline, timeout)?,
        HttpBodyFraming::CloseDelimited => {
            if body_buf.len() > MAX_HTTP_RESPONSE_BYTES {
                return Err(PrintError::Protocol(format!(
                    "IPP HTTP response body exceeds maximum allowed size ({MAX_HTTP_RESPONSE_BYTES} bytes)"
                )));
            }
            loop {
                let n = read_more_with_deadline(
                    stream,
                    &mut body_buf,
                    MAX_HTTP_RESPONSE_BYTES,
                    deadline,
                    timeout,
                )?;
                if n == 0 {
                    break;
                }
            }
            body_buf
        },
    };

    Ok((status_code, decoded_body))
}

fn read_chunked_body_incremental<S: TimedStream>(
    stream: &mut S,
    mut buf: Vec<u8>,
    deadline: Instant,
    timeout: Duration,
) -> Result<Vec<u8>, PrintError> {
    let mut out = Vec::new();
    let mut cursor = 0usize;

    loop {
        // Locate chunk-size line ending in CRLF.
        let crlf_rel = loop {
            if let Some(pos) = find_subsequence(&buf[cursor..], b"\r\n") {
                break pos;
            }
            if buf.len() - cursor > MAX_HTTP_HEADER_BYTES {
                return Err(PrintError::Protocol("overlong HTTP chunk size line".to_owned()));
            }
            if cursor > 0 {
                buf.drain(..cursor);
                cursor = 0;
            }
            let n = read_more_with_deadline(
                stream,
                &mut buf,
                MAX_HTTP_RESPONSE_BYTES.saturating_add(MAX_HTTP_HEADER_BYTES),
                deadline,
                timeout,
            )?;
            if n == 0 {
                return Err(PrintError::Protocol("malformed chunked HTTP response".to_owned()));
            }
        };

        let size_line = String::from_utf8_lossy(&buf[cursor..cursor + crlf_rel]);
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| PrintError::Protocol(format!("invalid HTTP chunk size '{size_hex}'")))?;
        cursor += crlf_rel + 2;

        if size == 0 {
            // Read optional trailer headers + terminating CRLF.
            loop {
                let rem_slice = &buf[cursor..];
                if rem_slice.starts_with(b"\r\n") {
                    return Ok(out);
                }
                if find_subsequence(rem_slice, b"\r\n\r\n").is_some() {
                    return Ok(out);
                }
                if rem_slice.len() > MAX_HTTP_HEADER_BYTES {
                    return Err(PrintError::Protocol(
                        "HTTP chunked trailers exceed maximum allowed size".to_owned(),
                    ));
                }
                if cursor > 0 {
                    buf.drain(..cursor);
                    cursor = 0;
                }
                let n = read_more_with_deadline(
                    stream,
                    &mut buf,
                    MAX_HTTP_HEADER_BYTES.saturating_add(4096),
                    deadline,
                    timeout,
                )?;
                if n == 0 {
                    return Err(PrintError::Protocol("truncated HTTP chunked trailer terminator".to_owned()));
                }
            }
        }

        let new_total = out
            .len()
            .checked_add(size)
            .ok_or_else(|| PrintError::Protocol("HTTP chunked response size overflow".to_owned()))?;
        if new_total > MAX_HTTP_RESPONSE_BYTES {
            return Err(PrintError::Protocol(format!(
                "IPP HTTP chunked response exceeds maximum allowed size ({MAX_HTTP_RESPONSE_BYTES} bytes)"
            )));
        }

        let chunk_with_crlf = size
            .checked_add(2)
            .ok_or_else(|| PrintError::Protocol("HTTP chunk size overflow".to_owned()))?;
        while buf.len() - cursor < chunk_with_crlf {
            if cursor > 0 {
                buf.drain(..cursor);
                cursor = 0;
            }
            let n = read_more_with_deadline(
                stream,
                &mut buf,
                MAX_HTTP_RESPONSE_BYTES.saturating_add(MAX_HTTP_HEADER_BYTES),
                deadline,
                timeout,
            )?;
            if n == 0 {
                return Err(PrintError::Protocol("truncated HTTP chunk payload".to_owned()));
            }
        }

        if &buf[cursor + size..cursor + chunk_with_crlf] != b"\r\n" {
            return Err(PrintError::Protocol("HTTP chunk payload missing terminating CRLF".to_owned()));
        }
        out.extend_from_slice(&buf[cursor..cursor + size]);
        cursor += chunk_with_crlf;
        if cursor >= 8192 {
            buf.drain(..cursor);
            cursor = 0;
        }
    }
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn check_ipp_status(resp: &IppResponse) -> Result<(), PrintError> {
    if resp.is_success() {
        return Ok(());
    }
    let name = status_code_name(resp.status_code).to_owned();
    let msg = resp
        .status_message()
        .map(str::to_owned)
        .unwrap_or_else(|| name.clone());
    Err(PrintError::IppStatus {
        status_code: resp.status_code,
        status_name: name,
        message: msg,
    })
}

/// Queries printers registered on a CUPS / IPP server using `CUPS-Get-Printers` (`0x4002`).
pub fn ipp_get_printers(endpoint_uri: &str, timeout_ms: Option<u32>) -> Result<Vec<PrinterInfo>, PrintError> {
    let endpoint = parse_ipp_uri(endpoint_uri)?;
    let backend = match &endpoint {
        IppEndpoint::Unix { .. } => "cups-ipp",
        IppEndpoint::Tcp { .. } => "ipp",
    };

    let default_name = query_cups_default_name(&endpoint, timeout_ms).ok().flatten();

    let mut req = IppRequest::new(IPP_V1_1, OP_CUPS_GET_PRINTERS, next_request_id());
    req.operation_attributes_mut().push_multi(
        "requested-attributes",
        vec![
            IppValue::Keyword("printer-name".to_owned()),
            IppValue::Keyword("printer-uri-supported".to_owned()),
            IppValue::Keyword("printer-info".to_owned()),
            IppValue::Keyword("printer-location".to_owned()),
            IppValue::Keyword("printer-make-and-model".to_owned()),
            IppValue::Keyword("printer-state".to_owned()),
            IppValue::Keyword("printer-state-reasons".to_owned()),
            IppValue::Keyword("printer-is-accepting-jobs".to_owned()),
            IppValue::Keyword("printer-is-shared".to_owned()),
        ],
    );

    let resp = execute_ipp_request(&endpoint, &req, timeout_ms)?;
    if resp.status_code == STATUS_CLIENT_ERROR_NOT_FOUND {
        return Ok(Vec::new());
    }
    check_ipp_status(&resp)?;

    let mut printers = Vec::new();
    for group in resp.groups_by_tag(TAG_PRINTER_ATTRIBUTES) {
        if let Some(info) = printer_info_from_group(group, backend, default_name.as_deref()) {
            printers.push(info);
        }
    }
    Ok(printers)
}

fn query_cups_default_name(
    endpoint: &IppEndpoint,
    timeout_ms: Option<u32>,
) -> Result<Option<String>, PrintError> {
    let mut req = IppRequest::new(IPP_V1_1, OP_CUPS_GET_DEFAULT, next_request_id());
    req.operation_attributes_mut()
        .push("requested-attributes", IppValue::Keyword("printer-name".to_owned()));
    let resp = execute_ipp_request(endpoint, &req, timeout_ms)?;
    if !resp.is_success() {
        return Ok(None);
    }
    Ok(resp
        .groups_by_tag(TAG_PRINTER_ATTRIBUTES)
        .next()
        .and_then(|g| g.get_str("printer-name"))
        .map(str::to_owned))
}

fn printer_info_from_group(
    group: &IppAttributeGroup,
    backend: &str,
    default_name: Option<&str>,
) -> Option<PrinterInfo> {
    let uri = group.get_str("printer-uri-supported").map(str::to_owned);
    let name = group.get_str("printer-name").map(str::to_owned).or_else(|| {
        uri.as_deref()
            .and_then(|u| u.rsplit('/').next())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    })?;
    let state = group
        .get_i32("printer-state")
        .map(PrinterState::from_ipp_enum)
        .unwrap_or(PrinterState::Unknown);
    let state_reasons = group.get_strings("printer-state-reasons");
    let is_default = default_name.is_some_and(|d| d == name);

    Some(PrinterInfo {
        name,
        uri,
        description: group.get_str("printer-info").map(str::to_owned),
        location: group.get_str("printer-location").map(str::to_owned),
        make_and_model: group.get_str("printer-make-and-model").map(str::to_owned),
        state,
        state_reasons,
        is_default,
        is_accepting_jobs: group.get_bool("printer-is-accepting-jobs").unwrap_or(true),
        is_shared: group.get_bool("printer-is-shared").unwrap_or(false),
        backend: backend.to_owned(),
    })
}

/// Queries printer capabilities via RFC 8011 `Get-Printer-Attributes` (`0x000B`).
pub fn ipp_get_printer_attributes(
    printer_uri: &str,
    timeout_ms: Option<u32>,
) -> Result<PrinterCapabilities, PrintError> {
    let endpoint = parse_ipp_uri(printer_uri)?;
    let mut req = IppRequest::new(IPP_V1_1, OP_GET_PRINTER_ATTRIBUTES, next_request_id());
    req.operation_attributes_mut()
        .push("printer-uri", IppValue::Uri(endpoint.ipp_uri().to_owned()))
        .push("requested-attributes", IppValue::Keyword("all".to_owned()));

    let resp = execute_ipp_request(&endpoint, &req, timeout_ms)?;
    check_ipp_status(&resp)?;

    let group = resp.groups_by_tag(TAG_PRINTER_ATTRIBUTES).next().ok_or_else(|| {
        PrintError::Protocol("Get-Printer-Attributes response had no printer group".to_owned())
    })?;

    let sides_supported = group.get_strings("sides-supported");
    let duplex_supported = sides_supported.iter().any(|s| s.starts_with("two-sided"));

    let resolutions_dpi = group
        .get("printer-resolution-supported")
        .map(|attr| {
            attr.values
                .iter()
                .filter_map(IppValue::format_resolution)
                .collect()
        })
        .unwrap_or_default();

    let copies_default = group
        .get_i32("copies-default")
        .and_then(|v| u32::try_from(v).ok());
    let copies_max = group.get("copies-supported").and_then(|attr| {
        attr.first().and_then(|v| match v {
            IppValue::RangeOfInteger { upper, .. } => u32::try_from(*upper).ok(),
            IppValue::Integer(n) => u32::try_from(*n).ok(),
            _ => None,
        })
    });

    let printer_uri_out = group
        .get_str("printer-uri-supported")
        .map(str::to_owned)
        .or_else(|| Some(endpoint.ipp_uri().to_owned()));
    let printer_name = group
        .get_str("printer-name")
        .map(str::to_owned)
        .or_else(|| {
            endpoint
                .ipp_uri()
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "printer".to_owned());

    Ok(PrinterCapabilities {
        printer_name,
        printer_uri: printer_uri_out,
        document_formats: group.get_strings("document-format-supported"),
        media_supported: group.get_strings("media-supported"),
        media_default: group.get_str("media-default").map(str::to_owned),
        color_supported: group.get_bool("color-supported").unwrap_or(false),
        duplex_supported,
        sides_supported,
        resolutions_dpi,
        copies_default,
        copies_max,
        uri_security_supported: group.get_strings("uri-security-supported"),
    })
}

/// Submits a document payload via RFC 8011 `Print-Job` (`0x0002`).
pub fn ipp_print_job(
    printer_uri: &str,
    data: &[u8],
    options: Option<&PrintOptions>,
) -> Result<PrintResult, PrintError> {
    ipp_print_job_detailed(printer_uri, data, options).map_err(IppCallError::into_error)
}

pub(crate) fn ipp_print_job_detailed(
    printer_uri: &str,
    data: &[u8],
    options: Option<&PrintOptions>,
) -> Result<PrintResult, IppCallError> {
    let endpoint = parse_ipp_uri(printer_uri).map_err(IppCallError::ConnectFailed)?;
    let backend = match &endpoint {
        IppEndpoint::Unix { .. } => "cups-ipp",
        IppEndpoint::Tcp { .. } => "ipp",
    };

    let mut req = IppRequest::new(IPP_V1_1, OP_PRINT_JOB, next_request_id());
    {
        let op = req.operation_attributes_mut();
        op.push("printer-uri", IppValue::Uri(endpoint.ipp_uri().to_owned()));
        let user = options
            .and_then(|o| o.user_name.as_deref())
            .filter(|s| !s.is_empty())
            .unwrap_or("libprint");
        op.push("requesting-user-name", IppValue::NameWithoutLanguage(user.to_owned()));
        if let Some(job_name) = options
            .and_then(|o| o.job_name.as_deref())
            .filter(|s| !s.is_empty())
        {
            op.push("job-name", IppValue::NameWithoutLanguage(job_name.to_owned()));
        }
        let format = options
            .and_then(|o| o.document_format.as_deref())
            .filter(|s| !s.is_empty())
            .unwrap_or("application/octet-stream");
        op.push("document-format", IppValue::MimeMediaType(format.to_owned()));
    }

    let mut job_group = IppAttributeGroup::new(TAG_JOB_ATTRIBUTES);
    if let Some(copies) = options.and_then(|o| o.copies).filter(|&c| c > 0) {
        let copies_i32 = i32::try_from(copies).map_err(|_| {
            IppCallError::ConnectFailed(PrintError::InvalidArgument(format!(
                "IPP copies count ({copies}) exceeds maximum signed 32-bit integer"
            )))
        })?;
        job_group.push("copies", IppValue::Integer(copies_i32));
    }
    if let Some(media) = options.and_then(|o| o.media.as_deref()).filter(|s| !s.is_empty()) {
        job_group.push("media", IppValue::Keyword(media.to_owned()));
    }
    if let Some(sides) = options.and_then(|o| o.sides.as_deref()).filter(|s| !s.is_empty()) {
        job_group.push("sides", IppValue::Keyword(sides.to_owned()));
    }
    if !job_group.attributes.is_empty() {
        req.groups.push(job_group);
    }

    req.payload = data.to_vec();

    let timeout_ms = options.and_then(|o| o.timeout_ms);
    let resp = execute_ipp_request_detailed(&endpoint, &req, timeout_ms)?;
    check_ipp_status(&resp).map_err(IppCallError::AfterSend)?;

    let job_attrs = resp.groups_by_tag(TAG_JOB_ATTRIBUTES).next();
    let job_id = job_attrs
        .and_then(|g| g.get_i32("job-id"))
        .and_then(|id| u32::try_from(id).ok());
    let job_uri = job_attrs.and_then(|g| g.get_str("job-uri")).map(str::to_owned);
    let job_state = job_attrs
        .and_then(|g| g.get_i32("job-state"))
        .map(JobState::from_ipp_enum)
        .unwrap_or(JobState::Pending);

    Ok(PrintResult {
        job_id,
        job_uri,
        job_state,
        bytes_sent: data.len() as u64,
        backend: backend.to_owned(),
        message: resp.status_message().map(str::to_owned),
    })
}

/// Lists print jobs on a printer queue via RFC 8011 `Get-Jobs` (`0x000A`).
pub fn ipp_get_jobs(
    printer_uri: &str,
    which_jobs: Option<&str>,
    timeout_ms: Option<u32>,
) -> Result<Vec<PrintJob>, PrintError> {
    let endpoint = parse_ipp_uri(printer_uri)?;
    let fallback_printer = endpoint
        .ipp_uri()
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("printer")
        .to_owned();

    let mut req = IppRequest::new(IPP_V1_1, OP_GET_JOBS, next_request_id());
    {
        let op = req.operation_attributes_mut();
        op.push("printer-uri", IppValue::Uri(endpoint.ipp_uri().to_owned()));
        if let Some(which) = which_jobs.filter(|s| !s.is_empty()) {
            op.push("which-jobs", IppValue::Keyword(which.to_owned()));
        }
        op.push_multi(
            "requested-attributes",
            vec![
                IppValue::Keyword("job-id".to_owned()),
                IppValue::Keyword("job-uri".to_owned()),
                IppValue::Keyword("job-name".to_owned()),
                IppValue::Keyword("job-originating-user-name".to_owned()),
                IppValue::Keyword("job-state".to_owned()),
                IppValue::Keyword("job-state-reasons".to_owned()),
                IppValue::Keyword("job-k-octets".to_owned()),
                IppValue::Keyword("job-impressions-completed".to_owned()),
                IppValue::Keyword("job-printer-uri".to_owned()),
            ],
        );
    }

    let resp = execute_ipp_request(&endpoint, &req, timeout_ms)?;
    if resp.status_code == STATUS_CLIENT_ERROR_NOT_FOUND {
        return Ok(Vec::new());
    }
    check_ipp_status(&resp)?;

    let mut jobs = Vec::new();
    for group in resp.groups_by_tag(TAG_JOB_ATTRIBUTES) {
        let Some(id) = group.get_i32("job-id").and_then(|v| u32::try_from(v).ok()) else {
            continue;
        };
        let printer_name = group
            .get_str("job-printer-uri")
            .and_then(|u| u.rsplit('/').next())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| fallback_printer.clone());
        let state = group
            .get_i32("job-state")
            .map(JobState::from_ipp_enum)
            .unwrap_or(JobState::Unknown);
        let size_bytes = group
            .get_i32("job-k-octets")
            .and_then(|k| u64::try_from(k).ok())
            .map(|k| k.saturating_mul(1024));
        let impressions_completed = group
            .get_i32("job-impressions-completed")
            .and_then(|v| u32::try_from(v).ok());

        jobs.push(PrintJob {
            id,
            printer_name,
            title: group.get_str("job-name").map(str::to_owned),
            user: group.get_str("job-originating-user-name").map(str::to_owned),
            state,
            state_reasons: group.get_strings("job-state-reasons"),
            uri: group.get_str("job-uri").map(str::to_owned),
            size_bytes,
            impressions_completed,
        });
    }
    Ok(jobs)
}

/// Cancels a print job via RFC 8011 `Cancel-Job` (`0x0008`).
pub fn ipp_cancel_job(
    printer_uri: &str,
    job_id: u32,
    user_name: Option<&str>,
    timeout_ms: Option<u32>,
) -> Result<(), PrintError> {
    ipp_cancel_job_detailed(printer_uri, job_id, user_name, timeout_ms).map_err(IppCallError::into_error)
}

pub(crate) fn ipp_cancel_job_detailed(
    printer_uri: &str,
    job_id: u32,
    user_name: Option<&str>,
    timeout_ms: Option<u32>,
) -> Result<(), IppCallError> {
    if job_id == 0 {
        return Err(IppCallError::ConnectFailed(PrintError::InvalidArgument(
            "IPP job_id must be greater than zero".to_owned(),
        )));
    }
    let job_id_i32 = i32::try_from(job_id).map_err(|_| {
        IppCallError::ConnectFailed(PrintError::InvalidArgument(format!(
            "IPP job_id ({job_id}) exceeds maximum signed 32-bit integer"
        )))
    })?;
    let endpoint = parse_ipp_uri(printer_uri).map_err(IppCallError::ConnectFailed)?;
    let mut req = IppRequest::new(IPP_V1_1, OP_CANCEL_JOB, next_request_id());
    {
        let op = req.operation_attributes_mut();
        op.push("printer-uri", IppValue::Uri(endpoint.ipp_uri().to_owned()));
        op.push("job-id", IppValue::Integer(job_id_i32));
        let user = user_name.filter(|s| !s.is_empty()).unwrap_or("libprint");
        op.push("requesting-user-name", IppValue::NameWithoutLanguage(user.to_owned()));
    }

    let resp = execute_ipp_request_detailed(&endpoint, &req, timeout_ms)?;
    check_ipp_status(&resp).map_err(IppCallError::AfterSend)
}
