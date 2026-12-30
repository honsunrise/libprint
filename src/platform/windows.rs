//! Windows local printer discovery, raw spooling, and job control via Win32 `winspool.drv`.

use std::ffi::c_void;
use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, GetLastError};
use windows_sys::Win32::Graphics::Printing::{
    ClosePrinter, DOC_INFO_1W, EndDocPrinter, EndPagePrinter, EnumJobsW, EnumPrintersW, GetDefaultPrinterW,
    JOB_CONTROL_CANCEL, JOB_INFO_1W, JOB_STATUS_COMPLETE, JOB_STATUS_DELETED, JOB_STATUS_DELETING,
    JOB_STATUS_ERROR, JOB_STATUS_PAUSED, JOB_STATUS_PRINTED, JOB_STATUS_PRINTING, JOB_STATUS_SPOOLING,
    OpenPrinterW, PRINTER_ATTRIBUTE_SHARED, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL, PRINTER_HANDLE,
    PRINTER_INFO_2W, PRINTER_STATUS_BUSY, PRINTER_STATUS_ERROR, PRINTER_STATUS_OFFLINE,
    PRINTER_STATUS_PAUSED, PRINTER_STATUS_PRINTING, SetJobW, StartDocPrinterW, StartPagePrinter,
    WritePrinter,
};

use crate::error::PrintError;
use crate::types::{
    JobState, PrintJob, PrintOptions, PrintResult, PrinterCapabilities, PrinterInfo, PrinterState,
};

struct PrinterGuard(PRINTER_HANDLE);

impl Drop for PrinterGuard {
    fn drop(&mut self) {
        if !self.0.Value.is_null() {
            // SAFETY: `self.0` is a valid handle returned by `OpenPrinterW` and is closed once on drop.
            unsafe {
                let _ = ClosePrinter(self.0);
            }
        }
    }
}

fn encode_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_ptr_to_option(ptr: *const u16) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Win32 spooler structures populate non-null `PWSTR` pointers with NUL-terminated UTF-16 strings
    // living inside the caller-allocated buffer returned by `EnumPrintersW` / `EnumJobsW`.
    // Reading via `read_unaligned` avoids any alignment assumptions on pointers inside Win32 buffers.
    unsafe {
        let mut units = Vec::new();
        let mut len = 0usize;
        loop {
            let code_unit = ptr::read_unaligned(ptr.add(len));
            if code_unit == 0 {
                break;
            }
            units.push(code_unit);
            len += 1;
        }
        if units.is_empty() {
            None
        } else {
            Some(String::from_utf16_lossy(&units))
        }
    }
}

fn validate_windows_printer_name(name: &str) -> Result<(), PrintError> {
    if name.trim().is_empty() || name.contains('\0') {
        return Err(PrintError::InvalidArgument(
            "printer name must not be empty or contain NUL bytes".to_owned(),
        ));
    }
    Ok(())
}

fn open_printer(name: &str) -> Result<PrinterGuard, PrintError> {
    validate_windows_printer_name(name)?;
    // Prevent unconfigured remote UNC spooler connections via the local print API.
    // Configured shared printers appear in `list_printers()` and remain permitted.
    if name.starts_with(r"\\") || name.starts_with("//") {
        let configured = list_printers()?
            .into_iter()
            .any(|p| p.name.eq_ignore_ascii_case(name));
        if !configured {
            return Err(PrintError::NotFound(format!(
                "remote printer '{name}' is not configured on this host"
            )));
        }
    }
    open_printer_direct(name)
}

