//! Integration tests for the `nsh-print` Native Shell module wrapper (zero mocks).
//!
//! Verifies re-exports, capability-free pure protocol/raster encoding, `capabilities.application`,
//! `capabilities.network` (sockets + HTTP for IPP), `capabilities.fs.read` with symlink escape
//! rejection, live loopback TCP 9100 & IPP execution through `Print`, and generated TypeScript
//! declarations.

use nsh_print::{
    CutMode, LabelElement, LabelSpec, ReceiptOp, ReceiptSpec, encode_escpos, encode_zpl, engine_info,
};

#[test]
fn reexported_libprint_encoders_work_without_nsh_runtime() {
    let info = engine_info();
    assert_eq!(info.name, "libprint");
    assert!(info.pure_rust);

    let escpos = encode_escpos(&ReceiptSpec {
        ops: vec![
            ReceiptOp::Text {
                text: "Hello NSH".to_owned(),
                align: None,
                bold: Some(true),
                underline: None,
                invert: None,
                double_width: None,
                double_height: None,
                font: None,
                newline: Some(true),
            },
            ReceiptOp::Cut {
                mode: Some(CutMode::Full),
                feed_lines: None,
            },
        ],
        ..ReceiptSpec::default()
    })
    .expect("encode escpos");
    assert!(escpos.starts_with(&[0x1B, 0x40]));
    assert!(escpos.ends_with(&[0x1D, 0x56, 0x00]));

    let zpl = encode_zpl(&LabelSpec {
        elements: vec![LabelElement::Text {
            x: 20,
            y: 20,
            text: "Box 1".to_owned(),
            font_height: Some(30),
            font_width: Some(30),
            font: None,
            rotation: None,
            x_mul: None,
            y_mul: None,
        }],
        ..LabelSpec::default()
    })
    .expect("encode zpl");
    assert!(String::from_utf8(zpl).expect("utf8").contains("^FDBox 1^FS"));
}

