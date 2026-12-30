//! End-to-end integration tests for `libprint` (zero mocks).
//!
//! Spins up real loopback RFC 8010 IPP HTTP/1.1 servers (TCP and Unix domain socket) and real
//! loopback TCP 9100 JetDirect listeners to validate the full wire stack, thermal receipt and
//! label encoders, dithering, QR rasterization, and non-fatal live host spooler discovery.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

use libprint::{
    BarcodeHri, BarcodeType, CutMode, DitherMode, EscPosEncoder, EscPosFont, IPP_V1_1, IPP_V2_0,
    IppAttributeGroup, IppEndpoint, IppRequest, IppResponse, IppValue, JobState, LabelElement, LabelSpec,
    MonoBitmap, OP_CANCEL_JOB, OP_CUPS_GET_DEFAULT, OP_CUPS_GET_PRINTERS, OP_GET_JOBS,
    OP_GET_PRINTER_ATTRIBUTES, OP_PRINT_JOB, PrintError, PrintOptions, PrinterState, QrEccLevel, ReceiptOp,
    ReceiptSpec, TextAlign, TsplEncoder, ZplEncoder, decode_request, decode_response, default_printer,
    dither_grayscale, dither_rgba, encode_escpos, encode_request, encode_response, encode_tspl, encode_zpl,
    engine_info, execute_ipp_request, ipp_cancel_job, ipp_get_jobs, ipp_get_printer_attributes,
    ipp_get_printers, ipp_print_job, list_jobs, list_printers, parse_ipp_uri, rasterize_qr, send_tcp_raw,
    status_code_name,
};

#[derive(Debug, Clone)]
struct StoredJob {
    id: u32,
    name: String,
    user: String,
    state: i32,
    payload: Vec<u8>,
}

#[derive(Default)]
struct IppServerState {
    next_job_id: u32,
    jobs: BTreeMap<u32, StoredJob>,
}

fn handle_ipp_http_connection<S: Read + Write>(
    mut stream: S,
    base_uri: &str,
    state: &Arc<Mutex<IppServerState>>,
) {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let mut header_end = None;
    let mut content_length = 0usize;

    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if header_end.is_none()
                    && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    header_end = Some(pos);
                    let hdr = String::from_utf8_lossy(&raw[..pos]);
                    for line in hdr.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_length = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                if let Some(pos) = header_end
                    && raw.len() >= pos + 4 + content_length
                {
                    break;
                }
            },
            Err(_) => return,
        }
    }

    let Some(pos) = header_end else {
        return;
    };
    let req_body = &raw[pos + 4..pos + 4 + content_length];
    let req = decode_request(req_body).expect("loopback IPP server failed to decode request");
    let resp = dispatch_ipp_request(&req, base_uri, state);
    let resp_body = encode_response(&resp).expect("encode IPP response");

    let http_resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        resp_body.len()
    );
    let _ = stream.write_all(http_resp.as_bytes());
    let _ = stream.write_all(&resp_body);
    let _ = stream.flush();
}