fn open_printer_direct(name: &str) -> Result<PrinterGuard, PrintError> {
    validate_windows_printer_name(name)?;
    let wide = encode_wide_null(name);
    let mut handle = PRINTER_HANDLE::default();
    // SAFETY: `wide` is NUL-terminated UTF-16, `handle` is valid writable storage, and `pdefault` is null.
    let ok = unsafe { OpenPrinterW(wide.as_ptr(), &mut handle, ptr::null()) };
    if ok == 0 || handle.Value.is_null() {
        // SAFETY: `GetLastError` has no preconditions.
        let code = unsafe { GetLastError() };
        return Err(PrintError::NotFound(format!(
            "OpenPrinterW('{name}') failed with Win32 error {code}"
        )));
    }
    Ok(PrinterGuard(handle))
}

fn get_default_printer_name() -> Option<String> {
    let mut needed = 0u32;
    // SAFETY: Passing null buffer with `needed = 0` queries the required UTF-16 buffer length.
    unsafe {
        let _ = GetDefaultPrinterW(ptr::null_mut(), &mut needed);
    }
    if needed == 0 {
        return None;
    }
    let mut buf = vec![0u16; needed as usize];
    // SAFETY: `buf` has length `needed` UTF-16 code units as requested by `GetDefaultPrinterW`.
    let ok = unsafe { GetDefaultPrinterW(buf.as_mut_ptr(), &mut needed) };
    if ok == 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..end]);
    if s.is_empty() { None } else { Some(s) }
}

pub(crate) fn list_printers() -> Result<Vec<PrinterInfo>, PrintError> {
    let default_name = get_default_printer_name();
    let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
    let mut needed = 0u32;
    let mut returned = 0u32;

    // SAFETY: Initial size probe with null buffer and zero length is the documented `EnumPrintersW` pattern.
    unsafe {
        let _ = EnumPrintersW(flags, ptr::null(), 2, ptr::null_mut(), 0, &mut needed, &mut returned);
    }
    if needed == 0 {
        return Ok(Vec::new());
    }

    // Use `Vec<u64>` so the buffer is 8-byte aligned for `PRINTER_INFO_2W` structs and UTF-16 strings.
    let mut aligned_buf: Vec<u64> = Vec::new();
    let mut ok = 0;
    for _ in 0..3 {
        let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
        aligned_buf.resize(words, 0);
        let byte_cap = (aligned_buf.len() * std::mem::size_of::<u64>()).min(u32::MAX as usize) as u32;
        // SAFETY: `aligned_buf` is 8-byte aligned with `byte_cap` writable bytes for `EnumPrintersW`.
        ok = unsafe {
            EnumPrintersW(
                flags,
                ptr::null(),
                2,
                aligned_buf.as_mut_ptr().cast::<u8>(),
                byte_cap,
                &mut needed,
                &mut returned,
            )
        };
        if ok != 0 {
            break;
        }
        // SAFETY: `GetLastError` has no preconditions.
        let code = unsafe { GetLastError() };
        if code != ERROR_INSUFFICIENT_BUFFER || needed == 0 {
            return Err(PrintError::Unavailable(format!("EnumPrintersW failed with Win32 error {code}")));
        }
    }
    if ok == 0 {
        return Err(PrintError::Unavailable(
            "EnumPrintersW failed after buffer resize retries".to_owned(),
        ));
    }

    let raw_bytes_len = aligned_buf.len() * std::mem::size_of::<u64>();
    let count = returned as usize;
    let info_size = std::mem::size_of::<PRINTER_INFO_2W>();
    if count.saturating_mul(info_size) > raw_bytes_len {
        return Err(PrintError::Protocol(
            "EnumPrintersW returned more entries than fit in buffer".to_owned(),
        ));
    }

    let base_ptr = aligned_buf.as_ptr().cast::<u8>();
    let mut printers = Vec::with_capacity(count);
    for idx in 0..count {
        // SAFETY: `idx * info_size` is within `aligned_buf`; `read_unaligned` is safe regardless of layout.
        let info = unsafe {
            let ptr = base_ptr.add(idx * info_size).cast::<PRINTER_INFO_2W>();
            ptr::read_unaligned(ptr)
        };
        let Some(name) = wide_ptr_to_option(info.pPrinterName) else {
            continue;
        };
        let state = map_win32_printer_state(info.Status);
        let is_default = default_name
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(&name));
        let is_accepting_jobs = (info.Status & (PRINTER_STATUS_PAUSED | PRINTER_STATUS_OFFLINE)) == 0;

        printers.push(PrinterInfo {
            name,
            uri: wide_ptr_to_option(info.pPortName),
            description: wide_ptr_to_option(info.pComment),
            location: wide_ptr_to_option(info.pLocation),
            make_and_model: wide_ptr_to_option(info.pDriverName),
            state,
            state_reasons: Vec::new(),
            is_default,
            is_accepting_jobs,
            is_shared: (info.Attributes & PRINTER_ATTRIBUTE_SHARED) != 0,
            backend: "winspool".to_owned(),
        });
    }
    Ok(printers)
}

