//! Direct raw TCP JetDirect (`socket://host:9100`) printer transport.

use std::io::Write;
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::error::PrintError;
use crate::types::TcpSendResult;

/// Default raw TCP print port (HP JetDirect / AppSocket).
pub const DEFAULT_RAW_TCP_PORT: u16 = 9100;

/// Default TCP connect and write timeout in milliseconds.
pub const DEFAULT_TCP_TIMEOUT_MS: u32 = 10_000;

fn remaining_budget(deadline: Instant, timeout: Duration, action: &str) -> Result<Duration, PrintError> {
    let rem = deadline.saturating_duration_since(Instant::now());
    if rem.is_zero() {
        return Err(PrintError::Timeout(format!(
            "{action} timed out after {} ms",
            timeout.as_millis()
        )));
    }
    Ok(rem)
}

fn map_tcp_io_err(err: std::io::Error, timeout: Duration, action: &str) -> PrintError {
    if err.kind() == std::io::ErrorKind::TimedOut || err.kind() == std::io::ErrorKind::WouldBlock {
        PrintError::Timeout(format!("{action} timed out after {} ms", timeout.as_millis()))
    } else {
        PrintError::Io(err)
    }
}

fn resolve_addrs_with_deadline(
    host: &str,
    port: u16,
    deadline: Instant,
    timeout: Duration,
) -> Result<Vec<SocketAddr>, PrintError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let action = format!("resolving {host}:{port}");
    let rem = remaining_budget(deadline, timeout, &action)?;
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
            "{action} timed out after {} ms",
            timeout.as_millis()
        ))),
    }
}

/// Sends raw printer protocol bytes (ESC/POS, ZPL, TSPL, PCL, PostScript) to a TCP endpoint.
pub fn send_tcp_raw(
    host: &str,
    port: u16,
    data: &[u8],
    timeout_ms: Option<u32>,
) -> Result<TcpSendResult, PrintError> {
    let trimmed = host.trim().trim_matches(['[', ']']);
    if trimmed.is_empty() {
        return Err(PrintError::InvalidArgument("TCP printer host must not be empty".to_owned()));
    }
    if port == 0 {
        return Err(PrintError::InvalidArgument("TCP printer port must be non-zero".to_owned()));
    }

    let timeout = Duration::from_millis(u64::from(timeout_ms.unwrap_or(DEFAULT_TCP_TIMEOUT_MS).max(1)));
    let deadline = Instant::now() + timeout;
    let addrs = resolve_addrs_with_deadline(trimmed, port, deadline, timeout)?;
    if addrs.is_empty() {
        return Err(PrintError::InvalidArgument(format!(
            "no socket addresses resolved for {trimmed}:{port}"
        )));
    }

    let connect_action = format!("connecting to {trimmed}:{port}");
    let mut last_err: Option<std::io::Error> = None;
    let mut stream_opt = None;
    for addr in addrs {
        let rem = match remaining_budget(deadline, timeout, &connect_action) {
            Ok(d) => d,
            Err(timeout_err) => {
                if let Some(err) = last_err
                    && err.kind() != std::io::ErrorKind::TimedOut
                {
                    return Err(PrintError::Io(err));
                }
                return Err(timeout_err);
            },
        };
        match TcpStream::connect_timeout(&addr, rem) {
            Ok(stream) => {
                stream_opt = Some(stream);
                break;
            },
            Err(err) => last_err = Some(err),
        }
    }

    let mut stream = match stream_opt {
        Some(s) => s,
        None => {
            let err = last_err.unwrap_or_else(|| std::io::Error::other("connection failed"));
            return Err(map_tcp_io_err(err, timeout, &connect_action));
        },
    };

    let _ = stream.set_nodelay(true);
    let write_action = format!("writing to {trimmed}:{port}");
    let mut offset = 0usize;
    while offset < data.len() {
        let rem = remaining_budget(deadline, timeout, &write_action)?;
        stream.set_write_timeout(Some(rem))?;
        match stream.write(&data[offset..]) {
            Ok(0) => {
                return Err(PrintError::Io(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    format!("peer closed connection before all bytes were written to {trimmed}:{port}"),
                )));
            },
            Ok(n) => offset += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(map_tcp_io_err(err, timeout, &write_action)),
        }
    }

    let rem = remaining_budget(deadline, timeout, &write_action)?;
    stream.set_write_timeout(Some(rem))?;
    stream
        .flush()
        .map_err(|err| map_tcp_io_err(err, timeout, &write_action))?;
    let _ = stream.shutdown(Shutdown::Write);

    Ok(TcpSendResult {
        host: trimmed.to_owned(),
        port,
        bytes_sent: data.len() as u64,
    })
}