fn dispatch_ipp_request(req: &IppRequest, base_uri: &str, state: &Arc<Mutex<IppServerState>>) -> IppResponse {
    let mut resp = IppResponse::new(IPP_V1_1, 0x0000, req.request_id);
    resp.groups[0].push("status-message", IppValue::TextWithoutLanguage("successful-ok".to_owned()));

    match req.operation_id {
        OP_CUPS_GET_DEFAULT => {
            let mut g = IppAttributeGroup::new(0x04);
            g.push("printer-name", IppValue::NameWithoutLanguage("Thermal_80mm".to_owned()));
            resp.groups.push(g);
        },
        OP_CUPS_GET_PRINTERS => {
            let mut g1 = IppAttributeGroup::new(0x04);
            g1.push("printer-name", IppValue::NameWithoutLanguage("Thermal_80mm".to_owned()));
            g1.push(
                "printer-uri-supported",
                IppValue::Uri(format!("{base_uri}/printers/Thermal_80mm")),
            );
            g1.push(
                "printer-info",
                IppValue::TextWithoutLanguage("Counter Receipt Printer".to_owned()),
            );
            g1.push("printer-location", IppValue::TextWithoutLanguage("Front Desk".to_owned()));
            g1.push(
                "printer-make-and-model",
                IppValue::TextWithoutLanguage("Epson TM-T88VII".to_owned()),
            );
            g1.push("printer-state", IppValue::Enum(3));
            g1.push("printer-state-reasons", IppValue::Keyword("none".to_owned()));
            g1.push("printer-is-accepting-jobs", IppValue::Boolean(true));
            g1.push("printer-is-shared", IppValue::Boolean(true));
            resp.groups.push(g1);

            let mut g2 = IppAttributeGroup::new(0x04);
            g2.push("printer-name", IppValue::NameWithoutLanguage("Shipping_Zebra".to_owned()));
            g2.push(
                "printer-uri-supported",
                IppValue::Uri(format!("{base_uri}/printers/Shipping_Zebra")),
            );
            g2.push("printer-state", IppValue::Enum(4));
            g2.push("printer-is-accepting-jobs", IppValue::Boolean(true));
            g2.push("printer-is-shared", IppValue::Boolean(false));
            resp.groups.push(g2);
        },
        OP_GET_PRINTER_ATTRIBUTES => {
            let mut g = IppAttributeGroup::new(0x04);
            g.push("printer-name", IppValue::NameWithoutLanguage("Thermal_80mm".to_owned()));
            g.push(
                "printer-uri-supported",
                IppValue::Uri(format!("{base_uri}/printers/Thermal_80mm")),
            );
            g.push_multi(
                "document-format-supported",
                vec![
                    IppValue::MimeMediaType("application/octet-stream".to_owned()),
                    IppValue::MimeMediaType("application/pdf".to_owned()),
                    IppValue::MimeMediaType("text/plain".to_owned()),
                ],
            );
            g.push_multi(
                "media-supported",
                vec![
                    IppValue::Keyword("roll_receipt_80mm".to_owned()),
                    IppValue::Keyword("iso_a4_210x297mm".to_owned()),
                ],
            );
            g.push("media-default", IppValue::Keyword("roll_receipt_80mm".to_owned()));
            g.push("color-supported", IppValue::Boolean(false));
            g.push_multi(
                "sides-supported",
                vec![
                    IppValue::Keyword("one-sided".to_owned()),
                    IppValue::Keyword("two-sided-long-edge".to_owned()),
                ],
            );
            g.push_multi(
                "printer-resolution-supported",
                vec![
                    IppValue::Resolution {
                        cross_feed: 203,
                        feed: 203,
                        units: 3,
                    },
                    IppValue::Resolution {
                        cross_feed: 300,
                        feed: 300,
                        units: 3,
                    },
                ],
            );
            g.push("copies-default", IppValue::Integer(1));
            g.push("copies-supported", IppValue::RangeOfInteger { lower: 1, upper: 99 });
            g.push("uri-security-supported", IppValue::Keyword("none".to_owned()));
            resp.groups.push(g);
        },
        OP_PRINT_JOB => {
            let mut guard = state.lock().expect("lock state");
            guard.next_job_id += 1;
            let job_id = guard.next_job_id;
            let op = req.operation_attributes();
            let job_name = op
                .and_then(|g| g.get_str("job-name"))
                .unwrap_or("Untitled")
                .to_owned();
            let user = op
                .and_then(|g| g.get_str("requesting-user-name"))
                .unwrap_or("anon")
                .to_owned();
            guard.jobs.insert(
                job_id,
                StoredJob {
                    id: job_id,
                    name: job_name,
                    user,
                    state: 3, // pending
                    payload: req.payload.clone(),
                },
            );

            let mut jg = IppAttributeGroup::new(0x02);
            jg.push("job-id", IppValue::Integer(job_id as i32));
            jg.push("job-uri", IppValue::Uri(format!("{base_uri}/jobs/{job_id}")));
            jg.push("job-state", IppValue::Enum(3));
            resp.groups.push(jg);
        },
        OP_GET_JOBS => {
            let guard = state.lock().expect("lock state");
            for job in guard.jobs.values() {
                let mut jg = IppAttributeGroup::new(0x02);
                jg.push("job-id", IppValue::Integer(job.id as i32));
                jg.push("job-uri", IppValue::Uri(format!("{base_uri}/jobs/{}", job.id)));
                jg.push("job-name", IppValue::NameWithoutLanguage(job.name.clone()));
                jg.push("job-originating-user-name", IppValue::NameWithoutLanguage(job.user.clone()));
                jg.push("job-state", IppValue::Enum(job.state));
                jg.push("job-state-reasons", IppValue::Keyword("none".to_owned()));
                jg.push("job-k-octets", IppValue::Integer(job.payload.len().div_ceil(1024) as i32));
                jg.push("job-impressions-completed", IppValue::Integer(0));
                jg.push("job-printer-uri", IppValue::Uri(format!("{base_uri}/printers/Thermal_80mm")));
                resp.groups.push(jg);
            }
        },
        OP_CANCEL_JOB => {
            let job_id = req
                .operation_attributes()
                .and_then(|g| g.get_i32("job-id"))
                .unwrap_or(0) as u32;
            let mut guard = state.lock().expect("lock state");
            if let Some(job) = guard.jobs.get_mut(&job_id) {
                job.state = 7; // canceled
            } else {
                resp.status_code = 0x0406;
                resp.groups[0].attributes.retain(|a| a.name != "status-message");
                resp.groups[0]
                    .push("status-message", IppValue::TextWithoutLanguage("job not found".to_owned()));
            }
        },
        _ => {
            resp.status_code = 0x0501;
        },
    }
    resp
}