fn map_win32_printer_state(status: u32) -> PrinterState {
    if (status & (PRINTER_STATUS_PAUSED | PRINTER_STATUS_ERROR | PRINTER_STATUS_OFFLINE)) != 0 {
        PrinterState::Stopped
    } else if (status & (PRINTER_STATUS_PRINTING | PRINTER_STATUS_BUSY)) != 0 {
        PrinterState::Processing
    } else {
        PrinterState::Idle
    }
}

pub(crate) fn default_printer() -> Result<Option<PrinterInfo>, PrintError> {
    let printers = list_printers()?;
    Ok(printers.into_iter().find(|p| p.is_default))
}

pub(crate) fn printer_capabilities(printer_name: &str) -> Result<PrinterCapabilities, PrintError> {
    let _guard = open_printer(printer_name)?;
    Ok(PrinterCapabilities {
        printer_name: printer_name.to_owned(),
        printer_uri: None,
        document_formats: vec!["application/octet-stream".to_owned()],
        media_supported: Vec::new(),
        media_default: None,
        color_supported: false,
        duplex_supported: false,
        sides_supported: vec!["one-sided".to_owned()],
        resolutions_dpi: Vec::new(),
        copies_default: Some(1),
        copies_max: None,
        uri_security_supported: Vec::new(),
    })
}

