//! Unix (Linux / macOS / BSD) local printer discovery and job control via CUPS IPP with
//! graceful `lpstat` / `lp` / `cancel` fallback.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::error::PrintError;
use crate::ipp::client::{IppCallError, ipp_cancel_job_detailed, ipp_print_job_detailed};
use crate::ipp::{ipp_get_jobs, ipp_get_printer_attributes, ipp_get_printers};
use crate::types::{
    JobState, PrintJob, PrintOptions, PrintResult, PrinterCapabilities, PrinterInfo, PrinterState,
};

const CUPS_SOCKETS: &[&str] = &["/run/cups/cups.sock", "/var/run/cups/cups.sock"];
const LOCAL_CUPS_TIMEOUT_MS: u32 = 2_000;

fn discover_cups_base_uri() -> Option<String> {
    if let Ok(server) = std::env::var("CUPS_SERVER") {
        let trimmed = server.trim();
        if !trimmed.is_empty() {
            if trimmed.starts_with('/') {
                return Some(format!("unix://{trimmed}"));
            }
            if trimmed.starts_with("ipp://") || trimmed.starts_with("http://") {
                return Some(trimmed.to_owned());
            }
            return Some(format!("ipp://{trimmed}"));
        }
    }
    for path in CUPS_SOCKETS {
        if Path::new(path).exists() {
            return Some(format!("unix://{path}"));
        }
    }
    None
}

fn cups_printer_uri(base: &str, printer_name: &str) -> String {
    let encoded_name = percent_encode_segment(printer_name);
    if let Some(sock) = base.strip_prefix("unix://") {
        let sock_only = sock.split('#').next().unwrap_or(sock);
        format!("unix://{sock_only}#/printers/{encoded_name}")
    } else {
        let trimmed = base.trim_end_matches('/');
        format!("{trimmed}/printers/{encoded_name}")
    }
}

fn percent_encode_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

pub(crate) fn list_printers() -> Result<Vec<PrinterInfo>, PrintError> {
    if let Some(base) = discover_cups_base_uri()
        && let Ok(printers) = ipp_get_printers(&base, Some(LOCAL_CUPS_TIMEOUT_MS))
    {
        return Ok(printers);
    }

    if let Ok(printers) = ipp_get_printers("ipp://127.0.0.1:631/", Some(1_000)) {
        return Ok(printers);
    }

    if let Some(printers) = list_printers_via_lpstat() {
        return Ok(printers);
    }

    Ok(Vec::new())
}

pub(crate) fn default_printer() -> Result<Option<PrinterInfo>, PrintError> {
    let printers = list_printers()?;
    Ok(printers.into_iter().find(|p| p.is_default))
}

pub(crate) fn printer_capabilities(printer_name: &str) -> Result<PrinterCapabilities, PrintError> {
    validate_printer_name(printer_name)?;
    if let Some(base) = discover_cups_base_uri() {
        let uri = cups_printer_uri(&base, printer_name);
        if let Ok(caps) = ipp_get_printer_attributes(&uri, Some(LOCAL_CUPS_TIMEOUT_MS)) {
            return Ok(caps);
        }
    }
    let tcp_uri = cups_printer_uri("ipp://127.0.0.1:631", printer_name);
    if let Ok(caps) = ipp_get_printer_attributes(&tcp_uri, Some(1_500)) {
        return Ok(caps);
    }

    // Fallback: synthesize basic capabilities if printer exists in lpstat.
    if let Some(printers) = list_printers_via_lpstat()
        && let Some(found) = printers.into_iter().find(|p| p.name == printer_name)
    {
        return Ok(PrinterCapabilities {
            printer_name: found.name,
            printer_uri: found.uri,
            document_formats: vec![
                "application/octet-stream".to_owned(),
                "application/pdf".to_owned(),
            ],
            ..PrinterCapabilities::default()
        });
    }

    Err(PrintError::Unavailable(format!(
        "no local CUPS spooler responded for printer '{printer_name}'"
    )))
}