#[test]
fn ipp_binary_wire_codec_round_trips_all_tags_and_multivalued_attributes() {
    let mut req = IppRequest::new(IPP_V2_0, OP_PRINT_JOB, 42);
    req.operation_attributes_mut()
        .push("printer-uri", IppValue::Uri("ipp://127.0.0.1:631/printers/test".to_owned()))
        .push("job-name", IppValue::NameWithoutLanguage("Receipt #100".to_owned()))
        .push(
            "document-format",
            IppValue::MimeMediaType("application/octet-stream".to_owned()),
        )
        .push("raw-meta", IppValue::OctetString(vec![0xDE, 0xAD, 0xBE, 0xEF]))
        .push_multi(
            "requested-attributes",
            vec![
                IppValue::Keyword("job-id".to_owned()),
                IppValue::Keyword("job-state".to_owned()),
            ],
        );

    let mut job_group = IppAttributeGroup::new(0x02);
    job_group
        .push("copies", IppValue::Integer(2))
        .push("color-supported", IppValue::Boolean(true))
        .push("print-quality", IppValue::Enum(4))
        .push(
            "printer-resolution",
            IppValue::Resolution {
                cross_feed: 300,
                feed: 600,
                units: 3,
            },
        )
        .push("copies-supported", IppValue::RangeOfInteger { lower: 1, upper: 50 })
        .push("status-note", IppValue::TextWithoutLanguage("ok".to_owned()));
    req.groups.push(job_group);
    req.payload = b"HELLO_IPP_PAYLOAD".to_vec();

    let encoded = encode_request(&req).expect("encode request");
    let decoded = decode_request(&encoded).expect("decode request");
    assert_eq!(decoded, req);

    let mut resp = IppResponse::new(IPP_V2_0, 0x0000, 42);
    let mut pg = IppAttributeGroup::new(0x04);
    pg.push("printer-state", IppValue::Enum(3));
    resp.groups.push(pg);
    let resp_bytes = encode_response(&resp).expect("encode response");
    let resp_decoded = decode_response(&resp_bytes).expect("decode response");
    assert_eq!(resp_decoded, resp);
    assert!(resp_decoded.is_success());
    assert_eq!(status_code_name(0x0000), "successful-ok");
    assert_eq!(status_code_name(0x0406), "client-error-not-found");
}

#[test]
fn loopback_ipp_server_full_lifecycle_over_tcp() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback IPP server");
    let port = listener.local_addr().expect("local addr").port();
    let base_uri = format!("ipp://127.0.0.1:{port}");
    let state = Arc::new(Mutex::new(IppServerState::default()));

    let server_state = Arc::clone(&state);
    let server_base = base_uri.clone();
    // Expect 7 requests: CUPS-Get-Default + CUPS-Get-Printers + Get-Printer-Attributes + Print-Job + Get-Jobs + Cancel-Job + Get-Jobs
    let handle = thread::spawn(move || {
        for _ in 0..7 {
            let Ok((stream, _)) = listener.accept() else {
                break;
            };
            handle_ipp_http_connection(stream, &server_base, &server_state);
        }
    });

    // 1. CUPS-Get-Printers
    let printers = ipp_get_printers(&format!("{base_uri}/"), Some(5_000)).expect("ipp_get_printers");
    assert_eq!(printers.len(), 2);
    assert_eq!(printers[0].name, "Thermal_80mm");
    assert!(printers[0].is_default);
    assert_eq!(printers[0].state, PrinterState::Idle);
    assert_eq!(printers[0].make_and_model.as_deref(), Some("Epson TM-T88VII"));
    assert_eq!(printers[1].name, "Shipping_Zebra");
    assert!(!printers[1].is_default);
    assert_eq!(printers[1].state, PrinterState::Processing);

    // 2. Get-Printer-Attributes
    let printer_uri = format!("{base_uri}/printers/Thermal_80mm");
    let caps = ipp_get_printer_attributes(&printer_uri, Some(5_000)).expect("ipp_get_printer_attributes");
    assert_eq!(caps.printer_name, "Thermal_80mm");
    assert!(
        caps.document_formats
            .iter()
            .any(|f| f == "application/octet-stream")
    );
    assert!(caps.duplex_supported);
    assert_eq!(caps.copies_default, Some(1));
    assert_eq!(caps.copies_max, Some(99));
    assert_eq!(caps.resolutions_dpi, vec!["203x203dpi", "300x300dpi"]);

    // 3. Print-Job
    let mut enc = EscPosEncoder::initialized();
    enc.line("IPP Test Receipt").cut(CutMode::Partial, 2);
    let payload = enc.finish();
    let result = ipp_print_job(
        &printer_uri,
        &payload,
        Some(&PrintOptions {
            job_name: Some("Order #1024".to_owned()),
            document_format: Some("application/octet-stream".to_owned()),
            copies: Some(1),
            user_name: Some("cashier".to_owned()),
            ..PrintOptions::default()
        }),
    )
    .expect("ipp_print_job");
    assert_eq!(result.job_id, Some(1));
    assert_eq!(result.job_state, JobState::Pending);
    assert_eq!(result.bytes_sent, payload.len() as u64);

    // Verify server received the exact ESC/POS bytes
    {
        let guard = state.lock().expect("lock state");
        assert_eq!(guard.jobs.get(&1).expect("job 1").payload, payload);
    }

    // 4. Get-Jobs
    let jobs = ipp_get_jobs(&printer_uri, Some("not-completed"), Some(5_000)).expect("ipp_get_jobs");
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id, 1);
    assert_eq!(jobs[0].title.as_deref(), Some("Order #1024"));
    assert_eq!(jobs[0].user.as_deref(), Some("cashier"));
    assert_eq!(jobs[0].state, JobState::Pending);

    // 5. Cancel-Job
    ipp_cancel_job(&printer_uri, 1, Some("cashier"), Some(5_000)).expect("ipp_cancel_job");

    // 6. Get-Jobs reflects Canceled state
    let jobs_after = ipp_get_jobs(&printer_uri, Some("all"), Some(5_000)).expect("ipp_get_jobs after cancel");
    assert_eq!(jobs_after[0].state, JobState::Canceled);

    handle.join().expect("server thread join");
}