pub(crate) fn print_raw(
    printer_name: &str,
    data: &[u8],
    options: Option<&PrintOptions>,
) -> Result<PrintResult, PrintError> {
    let guard = open_printer(printer_name)?;
    let doc_title = options
        .and_then(|o| o.job_name.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or("libprint raw job");
    let mut doc_name = encode_wide_null(doc_title);
    let mut datatype = encode_wide_null("RAW");

    let doc_info = DOC_INFO_1W {
        pDocName: doc_name.as_mut_ptr(),
        pOutputFile: ptr::null_mut(),
        pDatatype: datatype.as_mut_ptr(),
    };

    // SAFETY: `guard.0` is an open printer handle and `doc_info` points to valid NUL-terminated UTF-16 strings.
    let job_id = unsafe { StartDocPrinterW(guard.0, 1, &doc_info) };
    if job_id == 0 {
        // SAFETY: `GetLastError` has no preconditions.
        let code = unsafe { GetLastError() };
        return Err(PrintError::Unavailable(format!(
            "StartDocPrinterW failed with Win32 error {code}"
        )));
    }

    // SAFETY: Document started successfully on `guard.0`.
    let page_ok = unsafe { StartPagePrinter(guard.0) };
    if page_ok == 0 {
        // SAFETY: Capture `GetLastError` immediately before cleanup calls overwrite it.
        let code = unsafe { GetLastError() };
        // SAFETY: End document before returning error.
        unsafe {
            let _ = EndDocPrinter(guard.0);
        }
        return Err(PrintError::Unavailable(format!(
            "StartPagePrinter failed with Win32 error {code}"
        )));
    }

    let mut total_written = 0usize;
    while total_written < data.len() {
        let remaining = &data[total_written..];
        let chunk_len = remaining.len().min(u32::MAX as usize) as u32;
        let mut written = 0u32;
        // SAFETY: `remaining.as_ptr()` is valid for `chunk_len` bytes during `WritePrinter`.
        let ok =
            unsafe { WritePrinter(guard.0, remaining.as_ptr().cast::<c_void>(), chunk_len, &mut written) };
        if ok == 0 {
            // SAFETY: Capture `GetLastError` immediately before cleanup calls overwrite it.
            let code = unsafe { GetLastError() };
            // SAFETY: Close page and doc cleanly on write failure.
            unsafe {
                let _ = EndPagePrinter(guard.0);
                let _ = EndDocPrinter(guard.0);
            }
            return Err(PrintError::Io(std::io::Error::from_raw_os_error(code as i32)));
        }
        if written == 0 {
            // SAFETY: Close page and doc cleanly on truncated zero-byte write.
            unsafe {
                let _ = EndPagePrinter(guard.0);
                let _ = EndDocPrinter(guard.0);
            }
            return Err(PrintError::Io(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                format!(
                    "WritePrinter returned 0 bytes written after {total_written}/{} bytes",
                    data.len()
                ),
            )));
        }
        total_written += written as usize;
    }

    // SAFETY: `StartPagePrinter` succeeded on `guard.0`.
    let end_page_ok = unsafe { EndPagePrinter(guard.0) };
    if end_page_ok == 0 {
        // SAFETY: Capture `GetLastError` immediately before `EndDocPrinter` overwrites it.
        let code = unsafe { GetLastError() };
        unsafe {
            let _ = EndDocPrinter(guard.0);
        }
        return Err(PrintError::Io(std::io::Error::from_raw_os_error(code as i32)));
    }

    // SAFETY: `StartDocPrinterW` succeeded on `guard.0`.
    let end_doc_ok = unsafe { EndDocPrinter(guard.0) };
    if end_doc_ok == 0 {
        // SAFETY: `GetLastError` has no preconditions.
        let code = unsafe { GetLastError() };
        return Err(PrintError::Io(std::io::Error::from_raw_os_error(code as i32)));
    }

    Ok(PrintResult {
        job_id: Some(job_id),
        job_uri: None,
        job_state: JobState::Pending,
        bytes_sent: total_written as u64,
        backend: "winspool".to_owned(),
        message: None,
    })
}