pub(crate) fn print_raw(
    printer_name: &str,
    data: &[u8],
    options: Option<&PrintOptions>,
) -> Result<PrintResult, PrintError> {
    validate_printer_name(printer_name)?;
    if let Some(base) = discover_cups_base_uri() {
        let uri = cups_printer_uri(&base, printer_name);
        match ipp_print_job_detailed(&uri, data, options) {
            Ok(result) => return Ok(result),
            Err(IppCallError::ConnectFailed(err)) if !matches!(err, PrintError::InvalidArgument(_)) => {},
            Err(err) => return Err(err.into_error()),
        }
    }
    let tcp_uri = cups_printer_uri("ipp://127.0.0.1:631", printer_name);
    match ipp_print_job_detailed(&tcp_uri, data, options) {
        Ok(result) => return Ok(result),
        Err(IppCallError::ConnectFailed(err)) if !matches!(err, PrintError::InvalidArgument(_)) => {},
        Err(err) => return Err(err.into_error()),
    }

    print_raw_via_lp(printer_name, data, options)
}

pub(crate) fn list_jobs(printer_name: Option<&str>) -> Result<Vec<PrintJob>, PrintError> {
    if let Some(name) = printer_name {
        validate_printer_name(name)?;
    }

    if let Some(base) = discover_cups_base_uri() {
        let uri = match printer_name {
            Some(name) => cups_printer_uri(&base, name),
            None => base.clone(),
        };
        if let Ok(jobs) = ipp_get_jobs(&uri, Some("not-completed"), Some(LOCAL_CUPS_TIMEOUT_MS)) {
            return Ok(jobs);
        }
    }

    let tcp_uri = match printer_name {
        Some(name) => cups_printer_uri("ipp://127.0.0.1:631", name),
        None => "ipp://127.0.0.1:631/".to_owned(),
    };
    if let Ok(jobs) = ipp_get_jobs(&tcp_uri, Some("not-completed"), Some(1_500)) {
        return Ok(jobs);
    }

    if let Some(jobs) = list_jobs_via_lpstat(printer_name) {
        return Ok(jobs);
    }

    Ok(Vec::new())
}

pub(crate) fn cancel_job(printer_name: &str, job_id: u32) -> Result<(), PrintError> {
    validate_printer_name(printer_name)?;
    if job_id == 0 {
        return Err(PrintError::InvalidArgument("job_id must be greater than zero".to_owned()));
    }

    if let Some(base) = discover_cups_base_uri() {
        let uri = cups_printer_uri(&base, printer_name);
        match ipp_cancel_job_detailed(&uri, job_id, None, Some(LOCAL_CUPS_TIMEOUT_MS)) {
            Ok(()) => return Ok(()),
            Err(IppCallError::ConnectFailed(err)) if !matches!(err, PrintError::InvalidArgument(_)) => {},
            Err(err) => return Err(err.into_error()),
        }
    }
    let tcp_uri = cups_printer_uri("ipp://127.0.0.1:631", printer_name);
    match ipp_cancel_job_detailed(&tcp_uri, job_id, None, Some(1_500)) {
        Ok(()) => return Ok(()),
        Err(IppCallError::ConnectFailed(err)) if !matches!(err, PrintError::InvalidArgument(_)) => {},
        Err(err) => return Err(err.into_error()),
    }

    let output = Command::new("cancel")
        .arg(format!("{printer_name}-{job_id}"))
        .output()
        .map_err(|err| {
            PrintError::Unavailable(format!("local spooler and `cancel` command unavailable: {err}"))
        })?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(PrintError::Unavailable(format!(
            "failed to cancel job {printer_name}-{job_id}: {stderr}"
        )))
    }
}

fn validate_printer_name(name: &str) -> Result<(), PrintError> {
    if name.trim().is_empty()
        || name.starts_with('-')
        || name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '/' | '#'))
    {
        return Err(PrintError::InvalidArgument(
            "printer name must be non-empty, not start with '-', and contain no whitespace, '/', '#', or control characters"
                .to_owned(),
        ));
    }
    Ok(())
}