#[cfg(unix)]
#[test]
fn loopback_ipp_server_over_unix_domain_socket() {
    use std::os::unix::net::UnixListener;

    let tmp = tempfile::tempdir().expect("tempdir");
    let sock_path = tmp.path().join("cups.sock");
    let listener = UnixListener::bind(&sock_path).expect("bind unix IPP socket");
    let state = Arc::new(Mutex::new(IppServerState::default()));

    let server_state = Arc::clone(&state);
    let handle = thread::spawn(move || {
        // CUPS-Get-Default + CUPS-Get-Printers
        for _ in 0..2 {
            let Ok((stream, _)) = listener.accept() else {
                break;
            };
            handle_ipp_http_connection(stream, "ipp://localhost", &server_state);
        }
    });

    let unix_uri = format!("unix://{}", sock_path.display());
    let printers = ipp_get_printers(&unix_uri, Some(5_000)).expect("unix socket ipp_get_printers");
    assert_eq!(printers.len(), 2);
    assert_eq!(printers[0].backend, "cups-ipp");
    assert!(printers[0].is_default);

    handle.join().expect("unix server join");
}

#[test]
fn tcp_9100_listener_receives_exact_escpos_zpl_and_tspl_streams() {
    // Prepare a real dithered 16x16 gradient bitmap and a real pure-Rust rasterized QR code
    let mut gray = Vec::with_capacity(16 * 16);
    for y in 0..16u8 {
        for x in 0..16u8 {
            gray.push(x.saturating_mul(16).saturating_add(y.saturating_mul(2)));
        }
    }
    let dithered = dither_grayscale(&gray, 16, 16, DitherMode::FloydSteinberg, 128).expect("dither gray");
    assert_eq!(dithered.bytes_per_row, 2);
    assert!(dithered.dark_pixel_count() > 20 && dithered.dark_pixel_count() < 240);

    let qr_bmp =
        rasterize_qr("https://example.com/order/9100", 2, 2, QrEccLevel::Medium).expect("rasterize qr");
    assert_eq!(qr_bmp.width, qr_bmp.height);
    assert!(qr_bmp.dark_pixel_count() > 50);

    // 1. Build ESC/POS receipt (text + columns + divider + native QR + dithered bitmap + barcode + drawer + cut)
    let receipt_spec = ReceiptSpec {
        initialize: Some(true),
        code_page: Some(0),
        columns: Some(32),
        ops: vec![
            ReceiptOp::Text {
                text: "NSH COFFEE ROASTERS".to_owned(),
                align: Some(TextAlign::Center),
                bold: Some(true),
                underline: None,
                invert: None,
                double_width: Some(true),
                double_height: Some(true),
                font: Some(EscPosFont::FontA),
                newline: Some(true),
            },
            ReceiptOp::Divider {
                char: Some("=".to_owned()),
                width: None,
            },
            ReceiptOp::Columns {
                left: "Flat White".to_owned(),
                right: "$4.80".to_owned(),
                width: None,
                bold: None,
            },
            ReceiptOp::Barcode {
                barcode_type: BarcodeType::Code128,
                data: "ORD-9100".to_owned(),
                height: Some(48),
                module_width: Some(2),
                hri: Some(BarcodeHri::Below),
                align: Some(TextAlign::Center),
            },
            ReceiptOp::Qr {
                data: "https://example.com/order/9100".to_owned(),
                module_size: Some(5),
                ecc: Some(QrEccLevel::Medium),
                align: Some(TextAlign::Center),
                raster: Some(false),
                quiet_zone: None,
            },
            ReceiptOp::Bitmap {
                bitmap: dithered.clone(),
                align: Some(TextAlign::Center),
            },
            ReceiptOp::Feed { lines: Some(2) },
            ReceiptOp::CashDrawer {
                pin: Some(0),
                on_time: Some(25),
                off_time: Some(250),
            },
            ReceiptOp::Cut {
                mode: Some(CutMode::Partial),
                feed_lines: None,
            },
        ],
    };
    let escpos_bytes = encode_escpos(&receipt_spec).expect("encode escpos");
    assert!(escpos_bytes.starts_with(&[0x1B, 0x40])); // ESC @
    assert!(escpos_bytes.windows(3).any(|w| w == [0x1D, 0x28, 0x6B])); // GS ( k QR
    assert!(escpos_bytes.windows(3).any(|w| w == [0x1D, 0x76, 0x30])); // GS v 0 bitmap
    assert!(escpos_bytes.ends_with(&[0x1D, 0x56, 0x01])); // GS V partial cut

    // 2. Build ZPL II label (^XA..^GFA + ^BQ + ^BC + ^GB + ^PQ + ^XZ)
    let label_spec = LabelSpec {
        width_dots: Some(812),
        height_dots: Some(406),
        width_mm: Some(100.0),
        height_mm: Some(50.0),
        gap_mm: Some(2.0),
        gap_offset_mm: Some(0.0),
        dpi: Some(203),
        darkness: Some(10),
        direction: Some(1),
        copies: Some(2),
        elements: vec![
            LabelElement::Box {
                x: 10,
                y: 10,
                width: 790,
                height: 386,
                thickness: Some(3),
                rounding: Some(0),
            },
            LabelElement::Text {
                x: 30,
                y: 30,
                text: "PRIORITY PARCEL".to_owned(),
                font_height: Some(40),
                font_width: Some(40),
                font: Some("3".to_owned()),
                rotation: Some(0),
                x_mul: Some(2),
                y_mul: Some(2),
            },
            LabelElement::Barcode {
                x: 30,
                y: 100,
                data: "PKG-2026-9100".to_owned(),
                code_type: Some("128".to_owned()),
                height: Some(70),
                module_width: Some(2),
                show_text: Some(true),
                rotation: Some(0),
            },
            LabelElement::Qr {
                x: 520,
                y: 40,
                data: "https://example.com/track/9100".to_owned(),
                size: Some(4),
                ecc: Some(QrEccLevel::Quartile),
                rotation: Some(0),
            },
            LabelElement::Bitmap {
                x: 520,
                y: 220,
                bitmap: dithered.clone(),
            },
        ],
    };
    let zpl_bytes = encode_zpl(&label_spec).expect("encode zpl");
    let zpl_text = String::from_utf8(zpl_bytes.clone()).expect("zpl utf8");
    assert!(zpl_text.starts_with("^XA\n"));
    assert!(zpl_text.contains("^PW812\n"));
    assert!(zpl_text.contains("^LL406\n"));
    assert!(zpl_text.contains("^MD10\n"));
    assert!(zpl_text.contains("^BCN,70,Y,N,N^FDPKG-2026-9100^FS"));
    assert!(zpl_text.contains("^BQN,2,4^FDQA,https://example.com/track/9100^FS"));
    assert!(zpl_text.contains("^GFA,32,32,2,"));
    assert!(zpl_text.contains("^PQ2\n^XZ\n"));

    // 3. Build TSPL2 label (SIZE, GAP, DENSITY, CLS, TEXT, BARCODE, QRCODE, BITMAP, PRINT)
    let tspl_bytes = encode_tspl(&label_spec).expect("encode tspl");
    assert!(tspl_bytes.starts_with(b"SIZE 100.0 mm, 50.0 mm\r\n"));
    assert!(
        tspl_bytes
            .windows(b"BITMAP 520,220,2,16,0,".len())
            .any(|w| w == b"BITMAP 520,220,2,16,0,")
    );
    assert!(tspl_bytes.ends_with(b"PRINT 1,2\r\n"));

    // Spin up a real loopback TCP 9100 listener that accepts 3 connections and captures exact bytes
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind tcp 9100");
    let port = listener.local_addr().expect("addr").port();
    let captured = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
    let cap_clone = Arc::clone(&captured);

    let srv = thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().expect("accept tcp 9100");
            let mut data = Vec::new();
            stream.read_to_end(&mut data).expect("read stream");
            cap_clone.lock().expect("lock").push(data);
        }
    });

    let r1 = send_tcp_raw("127.0.0.1", port, &escpos_bytes, Some(5_000)).expect("send escpos");
    assert_eq!(r1.bytes_sent, escpos_bytes.len() as u64);
    let r2 = send_tcp_raw("127.0.0.1", port, &zpl_bytes, Some(5_000)).expect("send zpl");
    assert_eq!(r2.bytes_sent, zpl_bytes.len() as u64);
    let r3 = send_tcp_raw("127.0.0.1", port, &tspl_bytes, Some(5_000)).expect("send tspl");
    assert_eq!(r3.bytes_sent, tspl_bytes.len() as u64);

    srv.join().expect("tcp 9100 server join");
    let received = captured.lock().expect("lock");
    assert_eq!(received.len(), 3);
    assert_eq!(received[0], escpos_bytes);
    assert_eq!(received[1], zpl_bytes);
    assert_eq!(received[2], tspl_bytes);
}