#[cfg(feature = "nsh")]
mod nsh_capability_tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::Path;
    use std::sync::Arc;
    use std::{fs, thread};

    use nsh_core::access::{Access, Capabilities, FileGrants, SocketGrant, TrustedPaths};
    use nsh_core::element::{JsError, Quotas, System, codes, declarations};
    use nsh_print::{
        CutMode, DitherMode, IPP_V1_1, IppAttributeGroup, IppResponse, IppValue, LabelElement, LabelSpec,
        Print, QrEccLevel, ReceiptOp, ReceiptSpec, authorize_file_read, authorize_ipp_endpoint,
        authorize_local_print, authorize_tcp_network, decode_request, encode_response,
    };
    use tempfile::TempDir;

    fn make_system(root: &Path, application: bool, sockets: Vec<&str>, fs_read: Vec<&str>) -> System {
        let mut declared = Capabilities::default();
        declared.application = application;
        for sock in sockets {
            declared
                .network
                .sockets
                .push(SocketGrant::new(sock).expect("valid socket grant"));
        }
        declared.fs = FileGrants::default();
        declared.fs.read = fs_read.into_iter().map(str::to_owned).collect();

        let mut paths = TrustedPaths::default();
        paths.plugin_dir = Some(root.to_path_buf());
        paths.home_dir = Some(root.to_path_buf());
        paths.cache_dir = Some(root.join("cache"));

        System::new(
            Arc::new(Access {
                declared,
                granted: None,
            }),
            Some(root.join("data")),
            paths,
            Quotas::default(),
        )
    }

    #[test]
    fn pure_encoders_and_rasterizers_require_no_capabilities() {
        let info = Print::engine_info();
        assert_eq!(info.name, "libprint");

        let qr =
            Print::rasterize_qr("https://nsh.dev/print".to_owned(), Some(3), Some(2), Some(QrEccLevel::High))
                .expect("rasterize qr");
        let ascii = Print::bitmap_ascii_preview(qr.clone()).expect("ascii preview");
        assert!(ascii.contains('#'));
        assert!(ascii.contains('.'));

        let gray = vec![0u8, 64, 192, 255, 255, 192, 64, 0];
        let bmp = Print::dither_bitmap(gray, 8, 1, Some(false), Some(DitherMode::FloydSteinberg), Some(128))
            .expect("dither grayscale");
        assert_eq!(bmp.bytes_per_row, 1);

        let escpos = Print::encode_esc_pos(ReceiptSpec {
            ops: vec![
                ReceiptOp::Bitmap {
                    bitmap: qr.clone(),
                    align: None,
                },
                ReceiptOp::Cut {
                    mode: Some(CutMode::Partial),
                    feed_lines: None,
                },
            ],
            ..ReceiptSpec::default()
        })
        .expect("encodeEscPos");
        assert!(escpos.len() > qr.data.len());

        let label = LabelSpec {
            elements: vec![LabelElement::Bitmap {
                x: 10,
                y: 10,
                bitmap: bmp,
            }],
            ..LabelSpec::default()
        };
        let zpl = Print::encode_zpl(label.clone()).expect("encodeZpl");
        assert!(String::from_utf8(zpl).expect("zpl").contains("^GFA,"));
        let tspl = Print::encode_tspl(label).expect("encodeTspl");
        assert!(tspl.starts_with(b"SIZE "));
    }

    #[test]
    fn enforces_application_network_and_fs_read_capabilities_with_symlink_protection() {
        let tmp = TempDir::new().expect("tempdir");
        let root = tmp.path();
        let data_dir = root.join("data");
        fs::create_dir_all(&data_dir).expect("mkdir data");
        let allowed_file = data_dir.join("receipt.txt");
        fs::write(&allowed_file, "Receipt Line 1\n").expect("write allowed file");

        let outside_dir = TempDir::new().expect("outside dir");
        let outside_secret = outside_dir.path().join("secret.txt");
        fs::write(&outside_secret, "TOP SECRET").expect("write outside");

        // 1. Local printer discovery gated by capabilities.application
        let no_caps = make_system(root, false, vec![], vec![]);
        let app_err =
            authorize_local_print(&no_caps, "listPrinters").expect_err("must deny without application");
        assert_eq!(JsError::from(app_err).code(), Some(codes::ACCESS_DENIED));
        assert_eq!(
            Print::list_printers(make_system(root, false, vec![], vec![]))
                .expect_err("listPrinters denied")
                .code(),
            Some(codes::ACCESS_DENIED)
        );
        assert_eq!(
            Print::default_printer(make_system(root, false, vec![], vec![]))
                .expect_err("defaultPrinter denied")
                .code(),
            Some(codes::ACCESS_DENIED)
        );
        // Granted with application: true
        let _ = Print::list_printers(make_system(root, true, vec![], vec![]))
            .expect("listPrinters allowed with application capability");

        // 2. TCP 9100 gated by capabilities.network.sockets
        let denied_tcp = authorize_tcp_network(&no_caps, "127.0.0.1", 9100, "sendTcpRaw")
            .expect_err("tcp 9100 denied without socket grant");
        assert_eq!(JsError::from(denied_tcp).code(), Some(codes::ACCESS_DENIED));

        let granted_tcp_sys = make_system(root, false, vec!["127.0.0.1:9100"], vec![]);
        authorize_tcp_network(&granted_tcp_sys, "127.0.0.1", 9100, "sendTcpRaw")
            .expect("exact socket grant allowed");
        assert!(authorize_tcp_network(&granted_tcp_sys, "127.0.0.1", 9101, "sendTcpRaw").is_err());

        // 3. IPP URI authorization: ipp:// requires network, unix:// requires application
        let denied_ipp = authorize_ipp_endpoint(&no_caps, "ipp://127.0.0.1:631/printers/test", "ippPrintJob")
            .expect_err("ipp:// denied without network grant");
        assert_eq!(JsError::from(denied_ipp).code(), Some(codes::ACCESS_DENIED));
        let granted_ipp_sys = make_system(root, false, vec!["127.0.0.1:631"], vec![]);
        authorize_ipp_endpoint(&granted_ipp_sys, "ipp://127.0.0.1:631/printers/test", "ippPrintJob")
            .expect("ipp:// allowed with matching socket grant");

        let denied_unix_ipp =
            authorize_ipp_endpoint(&no_caps, "unix:///run/cups/cups.sock", "ippGetPrinters")
                .expect_err("unix:// denied without application grant");
        assert_eq!(JsError::from(denied_unix_ipp).code(), Some(codes::ACCESS_DENIED));
        let granted_app_sys = make_system(root, true, vec![], vec![]);
        authorize_ipp_endpoint(&granted_app_sys, "unix:///run/cups/cups.sock", "ippGetPrinters")
            .expect("unix:// trusted CUPS socket allowed with application grant");
        let denied_non_cups =
            authorize_ipp_endpoint(&granted_app_sys, "unix:///var/run/docker.sock", "ippGetPrinters")
                .expect_err("arbitrary non-CUPS Unix socket must be denied");
        assert_eq!(JsError::from(denied_non_cups).code(), Some(codes::ACCESS_DENIED));
        let denied_traversal_sock = authorize_ipp_endpoint(
            &granted_app_sys,
            "unix:///run/cups/../../var/run/docker.sock",
            "ippGetPrinters",
        )
        .expect_err("dot-dot traversal in Unix socket path must be denied");
        assert_eq!(JsError::from(denied_traversal_sock).code(), Some(codes::ACCESS_DENIED));
        assert!(
            authorize_ipp_endpoint(&granted_ipp_sys, "ipp://127.0.0.1:631/printers/../admin", "ippPrintJob")
                .is_err(),
            "dot-segment IPP HTTP path must be rejected before authorization"
        );
        assert!(
            authorize_ipp_endpoint(
                &granted_ipp_sys,
                "ipp://127.0.0.1:631/printers/a\r\nX-Injected: 1",
                "ippPrintJob"
            )
            .is_err(),
            "CRLF in IPP URI must be rejected"
        );

        // 4. printFile requires BOTH application and fs.read, and blocks symlink escapes
        let allowed_str = allowed_file.to_string_lossy().into_owned();
        let app_only = make_system(root, true, vec![], vec![]);
        let err_no_fs = Print::print_file("Thermal".to_owned(), allowed_str.clone(), None, app_only)
            .expect_err("printFile must require fs.read");
        assert_eq!(err_no_fs.code(), Some(codes::ACCESS_DENIED));

        let fs_only = make_system(root, false, vec![], vec!["${dataDir}"]);
        let err_no_app = Print::print_file("Thermal".to_owned(), allowed_str.clone(), None, fs_only)
            .expect_err("printFile must require application");
        assert_eq!(err_no_app.code(), Some(codes::ACCESS_DENIED));

        let both = make_system(root, true, vec![], vec!["${dataDir}"]);
        let unc_err = authorize_file_read(&both, r"\\attacker.example\share\secret.txt", "printFile")
            .expect_err("UNC remote path must be rejected before filesystem probe");
        assert_eq!(JsError::from(unc_err).code(), Some(codes::ACCESS_DENIED));

        let resolved = authorize_file_read(&both, &allowed_str, "printFile")
            .expect("authorize_file_read allows canonical file inside dataDir");
        assert_eq!(resolved, fs::canonicalize(&allowed_file).expect("canonicalize"));

        #[cfg(unix)]
        {
            let escape_link = data_dir.join("escape_receipt.txt");
            std::os::unix::fs::symlink(&outside_secret, &escape_link).expect("create symlink");
            let link_str = escape_link.to_string_lossy().into_owned();
            let sym_err = authorize_file_read(&both, &link_str, "printFile")
                .expect_err("symlink pointing outside granted root must be rejected");
            assert_eq!(JsError::from(sym_err).code(), Some(codes::ACCESS_DENIED));
        }
    }

    #[test]
    fn live_nsh_send_tcp_raw_and_ipp_get_printers_with_network_grants() {
        let tmp = TempDir::new().expect("tempdir");
        let root = tmp.path();

        // Live TCP 9100 test through Print::send_tcp_raw
        let tcp_listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind tcp");
        let tcp_port = tcp_listener.local_addr().expect("addr").port();
        let tcp_srv = thread::spawn(move || {
            let (mut s, _) = tcp_listener.accept().expect("accept");
            let mut buf = Vec::new();
            s.read_to_end(&mut buf).expect("read");
            buf
        });

        let denied_sys = make_system(root, false, vec![], vec![]);
        assert_eq!(
            Print::send_tcp_raw("127.0.0.1".to_owned(), tcp_port, vec![0x1B, 0x40], Some(2_000), denied_sys)
                .expect_err("must deny without socket grant")
                .code(),
            Some(codes::ACCESS_DENIED)
        );

        let tcp_grant = format!("127.0.0.1:{tcp_port}");
        let allowed_tcp = make_system(root, false, vec![&tcp_grant], vec![]);
        let sent = Print::send_tcp_raw(
            "127.0.0.1".to_owned(),
            tcp_port,
            b"\x1b@TEST\n".to_vec(),
            Some(5_000),
            allowed_tcp,
        )
        .expect("authorized sendTcpRaw succeeds");
        assert_eq!(sent.bytes_sent, 7);
        assert_eq!(tcp_srv.join().expect("tcp join"), b"\x1b@TEST\n");

        // Live IPP test through Print::ipp_get_printers
        let ipp_listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind ipp");
        let ipp_port = ipp_listener.local_addr().expect("addr").port();
        let ipp_srv = thread::spawn(move || {
            // CUPS-Get-Default + CUPS-Get-Printers
            for _ in 0..2 {
                let (mut stream, _) = ipp_listener.accept().expect("accept ipp");
                let mut raw = Vec::new();
                let mut buf = [0u8; 2048];
                let mut hdr_end = None;
                let mut cl = 0usize;
                loop {
                    let n = stream.read(&mut buf).expect("read");
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if hdr_end.is_none()
                        && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        hdr_end = Some(pos);
                        for line in String::from_utf8_lossy(&raw[..pos]).lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                cl = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(pos) = hdr_end
                        && raw.len() >= pos + 4 + cl
                    {
                        break;
                    }
                }
                let pos = hdr_end.expect("header");
                let req = decode_request(&raw[pos + 4..pos + 4 + cl]).expect("decode");
                let mut resp = IppResponse::new(IPP_V1_1, 0x0000, req.request_id);
                let mut pg = IppAttributeGroup::new(0x04);
                pg.push("printer-name", IppValue::NameWithoutLanguage("Lab_Thermal".to_owned()));
                pg.push("printer-state", IppValue::Enum(3));
                resp.groups.push(pg);
                let body = encode_response(&resp).expect("encode");
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(&body);
            }
        });

        let ipp_grant = format!("127.0.0.1:{ipp_port}");
        let allowed_ipp = make_system(root, false, vec![&ipp_grant], vec![]);
        let printers =
            Print::ipp_get_printers(format!("ipp://127.0.0.1:{ipp_port}/"), Some(5_000), allowed_ipp)
                .expect("authorized ippGetPrinters succeeds");
        assert_eq!(printers.len(), 1);
        assert_eq!(printers[0].name, "Lab_Thermal");
        ipp_srv.join().expect("ipp join");
    }

    #[test]
    fn typescript_declarations_export_print_and_all_methods() {
        let ui_set = nsh_print::registry();
        let dts = declarations(&ui_set, &[]);
        for symbol in [
            "Print",
            "engineInfo",
            "encodeEscPos",
            "encodeZpl",
            "encodeTspl",
            "rasterizeQr",
            "ditherBitmap",
            "bitmapAsciiPreview",
            "listPrinters",
            "defaultPrinter",
            "printerCapabilities",
            "printRaw",
            "printFile",
            "listJobs",
            "cancelJob",
            "ippGetPrinters",
            "ippGetPrinterAttributes",
            "ippPrintJob",
            "ippGetJobs",
            "ippCancelJob",
            "sendTcpRaw",
            "ReceiptSpec",
            "LabelSpec",
            "MonoBitmap",
            "PrinterInfo",
            "PrinterCapabilities",
            "PrintJob",
            "PrintResult",
        ] {
            assert!(dts.contains(symbol), "declarations must export {symbol}:\n{dts}");
        }
    }
}
