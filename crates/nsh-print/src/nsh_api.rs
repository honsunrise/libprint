//! Native Shell (`nshm`) bindings exposing the `Print` module under `"nsh-print"` with
//! `Access` capability enforcement.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use libprint::{
    DitherMode, EngineInfo, IppEndpoint, LabelSpec, MonoBitmap, PrintError, PrintJob, PrintOptions,
    PrintResult, PrinterCapabilities, PrinterInfo, QrEccLevel, ReceiptSpec, TcpSendResult,
    guess_mime_from_path, parse_ipp_uri,
};
use nsh_core::access::FileRefusal;
use nsh_core::element::{JsError, System, module};

use crate::error::NshPrintError;

const MAX_PRINT_FILE_BYTES: u64 = 64 * 1024 * 1024;
const TRUSTED_CUPS_SOCKETS: &[&str] = &[
    "/run/cups/cups.sock",
    "/var/run/cups/cups.sock",
    "/private/var/run/cups/cups.sock",
];

fn normalize_tcp_host(host: &str) -> &str {
    host.trim().trim_matches(['[', ']'])
}

fn is_trusted_cups_socket_path(socket_path: &str) -> bool {
    let path = Path::new(socket_path);
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return false;
    }
    if TRUSTED_CUPS_SOCKETS.contains(&socket_path) {
        return true;
    }
    if let Ok(cups_env) = std::env::var("CUPS_SERVER") {
        let trimmed = cups_env.trim();
        let env_path = Path::new(trimmed);
        if env_path.is_absolute()
            && !env_path
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
            && socket_path == trimmed
        {
            return true;
        }
    }
    false
}

fn format_host_port(host: &str, port: u16) -> String {
    let clean = normalize_tcp_host(host);
    if clean.contains(':') {
        format!("[{clean}]:{port}")
    } else {
        format!("{clean}:{port}")
    }
}

/// Authorizes local OS printer discovery, job inspection, and spooler submission against
/// `capabilities.application` (or unrestricted standalone sessions).
pub fn authorize_local_print(sys: &System, operation: &str) -> Result<(), NshPrintError> {
    if sys.access.is_unrestricted() || sys.access.allows_application() {
        return Ok(());
    }
    Err(NshPrintError::AccessDenied {
        message: format!(
            "nsh-print.{operation}() is not granted: add `\"application\": true` to capabilities in nsh.json"
        ),
        capability: "application".to_owned(),
        target: operation.to_owned(),
    })
}

/// Authorizes a raw TCP 9100 connection against `capabilities.network.sockets`.
pub fn authorize_tcp_network(
    sys: &System,
    host: &str,
    port: u16,
    operation: &str,
) -> Result<(), NshPrintError> {
    let clean = normalize_tcp_host(host);
    if clean.is_empty() {
        return Err(NshPrintError::Engine(PrintError::InvalidArgument(format!(
            "nsh-print.{operation}() requires a non-empty host"
        ))));
    }
    if port == 0 {
        return Err(NshPrintError::Engine(PrintError::InvalidArgument(format!(
            "nsh-print.{operation}() requires a non-zero TCP port"
        ))));
    }
    if sys.access.is_unrestricted() || sys.access.allows_socket(clean, port) {
        return Ok(());
    }
    let resource = format_host_port(clean, port);
    Err(NshPrintError::AccessDenied {
        message: format!(
            "nsh-print.{operation}({resource}) is not granted: allow `{resource}` in capabilities.network.sockets in nsh.json"
        ),
        capability: "network".to_owned(),
        target: resource,
    })
}