#[test]
fn rgba_dithering_fluent_encoders_and_non_fatal_host_probe() {
    // 8x4 RGBA image: left half solid black, right half solid transparent (blends to white)
    let mut rgba = Vec::with_capacity(8 * 4 * 4);
    for _y in 0..4 {
        for x in 0..8 {
            if x < 4 {
                rgba.extend_from_slice(&[0, 0, 0, 255]);
            } else {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    let bmp = dither_rgba(&rgba, 8, 4, DitherMode::Threshold, 128).expect("dither rgba");
    assert_eq!(bmp.data, vec![0xF0, 0xF0, 0xF0, 0xF0]);
    assert_eq!(bmp.to_zpl_hex(), "F0F0F0F0");
    assert_eq!(bmp.to_ascii_preview(), "####....\n####....\n####....\n####....");

    // Verify fluent builders directly
    let mut zpl = ZplEncoder::new();
    zpl.start().label_width(400).text(10, 10, 24, 24, 0, "Hi").end();
    assert!(zpl.as_str().contains("^FDHi^FS"));

    let mut tspl = TsplEncoder::new();
    let blank = MonoBitmap::new_blank(8, 2).expect("blank");
    tspl.size_mm(50.0, 30.0)
        .cls()
        .bitmap(0, 0, 0, &blank)
        .expect("bitmap")
        .print(1, 1);
    assert!(tspl.as_bytes().windows(2).any(|w| w == [0xFF, 0xFF])); // inverted white bytes

    // Engine info & non-fatal live host probe (returns Ok even if no CUPS/spooler is running)
    let info = engine_info();
    assert_eq!(info.name, "libprint");
    assert!(info.pure_rust);
    assert!(info.protocols.iter().any(|p| p == "escpos"));

    let _ = list_printers().expect("list_printers must be non-fatal");
    let _ = default_printer().expect("default_printer must be non-fatal");
    let _ = list_jobs(None).expect("list_jobs must be non-fatal");
}

#[test]
fn ipp_http_security_framing_and_request_id_regressions() {
    // 1. CRLF, whitespace, dot-segment, and userinfo rejection in URI parser and direct IppEndpoint
    assert!(matches!(
        parse_ipp_uri("ipp://127.0.0.1:631/printers/a\r\nX-Injected: 1"),
        Err(PrintError::InvalidArgument(_))
    ));
    assert!(matches!(
        parse_ipp_uri("ipp://127.0.0.1:631/printers/a HTTP/1.1"),
        Err(PrintError::InvalidArgument(_))
    ));
    assert!(matches!(
        parse_ipp_uri("ipp://127.0.0.1:631/printers/../admin"),
        Err(PrintError::InvalidArgument(_))
    ));
    assert!(matches!(
        parse_ipp_uri("ipp://127.0.0.1:631/admin/%2e%2e/ipp/print"),
        Err(PrintError::InvalidArgument(_))
    ));
    assert!(matches!(
        parse_ipp_uri("ipp://127.0.0.1:631/printers/a%2fb"),
        Err(PrintError::InvalidArgument(_))
    ));
    assert!(matches!(
        parse_ipp_uri("ipp://allowed@127.0.0.1:631/printers/test"),
        Err(PrintError::InvalidArgument(_))
    ));

    let bad_endpoint = IppEndpoint::Tcp {
        scheme: "ipp".to_owned(),
        host: "127.0.0.1".to_owned(),
        port: 631,
        path: "/printers/x\r\nEvil: 1".to_owned(),
        ipp_uri: "ipp://127.0.0.1:631/printers/x".to_owned(),
    };
    let req = IppRequest::new(IPP_V1_1, OP_CUPS_GET_PRINTERS, 1);
    assert!(matches!(
        execute_ipp_request(&bad_endpoint, &req, Some(500)),
        Err(PrintError::InvalidArgument(_))
    ));

    // 2. Out-of-range job_id and copies rejected instead of silently clamped
    assert!(matches!(
        ipp_cancel_job("ipp://127.0.0.1:631/printers/test", u32::MAX, None, Some(500)),
        Err(PrintError::InvalidArgument(_))
    ));
    assert!(matches!(
        ipp_print_job(
            "ipp://127.0.0.1:631/printers/test",
            b"data",
            Some(&PrintOptions {
                copies: Some(u32::MAX),
                ..PrintOptions::default()
            })
        ),
        Err(PrintError::InvalidArgument(_))
    ));

    // 3. Real loopback HTTP server: chunk size overflow (no panic), mismatched request-id, and chunked keep-alive early completion
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let port = listener.local_addr().expect("addr").port();
    let srv = thread::spawn(move || {
        let drain_http_request = |s: &mut std::net::TcpStream| {
            let _ = s.set_read_timeout(Some(std::time::Duration::from_millis(500)));
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            let mut expected_total: Option<usize> = None;
            while let Ok(n) = s.read(&mut tmp) {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if expected_total.is_none()
                    && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let hdr_str = String::from_utf8_lossy(&buf[..pos]);
                    let content_len = hdr_str
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    expected_total = Some(pos + 4 + content_len);
                }
                if let Some(total) = expected_total
                    && buf.len() >= total
                {
                    break;
                }
            }
        };
        // Conn 1: chunk size overflow (ffffffffffffffff)
        {
            let (mut s, _) = listener.accept().expect("accept 1");
            drain_http_request(&mut s);
            let _ = s.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\nabcd\r\n0\r\n\r\n",
            );
            let _ = s.flush();
            let _ = s.shutdown(std::net::Shutdown::Write);
            let mut eof = [0u8; 16];
            let _ = s.read(&mut eof);
        }
        // Conn 2: mismatched IPP request_id
        {
            let (mut s, _) = listener.accept().expect("accept 2");
            drain_http_request(&mut s);
            let resp = IppResponse::new(IPP_V1_1, 0x0000, 9999);
            let body = encode_response(&resp).expect("encode");
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            let _ = s.write_all(hdr.as_bytes());
            let _ = s.write_all(&body);
            let _ = s.flush();
            let _ = s.shutdown(std::net::Shutdown::Write);
            let mut eof = [0u8; 16];
            let _ = s.read(&mut eof);
        }
        // Conn 3: 103 Early Hints interim response followed by valid chunked 200 OK where server delays close
        {
            let (mut s, _) = listener.accept().expect("accept 3");
            drain_http_request(&mut s);
            let resp = IppResponse::new(IPP_V1_1, 0x0000, 77);
            let body = encode_response(&resp).expect("encode");
            let _ = s.write_all(b"HTTP/1.1 103 Early Hints\r\nLink: </ipp>; rel=preload\r\n\r\n");
            let chunked =
                format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:X}\r\n", body.len());
            let _ = s.write_all(chunked.as_bytes());
            let _ = s.write_all(&body);
            let _ = s.write_all(b"\r\n0\r\n\r\n");
            let _ = s.flush();
            // Hold open briefly; client must return immediately after 0\r\n\r\n rather than waiting for EOF.
            thread::sleep(std::time::Duration::from_millis(600));
        }
    });

    let ep = parse_ipp_uri(&format!("ipp://127.0.0.1:{port}/")).expect("parse");
    let r1 = execute_ipp_request(&ep, &IppRequest::new(IPP_V1_1, OP_CUPS_GET_PRINTERS, 75), Some(2_000));
    assert!(matches!(r1, Err(PrintError::Protocol(_))));

    let r2 = execute_ipp_request(&ep, &IppRequest::new(IPP_V1_1, OP_CUPS_GET_PRINTERS, 76), Some(2_000));
    assert!(matches!(r2, Err(PrintError::Protocol(_))));

    // With 300ms timeout, must succeed immediately without waiting for the 600ms server close delay
    let r3 = execute_ipp_request(&ep, &IppRequest::new(IPP_V1_1, OP_CUPS_GET_PRINTERS, 77), Some(300))
        .expect("chunked response finishes before EOF");
    assert_eq!(r3.request_id, 77);

    srv.join().expect("join");
}

