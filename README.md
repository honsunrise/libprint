# libprint & nsh-print

Cross-platform printer discovery, pure-Rust IPP 1.1/2.0 wire protocol and client, raw TCP 9100 (JetDirect) transport, and thermal receipt & label encoders (`ESC/POS`, `ZPL II`, `TSPL2`, 1-bit bitmap dithering, and pure-Rust QR rasterization) for Rust and Native Shell (`nshm`).

## Workspace Crates

| Crate | Path | Description |
| --- | --- | --- |
| `libprint` | `.` | Pure-Rust library (`default = []`, zero `nsh-core` dependency by default; optional `nsh` feature for `JsObject`/`PropEnum` derives). |
| `nsh-print` | `crates/nsh-print` | Native Shell (`nshm`) module wrapper (`#![forbid(unsafe_code)]`) exporting `Print` under `"nsh-print"` with capability enforcement. |

## Capabilities & Features

- **Pure-Rust IPP 1.1 / 2.0 (RFC 8010 / 8011)**: Binary request encoder and response decoder supporting attribute group delimiters, typed value tags (integer, boolean, enum, octetString, resolution, rangeOfInteger, text/name/keyword/uri/charset/naturalLanguage/mimeMediaType), multi-valued attributes, and status codes. HTTP/1.1 client over TCP (`ipp://`, `http://`) and Unix domain sockets (`unix:///run/cups/cups.sock`).
- **Cross-Platform Local Queues & Raw TCP 9100**:
  - Linux / macOS: Local CUPS IPP over Unix socket or loopback TCP with `lpstat` / `lp` / `cancel` fallback.
  - Windows: Isolated Win32 `winspool.drv` spooler bindings (`EnumPrintersW`, `GetDefaultPrinterW`, raw `WritePrinter`, `EnumJobsW`, `SetJobW`).
  - Raw TCP JetDirect (`socket://host:9100`): `send_tcp_raw` / `Print.sendTcpRaw`.
- **Thermal Receipt & Label Protocol Engines**:
  - **ESC/POS**: `EscPosEncoder` and declarative `ReceiptSpec` (init, code page, alignment, bold, underline, invert, double width/height, Font A/B, two-column layout, dividers, feeds, native `GS ( k` QR, raster `GS v 0` QR/bitmaps, 1D barcodes `CODE128`/`EAN13`/`UPCA`/`CODE39`, cash drawer kick, full/partial cut).
  - **ZPL II**: `ZplEncoder` and declarative `LabelSpec` (`^XA`..`^XZ`, `^PW`, `^LL`, `^MD`, `^FO`/`^A0`/`^FD`, `^BC`, `^BQ`, `^GB`, `^GFA` ASCII-hex graphics, `^PQ`).
  - **TSPL / TSPL2**: `TsplEncoder` and declarative `LabelSpec` (`SIZE`, `GAP`, `DENSITY`, `DIRECTION`, `CLS`, `TEXT`, `BARCODE`, `QRCODE`, `BOX`, `BAR`, `BITMAP`, `PRINT`).
  - **1-Bit Raster & QR**: Pure-Rust RGBA/grayscale monochrome packing with hard threshold and Floyd-Steinberg dithering, plus pure-Rust QR matrix rasterization.

## Native Shell Capability Matrix

| Operation | Required `nsh.json` Capability |
| --- | --- |
| `engineInfo`, `encodeEscPos`, `encodeZpl`, `encodeTspl`, `rasterizeQr`, `ditherBitmap`, `bitmapAsciiPreview` | None (pure computation) |
| `listPrinters`, `defaultPrinter`, `printerCapabilities`, `printRaw`, `listJobs`, `cancelJob`, `ipp*` (`unix://`) | `capabilities.application: true` |
| `ippGetPrinters`, `ippGetPrinterAttributes`, `ippPrintJob`, `ippGetJobs`, `ippCancelJob` (`ipp://`/`http://`), `sendTcpRaw` | `capabilities.network.sockets` (or `capabilities.network.http` for IPP) |
| `printFile` | `capabilities.application: true` and `capabilities.fs.read` (with symlink canonicalization) |

## Rust Usage (`libprint`)

```rust
use libprint::{CutMode, EscPosEncoder, QrEccLevel, send_tcp_raw};

let mut enc = EscPosEncoder::initialized();
enc.bold(true)
    .line("NSH COFFEE")
    .bold(false)
    .columns("Espresso", "$3.50", 32)
    .divider('-', 32);
enc.qr_native("https://example.com/order/42", 5, QrEccLevel::Medium)?;
enc.feed(3).cut(CutMode::Partial, 0);

let payload = enc.finish();
send_tcp_raw("192.168.1.50", 9100, &payload, Some(5_000))?;
```

## Native Shell TSX Usage (`nsh-print`)

```tsx
import { Print } from "nsh-print";

const escpos = Print.encodeEscPos({
  columns: 32,
  ops: [
    { kind: "text", text: "ORDER #1042", align: "center", bold: true },
    { kind: "columns", left: "Pour Over", right: "$6.50" },
    { kind: "qr", data: "https://example.com/order/1042", moduleSize: 5 },
    { kind: "cut", mode: "partial" },
  ],
});

Print.sendTcpRaw("192.168.1.50", 9100, escpos, 5000);
```

See [crates/nsh-print/examples/print-console/App.tsx](crates/nsh-print/examples/print-console/App.tsx) for a complete interactive TSX receipt/label preview and spooler console.

## Development & Verification

```bash
devenv shell -- bash -lc '
  taplo format --check
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo clippy -p libprint --no-default-features --all-targets -- -D warnings
  cargo clippy -p nsh-print --no-default-features --all-targets -- -D warnings
  cargo test --workspace
  cargo test -p libprint --no-default-features
  cargo test -p nsh-print --no-default-features
  RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
  cargo publish --workspace --dry-run --allow-dirty
'
```

## License

Licensed under the [Apache License, Version 2.0](LICENSE-APACHE).