/// Authorizes an IPP endpoint URI.
///
/// - `ipp://` and `http://` targets require `capabilities.network.http` (POST) or
///   `capabilities.network.sockets` for the target host and port.
/// - `unix://` local CUPS socket targets require `capabilities.application` and must point to a
///   trusted host CUPS socket path.
pub fn authorize_ipp_endpoint(
    sys: &System,
    uri: &str,
    operation: &str,
) -> Result<IppEndpoint, NshPrintError> {
    let endpoint = parse_ipp_uri(uri)?;
    match &endpoint {
        IppEndpoint::Unix { socket_path, .. } => {
            authorize_local_print(sys, operation)?;
            if !sys.access.is_unrestricted() && !is_trusted_cups_socket_path(socket_path) {
                return Err(NshPrintError::AccessDenied {
                    message: format!(
                        "nsh-print.{operation}({uri}) denied: Unix socket `{socket_path}` is not a trusted host CUPS socket"
                    ),
                    capability: "application".to_owned(),
                    target: socket_path.clone(),
                });
            }
            Ok(endpoint)
        },
        IppEndpoint::Tcp { host, port, .. } => {
            let http_allowed = endpoint
                .http_url()
                .is_some_and(|url| sys.access.allows_http("POST", &url));
            if sys.access.is_unrestricted() || sys.access.allows_socket(host, *port) || http_allowed {
                return Ok(endpoint);
            }
            let resource = format_host_port(host, *port);
            Err(NshPrintError::AccessDenied {
                message: format!(
                    "nsh-print.{operation}({uri}) is not granted: allow `{resource}` in capabilities.network in nsh.json"
                ),
                capability: "network".to_owned(),
                target: resource,
            })
        },
    }
}

/// Authorizes and canonicalizes a local file path against `capabilities.fs.read`, rejecting
/// symlink escapes and `..` traversal outside granted roots.
pub fn authorize_file_read(sys: &System, path: &str, operation: &str) -> Result<PathBuf, NshPrintError> {
    if path.is_empty() || path.contains('\0') {
        return Err(NshPrintError::Engine(PrintError::InvalidArgument(format!(
            "nsh-print.{operation}() received an invalid file path"
        ))));
    }
    // Reject UNC / Win32 device paths before any filesystem metadata probe so Windows never
    // initiates outbound SMB / NTLM requests prior to capability verification.
    if !sys.access.is_unrestricted() && (path.starts_with(r"\\") || (cfg!(windows) && path.starts_with("//")))
    {
        return Err(NshPrintError::AccessDenied {
            message: format!("nsh-print.{operation}() rejected remote UNC or device path `{path}`"),
            capability: "fs.read".to_owned(),
            target: path.to_owned(),
        });
    }
    if !nsh_core::access::native_files(sys.os) {
        return Err(NshPrintError::AccessDenied {
            message: format!(
                "nsh-print.{operation}() native filesystem access is unavailable on this platform"
            ),
            capability: "fs.read".to_owned(),
            target: path.to_owned(),
        });
    }

    let data_dir = sys.data_dir.clone().unwrap_or_default();
    let authorized = sys
        .access
        .authorize_file_with_paths(Path::new(path), &data_dir, &sys.paths, false)
        .map_err(|refusal| match refusal {
            FileRefusal::NotGranted(msg) => NshPrintError::AccessDenied {
                message: format!("nsh-print.{operation}() fs.read access to `{path}` denied: {msg}"),
                capability: "fs.read".to_owned(),
                target: path.to_owned(),
            },
            FileRefusal::Invalid(msg) => NshPrintError::AccessDenied {
                message: format!("nsh-print.{operation}() rejected path `{path}`: {msg}"),
                capability: "fs.read".to_owned(),
                target: path.to_owned(),
            },
            other => NshPrintError::AccessDenied {
                message: format!("nsh-print.{operation}() fs.read access to `{path}` denied: {other}"),
                capability: "fs.read".to_owned(),
                target: path.to_owned(),
            },
        })?;

    // Resolve final canonical path to eliminate any TOCTOU symlink ambiguity before reading.
    let canonical = std::fs::canonicalize(&authorized).map_err(|err| {
        NshPrintError::Engine(PrintError::Io(std::io::Error::new(
            err.kind(),
            format!("canonicalize '{}': {err}", authorized.display()),
        )))
    })?;
    // Re-verify canonical target against capability roots.
    sys.access
        .authorize_file_with_paths(&canonical, &data_dir, &sys.paths, false)
        .map_err(|refusal| NshPrintError::AccessDenied {
            message: format!("nsh-print.{operation}() canonical target for `{path}` denied: {refusal}"),
            capability: "fs.read".to_owned(),
            target: path.to_owned(),
        })
}