#[test]
fn ipp_wire_signed_length_and_extension_tag_regressions() {
    // 1. Value length 32768 (> i16::MAX) rejected on encode
    let mut oversized = IppRequest::new(IPP_V1_1, OP_PRINT_JOB, 1);
    oversized
        .operation_attributes_mut()
        .push("big", IppValue::OctetString(vec![0u8; 32_768]));
    assert!(matches!(encode_request(&oversized), Err(PrintError::Protocol(_))));

    // 2. Negative signed 16-bit length (0x8000) rejected on decode
    let bad_wire = vec![
        1, 1, 0, 2, 0, 0, 0, 1,    // header
        0x01, // op group
        0x30, // octetString
        0x80, 0x00, // invalid negative name-length (-32768)
        0x03, // end
    ];
    assert!(matches!(decode_request(&bad_wire), Err(PrintError::Protocol(_))));

    // 3. Invalid delimiter tag 0x00 and value tag <= 0x0F rejected on encode
    let mut bad_tag_req = IppRequest::new(IPP_V1_1, OP_PRINT_JOB, 1);
    bad_tag_req.operation_attributes_mut().push(
        "sneaky",
        IppValue::Raw {
            tag: 0x03,
            bytes: vec![],
        },
    );
    assert!(matches!(encode_request(&bad_tag_req), Err(PrintError::Protocol(_))));

    // 4. RFC 8010 §3.5.2 0x7F 4-byte extension tag round-trips without offset corruption
    let mut ext_req = IppRequest::new(IPP_V2_0, OP_GET_PRINTER_ATTRIBUTES, 9);
    ext_req.operation_attributes_mut().push(
        "vendor-ext",
        IppValue::Raw {
            tag: 0x7F,
            bytes: vec![0x00, 0x00, 0x12, 0x34, b'o', b'k'],
        },
    );
    ext_req
        .operation_attributes_mut()
        .push("printer-uri", IppValue::Uri("ipp://localhost/printers/p".to_owned()));
    let encoded = encode_request(&ext_req).expect("encode 0x7f extension tag");
    let decoded = decode_request(&encoded).expect("decode 0x7f extension tag");
    assert_eq!(decoded, ext_req);

    // 5. Group delimiter amplification bomb rejected by decoder limit
    let mut bomb = vec![1, 1, 0, 0, 0, 0, 0, 1];
    bomb.resize(8 + 5_000, 0x04);
    bomb.push(0x03);
    assert!(matches!(decode_response(&bomb), Err(PrintError::Protocol(_))));
}