pub(crate) fn list_jobs(printer_name: Option<&str>) -> Result<Vec<PrintJob>, PrintError> {
    let explicit_target = printer_name.is_some();
    if let Some(name) = printer_name {
        validate_windows_printer_name(name)?;
    }
    let targets: Vec<String> = match printer_name {
        Some(name) => vec![name.to_owned()],
        None => list_printers()?.into_iter().map(|p| p.name).collect(),
    };

    let mut all_jobs = Vec::new();
    for target in targets {
        let guard_res = if explicit_target {
            open_printer(&target)
        } else {
            open_printer_direct(&target)
        };
        let Ok(guard) = guard_res else {
            continue;
        };
        const JOB_PAGE_SIZE: u32 = 128;
        const MAX_JOBS_PER_PRINTER: u32 = 65_536;
        let mut first_job = 0u32;
        while first_job < MAX_JOBS_PER_PRINTER {
            let mut needed = 0u32;
            let mut returned = 0u32;
            // SAFETY: Size probe for `EnumJobsW` level 1 with null buffer.
            unsafe {
                let _ = EnumJobsW(
                    guard.0,
                    first_job,
                    JOB_PAGE_SIZE,
                    1,
                    ptr::null_mut(),
                    0,
                    &mut needed,
                    &mut returned,
                );
            }
            if needed == 0 {
                break;
            }
            let mut aligned_buf: Vec<u64> = Vec::new();
            let mut ok = 0;
            for _ in 0..3 {
                let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
                aligned_buf.resize(words, 0);
                let byte_cap = (aligned_buf.len() * std::mem::size_of::<u64>()).min(u32::MAX as usize) as u32;
                // SAFETY: `aligned_buf` is 8-byte aligned with `byte_cap` writable bytes for `EnumJobsW` level 1.
                ok = unsafe {
                    EnumJobsW(
                        guard.0,
                        first_job,
                        JOB_PAGE_SIZE,
                        1,
                        aligned_buf.as_mut_ptr().cast::<u8>(),
                        byte_cap,
                        &mut needed,
                        &mut returned,
                    )
                };
                if ok != 0 {
                    break;
                }
                // SAFETY: `GetLastError` has no preconditions.
                let code = unsafe { GetLastError() };
                if code != ERROR_INSUFFICIENT_BUFFER || needed == 0 {
                    break;
                }
            }
            if ok == 0 || returned == 0 {
                break;
            }
            let raw_bytes_len = aligned_buf.len() * std::mem::size_of::<u64>();
            let count = returned as usize;
            let info_size = std::mem::size_of::<JOB_INFO_1W>();
            if count.saturating_mul(info_size) > raw_bytes_len {
                break;
            }
            let base_ptr = aligned_buf.as_ptr().cast::<u8>();
            for idx in 0..count {
                // SAFETY: `idx * info_size` is within `aligned_buf`; `read_unaligned` is safe regardless of layout.
                let info = unsafe {
                    let ptr = base_ptr.add(idx * info_size).cast::<JOB_INFO_1W>();
                    ptr::read_unaligned(ptr)
                };
                all_jobs.push(PrintJob {
                    id: info.JobId,
                    printer_name: wide_ptr_to_option(info.pPrinterName).unwrap_or_else(|| target.clone()),
                    title: wide_ptr_to_option(info.pDocument),
                    user: wide_ptr_to_option(info.pUserName),
                    state: map_win32_job_state(info.Status),
                    state_reasons: wide_ptr_to_option(info.pStatus).into_iter().collect(),
                    uri: None,
                    size_bytes: None,
                    impressions_completed: Some(info.PagesPrinted),
                });
            }
            if returned < JOB_PAGE_SIZE {
                break;
            }
            first_job = first_job.saturating_add(returned);
        }
    }
    Ok(all_jobs)
}

fn map_win32_job_state(status: u32) -> JobState {
    if (status & (JOB_STATUS_DELETED | JOB_STATUS_DELETING)) != 0 {
        JobState::Canceled
    } else if (status & JOB_STATUS_ERROR) != 0 {
        JobState::Aborted
    } else if (status & (JOB_STATUS_COMPLETE | JOB_STATUS_PRINTED)) != 0 {
        JobState::Completed
    } else if (status & JOB_STATUS_PAUSED) != 0 {
        JobState::PendingHeld
    } else if (status & (JOB_STATUS_PRINTING | JOB_STATUS_SPOOLING)) != 0 {
        JobState::Processing
    } else {
        JobState::Pending
    }
}

pub(crate) fn cancel_job(printer_name: &str, job_id: u32) -> Result<(), PrintError> {
    if job_id == 0 {
        return Err(PrintError::InvalidArgument("job_id must be greater than zero".to_owned()));
    }
    let guard = open_printer(printer_name)?;
    // SAFETY: `guard.0` is an open printer handle; `level = 0` and `pjob = null` is valid for `JOB_CONTROL_CANCEL`.
    let ok = unsafe { SetJobW(guard.0, job_id, 0, ptr::null(), JOB_CONTROL_CANCEL) };
    if ok == 0 {
        // SAFETY: `GetLastError` has no preconditions.
        let code = unsafe { GetLastError() };
        return Err(PrintError::Unavailable(format!(
            "SetJobW(JOB_CONTROL_CANCEL) failed for job {job_id} with Win32 error {code}"
        )));
    }
    Ok(())
}