fn read_authorized_file(
    sys: &System,
    path: &str,
    operation: &str,
) -> Result<(PathBuf, Vec<u8>), NshPrintError> {
    let canonical = authorize_file_read(sys, path, operation)?;
    let file = File::open(&canonical).map_err(|err| NshPrintError::Engine(PrintError::Io(err)))?;
    let fd_meta = file
        .metadata()
        .map_err(|err| NshPrintError::Engine(PrintError::Io(err)))?;
    if !fd_meta.is_file() {
        return Err(NshPrintError::Engine(PrintError::InvalidArgument(format!(
            "nsh-print.{operation}() path `{path}` must be a regular file"
        ))));
    }
    if fd_meta.len() > MAX_PRINT_FILE_BYTES {
        return Err(NshPrintError::Engine(PrintError::InvalidArgument(format!(
            "nsh-print.{operation}() file size ({} bytes) exceeds maximum allowed ({MAX_PRINT_FILE_BYTES} bytes)",
            fd_meta.len()
        ))));
    }

    // Verify the already-opened file descriptor itself resolves within granted capability roots
    // before reading any bytes, preventing concurrent path-swap TOCTOU escapes.
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd as _;
        let fd_link = format!("/proc/self/fd/{}", file.as_raw_fd());
        let fd_path =
            std::fs::read_link(&fd_link).map_err(|err| NshPrintError::Engine(PrintError::Io(err)))?;
        let data_dir = sys.data_dir.clone().unwrap_or_default();
        sys.access
            .authorize_file_with_paths(&fd_path, &data_dir, &sys.paths, false)
            .map_err(|refusal| NshPrintError::AccessDenied {
                message: format!(
                    "nsh-print.{operation}() open file descriptor target for `{path}` denied: {refusal}"
                ),
                capability: "fs.read".to_owned(),
                target: path.to_owned(),
            })?;
    }
    #[cfg(not(target_os = "linux"))]
    {
        let canonical_after = authorize_file_read(sys, path, operation)?;
        if canonical_after != canonical {
            return Err(NshPrintError::AccessDenied {
                message: format!(
                    "nsh-print.{operation}() detected concurrent path change while opening `{path}`"
                ),
                capability: "fs.read".to_owned(),
                target: path.to_owned(),
            });
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            let after_meta = std::fs::symlink_metadata(&canonical_after)
                .map_err(|err| NshPrintError::Engine(PrintError::Io(err)))?;
            if after_meta.file_type().is_symlink()
                || fd_meta.dev() != after_meta.dev()
                || fd_meta.ino() != after_meta.ino()
            {
                return Err(NshPrintError::AccessDenied {
                    message: format!(
                        "nsh-print.{operation}() detected concurrent file replacement while opening `{path}`"
                    ),
                    capability: "fs.read".to_owned(),
                    target: path.to_owned(),
                });
            }
        }
    }

    let mut bytes = Vec::with_capacity((fd_meta.len() as usize).min(1024 * 1024));
    file.take(MAX_PRINT_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| NshPrintError::Engine(PrintError::Io(err)))?;
    if bytes.len() as u64 > MAX_PRINT_FILE_BYTES {
        return Err(NshPrintError::Engine(PrintError::InvalidArgument(format!(
            "nsh-print.{operation}() file content exceeds maximum allowed ({MAX_PRINT_FILE_BYTES} bytes)"
        ))));
    }
    Ok((canonical, bytes))
}

/// Cross-platform printing, IPP, TCP 9100, and thermal receipt/label encoding module exposed to TSX.
#[module]
#[derive(Default)]
#[non_exhaustive]
pub struct Print;

#[module]
impl Print {
    /// Returns engine version, pure-Rust protocol support, and active host spooler backends.
    ///
    /// Pure metadata query — requires no OS capability.
    pub fn engine_info() -> EngineInfo {
        libprint::engine_info()
    }