fn list_printers_via_lpstat() -> Option<Vec<PrinterInfo>> {
    let default_out = Command::new("lpstat").arg("-d").output().ok()?;
    let default_name = if default_out.status.success() {
        let text = String::from_utf8_lossy(&default_out.stdout);
        text.lines().find_map(|line| {
            let (prefix, val) = line.split_once(':')?;
            if prefix.to_ascii_lowercase().contains("default destination") {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
            None
        })
    } else {
        None
    };

    let uris_out = Command::new("lpstat").arg("-v").output().ok();
    let mut uri_map = std::collections::HashMap::<String, String>::new();
    if let Some(out) = uris_out
        && out.status.success()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            // Format: "device for <name>: <uri>"
            if let Some(rest) = line.strip_prefix("device for ")
                && let Some((name, uri)) = rest.split_once(':')
            {
                uri_map.insert(name.trim().to_owned(), uri.trim().to_owned());
            }
        }
    }

    let printers_out = Command::new("lpstat").arg("-p").output().ok()?;
    if !printers_out.status.success() {
        return Some(Vec::new());
    }

    let mut printers = Vec::new();
    for line in String::from_utf8_lossy(&printers_out.stdout).lines() {
        if let Some(rest) = line.strip_prefix("printer ") {
            let mut parts = rest.split_whitespace();
            let Some(name) = parts.next() else {
                continue;
            };
            let lower = rest.to_ascii_lowercase();
            let state = if lower.contains("disabled") {
                PrinterState::Stopped
            } else if lower.contains("now printing") {
                PrinterState::Processing
            } else if lower.contains("is idle") {
                PrinterState::Idle
            } else {
                PrinterState::Unknown
            };
            let is_default = default_name.as_deref() == Some(name);
            printers.push(PrinterInfo {
                name: name.to_owned(),
                uri: uri_map.get(name).cloned(),
                description: None,
                location: None,
                make_and_model: None,
                state,
                state_reasons: Vec::new(),
                is_default,
                is_accepting_jobs: !lower.contains("disabled"),
                is_shared: false,
                backend: "lpstat".to_owned(),
            });
        }
    }
    Some(printers)
}

fn list_jobs_via_lpstat(printer_name: Option<&str>) -> Option<Vec<PrintJob>> {
    let mut cmd = Command::new("lpstat");
    cmd.arg("-o");
    if let Some(name) = printer_name {
        cmd.arg(name);
    }
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return Some(Vec::new());
    }

    let mut jobs = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let mut parts = line.split_whitespace();
        let Some(job_token) = parts.next() else {
            continue;
        };
        let Some((queue, id_str)) = job_token.rsplit_once('-') else {
            continue;
        };
        if let Some(expected_queue) = printer_name
            && queue != expected_queue
        {
            continue;
        }
        let Ok(id) = id_str.parse::<u32>() else {
            continue;
        };
        let user = parts.next().map(str::to_owned);
        let size_bytes = parts.next().and_then(|s| s.parse::<u64>().ok());
        jobs.push(PrintJob {
            id,
            printer_name: queue.to_owned(),
            title: None,
            user,
            state: JobState::Pending,
            state_reasons: Vec::new(),
            uri: None,
            size_bytes,
            impressions_completed: None,
        });
    }
    Some(jobs)
}

fn print_raw_via_lp(
    printer_name: &str,
    data: &[u8],
    options: Option<&PrintOptions>,
) -> Result<PrintResult, PrintError> {
    let mut cmd = Command::new("lp");
    cmd.arg("-d").arg(printer_name);
    if let Some(title) = options
        .and_then(|o| o.job_name.as_deref())
        .filter(|s| !s.is_empty())
    {
        if title.chars().any(char::is_control) {
            return Err(PrintError::InvalidArgument(
                "job_name must not contain control characters".to_owned(),
            ));
        }
        cmd.arg("-t").arg(title);
    }
    if let Some(copies) = options.and_then(|o| o.copies).filter(|&c| c > 0) {
        cmd.arg("-n").arg(copies.to_string());
    }
    let fmt = options
        .and_then(|o| o.document_format.as_deref())
        .unwrap_or("application/octet-stream");
    if fmt == "application/octet-stream" {
        cmd.arg("-o").arg("raw");
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|err| {
        PrintError::Unavailable(format!("local CUPS spooler and `lp` command unavailable: {err}"))
    })?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(data)?;
    }

    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(PrintError::Unavailable(format!(
            "`lp` failed for printer '{printer_name}': {stderr}"
        )));
    }

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let job_id = parse_lp_job_id(&stdout);
    Ok(PrintResult {
        job_id,
        job_uri: None,
        job_state: JobState::Pending,
        bytes_sent: data.len() as u64,
        backend: "lp".to_owned(),
        message: if stdout.is_empty() { None } else { Some(stdout) },
    })
}

fn parse_lp_job_id(stdout: &str) -> Option<u32> {
    // Typical CUPS `lp` output: "request id is Thermal_01-42 (1 file(s))"
    for token in stdout.split_whitespace() {
        if let Some((_, id_str)) = token.rsplit_once('-')
            && let Ok(id) = id_str.parse::<u32>()
        {
            return Some(id);
        }
    }
    None
}