#[test]
fn protocol_escaping_bounds_and_safety_regressions() {
    // 1. ESC/POS OOM guard on huge columns/divider width and control-byte injection guard
    assert!(matches!(
        encode_escpos(&ReceiptSpec {
            columns: Some(u32::MAX),
            ops: vec![ReceiptOp::Divider {
                char: Some("-".to_owned()),
                width: None,
            }],
            ..ReceiptSpec::default()
        }),
        Err(PrintError::InvalidArgument(_))
    ));
    assert!(matches!(
        encode_escpos(&ReceiptSpec {
            ops: vec![ReceiptOp::Text {
                text: "Hello\x1bp\x00\x19\x7f".to_owned(),
                align: None,
                bold: None,
                underline: None,
                invert: None,
                double_width: None,
                double_height: None,
                font: None,
                newline: Some(true),
            }],
            ..ReceiptSpec::default()
        }),
        Err(PrintError::InvalidArgument(_))
    ));

    // 2. ESC/POS Code128 `{` escaping, Code39 charset validation, and QR V40 capacity check
    let mut enc = EscPosEncoder::new();
    enc.barcode(BarcodeType::Code128, "ID-{12}", 48, 2, BarcodeHri::None)
        .expect("code128 with literal brace");
    assert!(enc.as_bytes().windows(10).any(|w| w == b"{BID-{{12}"));
    assert!(matches!(
        EscPosEncoder::new().barcode(BarcodeType::Code128, "{B", 48, 2, BarcodeHri::None),
        Err(PrintError::InvalidArgument(_))
    ));
    assert!(matches!(
        EscPosEncoder::new().barcode(BarcodeType::Code39, "lower", 48, 2, BarcodeHri::None),
        Err(PrintError::InvalidArgument(_))
    ));
    let too_big_qr = "a".repeat(3000);
    assert!(matches!(
        EscPosEncoder::new().qr_native(&too_big_qr, 4, QrEccLevel::Medium),
        Err(PrintError::InvalidArgument(_))
    ));

    // 3. ZPL lossless ^FH_ escaping for ~ and ^, plus >99,999-byte ^GFA horizontal stripping
    let mut zpl = ZplEncoder::new();
    zpl.start()
        .qr(10, 10, 4, QrEccLevel::Medium, "https://example.com/~alice^1")
        .expect("zpl qr with tilde and caret")
        .end();
    assert!(
        zpl.as_str()
            .contains("^FH_^FDMA,https://example.com/_7Ealice_5E1^FS")
    );

    let big_bmp = MonoBitmap::new_blank(812, 1218).expect("4x6 203dpi bitmap");
    assert!(big_bmp.data.len() > 99_999);
    let mut big_zpl = ZplEncoder::new();
    big_zpl
        .start()
        .graphic_bitmap(0, 0, &big_bmp)
        .expect("strip big bitmap")
        .end();
    let gfa_count = big_zpl.as_str().matches("^GFA,").count();
    assert!(gfa_count >= 2, "expected multiple ^GFA strips, got {gfa_count}");

    // 4. Non-finite mm dimensions rejected in ZPL and TSPL
    let nan_spec = LabelSpec {
        width_mm: Some(f64::NAN),
        ..LabelSpec::default()
    };
    assert!(matches!(encode_zpl(&nan_spec), Err(PrintError::InvalidArgument(_))));
    assert!(matches!(encode_tspl(&nan_spec), Err(PrintError::InvalidArgument(_))));

    // 5. TSPL QR preserves newlines via \[L] and \[R]
    let mut tspl = TsplEncoder::new();
    tspl.qrcode(10, 10, QrEccLevel::Medium, 4, 0, "BEGIN:VCARD\r\nFN:Alice\nEND:VCARD")
        .expect("multiline TSPL QR");
    let tspl_str = String::from_utf8(tspl.finish()).expect("utf8");
    assert!(tspl_str.contains("BEGIN:VCARD\\[R]\\[L]FN:Alice\\[L]END:VCARD"));

    // 6. MonoBitmap huge dimensions rejected without OOM abort, and short buffer never panics
    assert!(matches!(
        MonoBitmap::new_blank(u32::MAX, u32::MAX),
        Err(PrintError::InvalidArgument(_))
    ));
    let mut broken = MonoBitmap {
        width: 16,
        height: 16,
        bytes_per_row: 2,
        data: Vec::new(),
    };
    assert!(!broken.get_pixel(0, 0));
    broken.set_pixel(0, 0, true);
    assert_eq!(broken.dark_pixel_count(), 0);

    // 7. Unix printer name option-injection guard
    #[cfg(unix)]
    {
        assert!(matches!(
            libprint::printer_capabilities("-a"),
            Err(PrintError::InvalidArgument(_))
        ));
        assert!(matches!(libprint::list_jobs(Some("-a")), Err(PrintError::InvalidArgument(_))));
        assert!(matches!(libprint::cancel_job("-a", 1), Err(PrintError::InvalidArgument(_))));
    }
}