    /// Encodes a declarative ESC/POS [`ReceiptSpec`] into raw printer command bytes.
    ///
    /// Pure computation — requires no OS capability.
    pub fn encode_esc_pos(spec: ReceiptSpec) -> Result<Vec<u8>, JsError> {
        libprint::encode_escpos(&spec).map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Encodes a declarative [`LabelSpec`] into a ZPL II command stream.
    ///
    /// Pure computation — requires no OS capability.
    pub fn encode_zpl(spec: LabelSpec) -> Result<Vec<u8>, JsError> {
        libprint::encode_zpl(&spec).map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Encodes a declarative [`LabelSpec`] into a TSPL / TSPL2 command stream.
    ///
    /// Pure computation — requires no OS capability.
    pub fn encode_tspl(spec: LabelSpec) -> Result<Vec<u8>, JsError> {
        libprint::encode_tspl(&spec).map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Rasterizes a QR code string into a packed 1-bit monochrome [`MonoBitmap`].
    ///
    /// Pure computation — requires no OS capability.
    pub fn rasterize_qr(
        content: String,
        module_size: Option<u16>,
        quiet_zone: Option<u16>,
        ecc: Option<QrEccLevel>,
    ) -> Result<MonoBitmap, JsError> {
        libprint::rasterize_qr(
            &content,
            module_size.unwrap_or(4),
            quiet_zone.unwrap_or(2),
            ecc.unwrap_or(QrEccLevel::Medium),
        )
        .map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Converts RGBA (`isRgba = true`, default) or 8-bit grayscale (`isRgba = false`) pixel bytes
    /// into a packed 1-bit monochrome [`MonoBitmap`] using thresholding or Floyd-Steinberg dithering.
    ///
    /// Pure computation — requires no OS capability.
    pub fn dither_bitmap(
        pixels: Vec<u8>,
        width: u32,
        height: u32,
        is_rgba: Option<bool>,
        mode: Option<DitherMode>,
        threshold: Option<u16>,
    ) -> Result<MonoBitmap, JsError> {
        let algo = mode.unwrap_or(DitherMode::FloydSteinberg);
        let thresh = threshold.unwrap_or(128);
        let res = if is_rgba.unwrap_or(true) {
            libprint::dither_rgba(&pixels, width, height, algo, thresh)
        } else {
            libprint::dither_grayscale(&pixels, width, height, algo, thresh)
        };
        res.map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Renders a packed [`MonoBitmap`] into a compact `#`/`.` ASCII preview string.
    ///
    /// Pure computation — requires no OS capability.
    pub fn bitmap_ascii_preview(bitmap: MonoBitmap) -> Result<String, JsError> {
        bitmap
            .validate()
            .map_err(|e| JsError::from(NshPrintError::from(e)))?;
        Ok(bitmap.to_ascii_preview())
    }

    /// Lists locally configured OS printers (requires `capabilities.application`).
    pub fn list_printers(sys: System) -> Result<Vec<PrinterInfo>, JsError> {
        authorize_local_print(&sys, "listPrinters").map_err(JsError::from)?;
        libprint::list_printers().map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Returns the host default printer or `null` (requires `capabilities.application`).
    pub fn default_printer(sys: System) -> Result<Option<PrinterInfo>, JsError> {
        authorize_local_print(&sys, "defaultPrinter").map_err(JsError::from)?;
        libprint::default_printer().map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Queries capabilities of a local printer queue (requires `capabilities.application`).
    pub fn printer_capabilities(printer_name: String, sys: System) -> Result<PrinterCapabilities, JsError> {
        authorize_local_print(&sys, "printerCapabilities").map_err(JsError::from)?;
        libprint::printer_capabilities(&printer_name).map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Submits raw bytes to a local printer queue (requires `capabilities.application`).
    pub fn print_raw(
        printer_name: String,
        data: Vec<u8>,
        options: Option<PrintOptions>,
        sys: System,
    ) -> Result<PrintResult, JsError> {
        authorize_local_print(&sys, "printRaw").map_err(JsError::from)?;
        libprint::print_raw(&printer_name, &data, options.as_ref())
            .map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Prints a local file to a printer queue (requires `capabilities.application` and
    /// `capabilities.fs.read` for `path`, with symlink canonicalization and single-handle read).
    pub fn print_file(
        printer_name: String,
        path: String,
        options: Option<PrintOptions>,
        sys: System,
    ) -> Result<PrintResult, JsError> {
        authorize_local_print(&sys, "printFile").map_err(JsError::from)?;
        let (canonical, bytes) = read_authorized_file(&sys, &path, "printFile").map_err(JsError::from)?;
        let mut merged = options.unwrap_or_default();
        if merged.job_name.is_none() {
            merged.job_name = canonical.file_name().and_then(|s| s.to_str()).map(str::to_owned);
        }
        if merged.document_format.is_none() {
            merged.document_format = Some(guess_mime_from_path(&canonical).to_owned());
        }
        libprint::print_raw(&printer_name, &bytes, Some(&merged))
            .map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Lists active jobs on the local print spooler (requires `capabilities.application`).
    pub fn list_jobs(printer_name: Option<String>, sys: System) -> Result<Vec<PrintJob>, JsError> {
        authorize_local_print(&sys, "listJobs").map_err(JsError::from)?;
        libprint::list_jobs(printer_name.as_deref()).map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Cancels a print job on a local printer queue (requires `capabilities.application`).
    pub fn cancel_job(printer_name: String, job_id: u32, sys: System) -> Result<(), JsError> {
        authorize_local_print(&sys, "cancelJob").map_err(JsError::from)?;
        libprint::cancel_job(&printer_name, job_id).map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Lists printers from an IPP / CUPS endpoint via `CUPS-Get-Printers`
    /// (requires `capabilities.network` for `ipp://`/`http://`, or `capabilities.application` for `unix://`).
    pub fn ipp_get_printers(
        endpoint_uri: String,
        timeout_ms: Option<u32>,
        sys: System,
    ) -> Result<Vec<PrinterInfo>, JsError> {
        authorize_ipp_endpoint(&sys, &endpoint_uri, "ippGetPrinters").map_err(JsError::from)?;
        libprint::ipp_get_printers(&endpoint_uri, timeout_ms)
            .map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Queries capabilities from an IPP printer URI via `Get-Printer-Attributes`
    /// (requires `capabilities.network` for `ipp://`/`http://`, or `capabilities.application` for `unix://`).
    pub fn ipp_get_printer_attributes(
        printer_uri: String,
        timeout_ms: Option<u32>,
        sys: System,
    ) -> Result<PrinterCapabilities, JsError> {
        authorize_ipp_endpoint(&sys, &printer_uri, "ippGetPrinterAttributes").map_err(JsError::from)?;
        libprint::ipp_get_printer_attributes(&printer_uri, timeout_ms)
            .map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Submits raw or formatted document bytes to an IPP printer URI via `Print-Job`
    /// (requires `capabilities.network` for `ipp://`/`http://`, or `capabilities.application` for `unix://`).
    pub fn ipp_print_job(
        printer_uri: String,
        data: Vec<u8>,
        options: Option<PrintOptions>,
        sys: System,
    ) -> Result<PrintResult, JsError> {
        authorize_ipp_endpoint(&sys, &printer_uri, "ippPrintJob").map_err(JsError::from)?;
        libprint::ipp_print_job(&printer_uri, &data, options.as_ref())
            .map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Lists jobs on an IPP printer URI via `Get-Jobs`
    /// (requires `capabilities.network` for `ipp://`/`http://`, or `capabilities.application` for `unix://`).
    pub fn ipp_get_jobs(
        printer_uri: String,
        which_jobs: Option<String>,
        timeout_ms: Option<u32>,
        sys: System,
    ) -> Result<Vec<PrintJob>, JsError> {
        authorize_ipp_endpoint(&sys, &printer_uri, "ippGetJobs").map_err(JsError::from)?;
        libprint::ipp_get_jobs(&printer_uri, which_jobs.as_deref(), timeout_ms)
            .map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Cancels a job on an IPP printer URI via `Cancel-Job`
    /// (requires `capabilities.network` for `ipp://`/`http://`, or `capabilities.application` for `unix://`).
    pub fn ipp_cancel_job(
        printer_uri: String,
        job_id: u32,
        user_name: Option<String>,
        timeout_ms: Option<u32>,
        sys: System,
    ) -> Result<(), JsError> {
        authorize_ipp_endpoint(&sys, &printer_uri, "ippCancelJob").map_err(JsError::from)?;
        libprint::ipp_cancel_job(&printer_uri, job_id, user_name.as_deref(), timeout_ms)
            .map_err(|e| JsError::from(NshPrintError::from(e)))
    }

    /// Sends raw printer protocol bytes directly to a TCP JetDirect (`socket://host:9100`) endpoint
    /// (requires `capabilities.network.sockets`).
    pub fn send_tcp_raw(
        host: String,
        port: u16,
        bytes: Vec<u8>,
        timeout_ms: Option<u32>,
        sys: System,
    ) -> Result<TcpSendResult, JsError> {
        authorize_tcp_network(&sys, &host, port, "sendTcpRaw").map_err(JsError::from)?;
        let clean = normalize_tcp_host(&host);
        libprint::send_tcp_raw(clean, port, &bytes, timeout_ms)
            .map_err(|e| JsError::from(NshPrintError::from(e)))
    }
}
