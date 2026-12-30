import { computed, mount, platform, Scroll, signal, Text, View, windowSize } from "nsh";
import { Input } from "nsh/base";
import { Window } from "nsh/desktop";
import {
  Print,
  type DitherMode,
  type EngineInfo,
  type LabelSpec,
  type MonoBitmap,
  type PrinterInfo,
  type QrEccLevel,
  type ReceiptOp,
  type ReceiptSpec,
} from "nsh-print";
import {
  Badge,
  type BadgeTone,
  EmptyState,
  KeyValueRow,
  KpiCard,
  MeterBar,
  NavItem,
  PillButton,
  SectionCard,
} from "./components";

type TabId = "receipt" | "label" | "raster" | "printers";
type LabelLanguage = "zpl" | "tspl";

const INITIAL_STORE = "NSH ROASTERS";
const INITIAL_ITEM = "Pour Over V60";
const INITIAL_PRICE = "$6.50";
const INITIAL_QR = "https://nsh.dev/receipt/1042";
const INITIAL_PARCEL = "PKG-2026-1042";
const INITIAL_IPP_URI = "ipp://127.0.0.1:631/printers/Thermal_80mm";
const INITIAL_TCP_HOST = "192.168.1.50";
const INITIAL_TCP_PORT = "9100";

function toHexPreview(bytes: Uint8Array, limit: number): string {
  const count = Math.min(bytes.length, limit);
  const parts: string[] = [];
  for (let i = 0; i < count; i += 1) {
    parts.push(bytes[i].toString(16).toUpperCase().padStart(2, "0"));
  }
  const suffix = bytes.length > limit ? ` ... (+${bytes.length - limit} bytes)` : "";
  return `${parts.join(" ")}${suffix}`;
}

function decodeAscii(bytes: Uint8Array, limit: number): string {
  const count = Math.min(bytes.length, limit);
  let out = "";
  for (let i = 0; i < count; i += 1) {
    const b = bytes[i];
    if (b === 10 || b === 13 || (b >= 32 && b <= 126)) {
      out += String.fromCharCode(b);
    } else {
      out += ".";
    }
  }
  if (bytes.length > limit) {
    out += `\n... (+${bytes.length - limit} bytes)`;
  }
  return out;
}

function toBlockPreview(ascii: string): string {
  return ascii.replaceAll("#", "██").replaceAll(".", "··");
}

function countDarkRatio(ascii: string): { dark: number; total: number; percent: number } {
  let dark = 0;
  let total = 0;
  for (let i = 0; i < ascii.length; i += 1) {
    const ch = ascii[i];
    if (ch === "#") {
      dark += 1;
      total += 1;
    } else if (ch === ".") {
      total += 1;
    }
  }
  return {
    dark,
    total,
    percent: total > 0 ? (dark / total) * 100 : 0,
  };
}

function buildSampleGradientRgba(width: number, height: number): Uint8Array {
  const buf = new Uint8Array(width * height * 4);
  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      const idx = (y * width + x) * 4;
      const v = Math.floor(((x + y) / (width + height)) * 255);
      buf[idx] = v;
      buf[idx + 1] = v;
      buf[idx + 2] = v;
      buf[idx + 3] = 255;
    }
  }
  return buf;
}

interface ReceiptCompileResult {
  encoded: Uint8Array;
  qrBitmap: MonoBitmap;
  qrAscii: string;
  ditherBitmap: MonoBitmap;
  ditherAscii: string;
}

function compileReceipt(
  store: string,
  item: string,
  price: string,
  qrText: string,
  opts: {
    includeQr: boolean;
    includeBarcode: boolean;
    includeCut: boolean;
    includeDrawer: boolean;
    ecc: QrEccLevel;
    ditherMode: DitherMode;
  },
): ReceiptCompileResult {
  const safeQr = qrText || "https://nsh.dev";
  const qrBitmap = Print.rasterizeQr(safeQr, 1, 1, opts.ecc);
  const qrAscii = Print.bitmapAsciiPreview(qrBitmap);

  const grad = buildSampleGradientRgba(24, 10);
  const ditherBitmap = Print.ditherBitmap(grad, 24, 10, true, opts.ditherMode, 128);
  const ditherAscii = Print.bitmapAsciiPreview(ditherBitmap);

  const ops: ReceiptOp[] = [
    {
      kind: "text",
      text: store || "STORE",
      align: "center",
      bold: true,
      doubleWidth: true,
      doubleHeight: true,
    },
    { kind: "divider", char: "=" },
    { kind: "columns", left: item || "Item", right: price || "$0.00" },
    { kind: "divider", char: "-" },
    { kind: "columns", left: "TOTAL", right: price || "$0.00", bold: true },
  ];

  if (opts.includeBarcode) {
    ops.push({
      kind: "barcode",
      barcodeType: "code128",
      data: "ORD-1042",
      height: 48,
      moduleWidth: 2,
      hri: "below",
      align: "center",
    });
  }
  if (opts.includeQr) {
    ops.push({ kind: "qr", data: safeQr, moduleSize: 5, ecc: opts.ecc, align: "center" });
  }
  ops.push({ kind: "bitmap", bitmap: ditherBitmap, align: "center" });
  ops.push({ kind: "feed", lines: 2 });
  if (opts.includeDrawer) {
    ops.push({ kind: "cashDrawer", pin: 0, onTime: 25, offTime: 250 });
  }
  if (opts.includeCut) {
    ops.push({ kind: "cut", mode: "partial" });
  }

  const spec: ReceiptSpec = {
    initialize: true,
    columns: 32,
    ops,
  };
  const encoded = Print.encodeEscPos(spec);
  return { encoded, qrBitmap, qrAscii, ditherBitmap, ditherAscii };
}

function compileLabel(lang: LabelLanguage, store: string, parcel: string, qrText: string) {
  const safeParcel = parcel || "PKG-0001";
  const qr = Print.rasterizeQr(safeParcel, 2, 1, "medium");
  const spec: LabelSpec = {
    widthDots: 812,
    heightDots: 406,
    widthMm: 100,
    heightMm: 50,
    gapMm: 2,
    dpi: 203,
    darkness: 10,
    copies: 1,
    elements: [
      { kind: "box", x: 10, y: 10, width: 790, height: 386, thickness: 3 },
      { kind: "text", x: 30, y: 30, text: store || "NSH LOGISTICS", fontHeight: 36 },
      { kind: "barcode", x: 30, y: 95, data: safeParcel, height: 70 },
      { kind: "qr", x: 540, y: 36, data: qrText || "https://nsh.dev", size: 4 },
      { kind: "bitmap", x: 540, y: 220, bitmap: qr },
    ],
  };
  const bytes = lang === "zpl" ? Print.encodeZpl(spec) : Print.encodeTspl(spec);
  return { bytes, preview: decodeAscii(bytes, 700) };
}

function printerStateTone(state: string): BadgeTone {
  switch (state) {
    case "idle":
      return "good";
    case "processing":
      return "accent";
    case "stopped":
      return "danger";
    default:
      return "neutral";
  }
}

function App() {
  const initialEngine: EngineInfo = Print.engineInfo();
  const initialReceipt = compileReceipt(INITIAL_STORE, INITIAL_ITEM, INITIAL_PRICE, INITIAL_QR, {
    includeQr: true,
    includeBarcode: true,
    includeCut: true,
    includeDrawer: false,
    ecc: "medium",
    ditherMode: "floydSteinberg",
  });
  const initialLabel = compileLabel("zpl", INITIAL_STORE, INITIAL_PARCEL, INITIAL_QR);
  let initialPrinters: PrinterInfo[] = [];
  try {
    initialPrinters = Print.listPrinters();
  } catch {
    initialPrinters = [];
  }

  const activeTab = signal<TabId>("receipt");
  const labelLang = signal<LabelLanguage>("zpl");
  const storeName = signal(INITIAL_STORE);
  const itemLabel = signal(INITIAL_ITEM);
  const itemPrice = signal(INITIAL_PRICE);
  const qrPayload = signal(INITIAL_QR);
  const parcelCode = signal(INITIAL_PARCEL);
  const ippUri = signal(INITIAL_IPP_URI);
  const tcpHost = signal(INITIAL_TCP_HOST);
  const tcpPort = signal(INITIAL_TCP_PORT);

  const includeQr = signal(true);
  const includeBarcode = signal(true);
  const includeCut = signal(true);
  const includeDrawer = signal(false);
  const qrEcc = signal<QrEccLevel>("medium");
  const ditherMode = signal<DitherMode>("floydSteinberg");

  const status = signal(
    `Ready · ${initialReceipt.encoded.length}B ESC/POS · ${initialLabel.bytes.length}B ZPL · ${initialPrinters.length} local printer(s)`,
  );

  const printers = signal<PrinterInfo[]>(initialPrinters);
  const receiptBytes = signal<Uint8Array>(initialReceipt.encoded);
  const qrBitmap = signal<MonoBitmap>(initialReceipt.qrBitmap);
  const qrAscii = signal(initialReceipt.qrAscii);
  const ditherBitmap = signal<MonoBitmap>(initialReceipt.ditherBitmap);
  const ditherAscii = signal(initialReceipt.ditherAscii);
  const labelOutput = signal(initialLabel.preview);
  const labelByteCount = signal(initialLabel.bytes.length);

  const rebuildReceipt = (overrides?: {
    store?: string;
    item?: string;
    price?: string;
    qr?: string;
    includeQr?: boolean;
    includeBarcode?: boolean;
    includeCut?: boolean;
    includeDrawer?: boolean;
    ecc?: QrEccLevel;
    ditherMode?: DitherMode;
  }) => {
    try {
      const res = compileReceipt(
        overrides?.store ?? storeName(),
        overrides?.item ?? itemLabel(),
        overrides?.price ?? itemPrice(),
        overrides?.qr ?? qrPayload(),
        {
          includeQr: overrides?.includeQr ?? includeQr(),
          includeBarcode: overrides?.includeBarcode ?? includeBarcode(),
          includeCut: overrides?.includeCut ?? includeCut(),
          includeDrawer: overrides?.includeDrawer ?? includeDrawer(),
          ecc: overrides?.ecc ?? qrEcc(),
          ditherMode: overrides?.ditherMode ?? ditherMode(),
        },
      );
      qrBitmap.set(res.qrBitmap);
      qrAscii.set(res.qrAscii);
      ditherBitmap.set(res.ditherBitmap);
      ditherAscii.set(res.ditherAscii);
      receiptBytes.set(res.encoded);
      status.set(`Encoded ESC/POS receipt: ${res.encoded.length} bytes`);
    } catch (err) {
      status.set(`Receipt encode failed: ${String(err)}`);
    }
  };

  const rebuildLabel = (nextLang?: LabelLanguage, nextParcel?: string) => {
    try {
      const lang = nextLang ?? labelLang();
      const res = compileLabel(lang, storeName(), nextParcel ?? parcelCode(), qrPayload());
      labelByteCount.set(res.bytes.length);
      labelOutput.set(res.preview);
      status.set(`Encoded ${lang.toUpperCase()} label: ${res.bytes.length} bytes`);
    } catch (err) {
      status.set(`Label encode failed: ${String(err)}`);
    }
  };

  const refreshPrinters = () => {
    try {
      const found = Print.listPrinters();
      printers.set(found);
      status.set(`Discovered ${found.length} local printer(s) via ${initialEngine.backends.join(", ")}`);
    } catch (err) {
      status.set(`Printer discovery failed: ${String(err)}`);
    }
  };

  const isCompact = computed(() => windowSize().width < (platform.desktop ? 760 : 900));

  const activeProtocolName = () => {
    switch (activeTab()) {
      case "receipt":
        return "ESC/POS";
      case "label":
        return labelLang() === "zpl" ? "ZPL II" : "TSPL2";
      case "raster":
        return "1-Bit Raster";
      case "printers":
        return "IPP / TCP 9100";
    }
  };

  const activePayloadBytes = () => {
    switch (activeTab()) {
      case "receipt":
        return receiptBytes().length;
      case "label":
        return labelByteCount();
      case "raster":
        return qrBitmap().data.length + ditherBitmap().data.length;
      case "printers":
        return receiptBytes().length + labelByteCount();
    }
  };

  const tabs = (): Array<{ id: TabId; label: string; count?: string; testID: string }> => [
    { id: "receipt", label: "Receipt (ESC/POS)", count: `${receiptBytes().length}B`, testID: "tab-receipt" },
    { id: "label", label: "Label (ZPL / TSPL)", count: labelLang().toUpperCase(), testID: "tab-label" },
    {
      id: "raster",
      label: "QR & Rasterizer",
      count: `${qrBitmap().width}px`,
      testID: "tab-raster",
    },
    {
      id: "printers",
      label: "Printers & IPP",
      count: `${printers().length}`,
      testID: "tab-printers",
    },
  ];

  const renderReceiptTab = () => {
    const activeFlags = [
      includeQr() ? "QR" : null,
      includeBarcode() ? "CODE128" : null,
      includeDrawer() ? "DRAWER" : null,
      includeCut() ? "CUT" : null,
    ].filter((f): f is string => f !== null);

    return (
      <View class="gap-4">
        <SectionCard
          title="Receipt Builder"
          subtitle="Configure ESC/POS header, line items, barcodes, QR, and hardware peripherals"
          badge={`${receiptBytes().length} bytes`}
          badgeTone="accent"
        >
          <View class="flex-row flex-wrap gap-3">
            <View class="min-w-[180px] flex-1 gap-1">
              <Text class="text-xs text-muted-foreground">Store Title</Text>
              <Input
                testID="store-input"
                value={storeName()}
                onChange={({ value }) => {
                  storeName.set(value);
                  rebuildReceipt({ store: value });
                }}
                class="h-8 rounded-lg border border-border bg-background px-3 text-xs text-foreground"
              />
            </View>
            <View class="min-w-[160px] flex-1 gap-1">
              <Text class="text-xs text-muted-foreground">Line Item</Text>
              <Input
                testID="item-input"
                value={itemLabel()}
                onChange={({ value }) => {
                  itemLabel.set(value);
                  rebuildReceipt({ item: value });
                }}
                class="h-8 rounded-lg border border-border bg-background px-3 text-xs text-foreground"
              />
            </View>
            <View class="min-w-[100px] w-28 gap-1">
              <Text class="text-xs text-muted-foreground">Price</Text>
              <Input
                testID="price-input"
                value={itemPrice()}
                onChange={({ value }) => {
                  itemPrice.set(value);
                  rebuildReceipt({ price: value });
                }}
                class="h-8 rounded-lg border border-border bg-background px-3 text-xs text-foreground"
              />
            </View>
            <View class="min-w-[200px] flex-1 gap-1">
              <Text class="text-xs text-muted-foreground">QR Payload</Text>
              <Input
                testID="qr-input"
                value={qrPayload()}
                onChange={({ value }) => {
                  qrPayload.set(value);
                  rebuildReceipt({ qr: value });
                }}
                class="h-8 rounded-lg border border-border bg-background px-3 text-xs text-foreground"
              />
            </View>
          </View>

          <View class="flex-row flex-wrap items-center justify-between gap-2 pt-1">
            <View class="flex-row flex-wrap gap-1.5">
              <PillButton
                testID="toggle-qr"
                label={includeQr() ? "QR: ON" : "QR: OFF"}
                active={includeQr()}
                tone="good"
                onPress={() => {
                  const next = !includeQr();
                  includeQr.set(next);
                  rebuildReceipt({ includeQr: next });
                }}
              />
              <PillButton
                testID="toggle-barcode"
                label={includeBarcode() ? "Barcode: ON" : "Barcode: OFF"}
                active={includeBarcode()}
                tone="good"
                onPress={() => {
                  const next = !includeBarcode();
                  includeBarcode.set(next);
                  rebuildReceipt({ includeBarcode: next });
                }}
              />
              <PillButton
                testID="toggle-cut"
                label={includeCut() ? "Cut: Partial" : "Cut: OFF"}
                active={includeCut()}
                tone="good"
                onPress={() => {
                  const next = !includeCut();
                  includeCut.set(next);
                  rebuildReceipt({ includeCut: next });
                }}
              />
              <PillButton
                testID="toggle-drawer"
                label={includeDrawer() ? "Drawer Kick: ON" : "Drawer Kick: OFF"}
                active={includeDrawer()}
                tone="warn"
                onPress={() => {
                  const next = !includeDrawer();
                  includeDrawer.set(next);
                  rebuildReceipt({ includeDrawer: next });
                }}
              />
            </View>
            <View
              role="button"
              onPress={() => rebuildReceipt()}
              class="rounded-lg bg-primary px-3.5 py-1.5"
            >
              <Text class="text-xs font-semibold text-primary-foreground">Encode Receipt</Text>
            </View>
          </View>
        </SectionCard>

        <View class="flex-row flex-wrap gap-3">
          <View class="min-w-[280px] flex-1">
            <SectionCard
              title="Thermal Paper Preview"
              subtitle="80mm roll · 32 columns · Font A"
              badge={activeFlags.join(" · ") || "TEXT ONLY"}
            >
              <View class="rounded-lg border border-border bg-secondary/30 p-4 gap-2">
                <Text class="text-center text-sm font-bold font-mono text-foreground">
                  {storeName() || "STORE"}
                </Text>
                <Text class="text-center text-[11px] font-mono text-muted-foreground">
                  ================================
                </Text>
                <View class="flex-row items-center justify-between">
                  <Text class="text-xs font-mono text-foreground">{itemLabel() || "Item"}</Text>
                  <Text class="text-xs font-mono text-foreground">{itemPrice() || "$0.00"}</Text>
                </View>
                <Text class="text-center text-[11px] font-mono text-muted-foreground">
                  --------------------------------
                </Text>
                <View class="flex-row items-center justify-between">
                  <Text class="text-xs font-bold font-mono text-foreground">TOTAL</Text>
                  <Text class="text-xs font-bold font-mono text-foreground">
                    {itemPrice() || "$0.00"}
                  </Text>
                </View>
                {includeBarcode() ? (
                  <View class="items-center rounded border border-border/60 bg-card px-3 py-1.5 gap-0.5">
                    <Text class="text-xs font-mono text-foreground">|||| || ||| |||| || | ||| ||||</Text>
                    <Text class="text-[10px] font-mono text-muted-foreground">ORD-1042 (CODE128)</Text>
                  </View>
                ) : null}
                {includeQr() ? (
                  <View class="items-center rounded border border-border/60 bg-card p-2 gap-1">
                    <Text class="text-[10px] font-mono text-muted-foreground">
                      {`QR (${qrBitmap().width}×${qrBitmap().height} · ECC ${qrEcc().toUpperCase()})`}
                    </Text>
                    <Text class="text-[10px] font-mono text-foreground">{qrPayload()}</Text>
                  </View>
                ) : null}
                {includeDrawer() ? (
                  <Badge label="ESC p · Cash Drawer Pulse Triggered" tone="warn" />
                ) : null}
                {includeCut() ? (
                  <Text class="text-center text-[11px] font-mono text-muted-foreground">
                    - - - - ✂ PARTIAL CUT (GS V 1) - - - -
                  </Text>
                ) : null}
              </View>
            </SectionCard>
          </View>

          <View class="min-w-[280px] flex-1">
            <SectionCard
              title="ESC/POS Hex Wire Inspector"
              subtitle={`ESC/POS Stream: ${receiptBytes().length} bytes`}
              badge="1B 40"
              badgeTone="good"
            >
              <KeyValueRow label="Init Sequence" value="ESC @ (1B 40)" />
              <KeyValueRow
                label="Raster Bitmap"
                value={`${ditherBitmap().width}×${ditherBitmap().height} (${ditherBitmap().data.length}B GS v 0)`}
              />
              <KeyValueRow label="Enabled Ops" value={activeFlags.join(", ") || "Text + Bitmap"} />
              <View class="rounded-lg border border-border bg-secondary/40 p-3">
                <Text class="text-[11px] font-mono text-foreground">
                  {toHexPreview(receiptBytes(), 96)}
                </Text>
              </View>
            </SectionCard>
          </View>
        </View>
      </View>
    );
  };

  const renderLabelTab = () => {
    return (
      <View class="gap-4">
        <SectionCard
          title="Shipping Label Compiler"
          subtitle="Compile identical LabelSpec geometry into Zebra ZPL II or TSC TSPL2 commands"
          badge={`${labelByteCount()} bytes`}
          badgeTone="accent"
        >
          <View class="flex-row flex-wrap items-center justify-between gap-2">
            <View class="flex-row gap-2">
              <PillButton
                testID="btn-lang-zpl"
                label="ZPL II"
                active={labelLang() === "zpl"}
                onPress={() => {
                  labelLang.set("zpl");
                  rebuildLabel("zpl", undefined);
                }}
              />
              <PillButton
                testID="btn-lang-tspl"
                label="TSPL2"
                active={labelLang() === "tspl"}
                onPress={() => {
                  labelLang.set("tspl");
                  rebuildLabel("tspl", undefined);
                }}
              />
            </View>
            <View class="flex-row gap-1.5">
              <Badge label="100 × 50 mm" />
              <Badge label="203 DPI · 812×406" tone="accent" />
            </View>
          </View>
          <View class="gap-1">
            <Text class="text-xs text-muted-foreground">Parcel Barcode</Text>
            <Input
              testID="parcel-input"
              value={parcelCode()}
              onChange={({ value }) => {
                parcelCode.set(value);
                rebuildLabel(undefined, value);
              }}
              class="h-8 rounded-lg border border-border bg-background px-3 text-xs text-foreground"
            />
          </View>
        </SectionCard>

        <View class="flex-row flex-wrap gap-3">
          <View class="min-w-[280px] flex-1">
            <SectionCard
              title="Shipping Label Preview"
              subtitle="Direct thermal 4×2 in parcel label"
              badge={labelLang().toUpperCase()}
              badgeTone="good"
            >
              <View class="rounded-lg border-2 border-foreground/70 bg-background p-4 gap-3">
                <View class="flex-row items-center justify-between gap-2 border-b border-border pb-2">
                  <Text class="text-sm font-bold text-foreground">
                    {storeName() || "NSH LOGISTICS"}
                  </Text>
                  <Badge label="PRIORITY" tone="accent" />
                </View>
                <View class="flex-row items-center justify-between gap-3">
                  <View class="flex-1 gap-1">
                    <Text class="text-[10px] font-medium text-muted-foreground">
                      TRACKING CODE128
                    </Text>
                    <Text class="text-sm font-mono text-foreground">
                      |||| || ||| |||| || | ||| ||||
                    </Text>
                    <Text class="text-xs font-semibold font-mono text-foreground">
                      {parcelCode() || "PKG-0001"}
                    </Text>
                  </View>
                  <View class="rounded border border-border bg-secondary/40 px-3 py-2 items-center">
                    <Text class="text-[10px] font-mono text-foreground">QR + BITMAP</Text>
                    <Text class="text-[10px] font-mono text-muted-foreground">ECC M · 4x</Text>
                  </View>
                </View>
                <View class="flex-row items-center justify-between border-t border-border pt-2">
                  <Text class="text-[10px] text-muted-foreground">Darkness 10 · Gap 2.0 mm</Text>
                  <Text class="text-[10px] font-mono text-muted-foreground">Copies: 1</Text>
                </View>
              </View>
            </SectionCard>
          </View>

          <View class="min-w-[280px] flex-1">
            <SectionCard
              title="Wire Command Preview"
              subtitle={`Compiled ${labelLang().toUpperCase()} payload: ${labelByteCount()} bytes`}
              badge={labelLang() === "zpl" ? "^XA .. ^XZ" : "SIZE .. PRINT"}
            >
              <View class="rounded-lg border border-border bg-secondary/40 p-3">
                <Text class="text-[11px] font-mono text-foreground">{labelOutput()}</Text>
              </View>
            </SectionCard>
          </View>
        </View>
      </View>
    );
  };

  const renderRasterTab = () => {
    const qrStats = countDarkRatio(qrAscii());
    const ditherStats = countDarkRatio(ditherAscii());

    return (
      <View class="gap-4">
        <SectionCard
          title="QR & Bitmap Rasterizer Controls"
          subtitle="Pure-Rust 1-bit MSB-first monochrome encoder (no external image codecs)"
          badge={`${qrBitmap().width}×${qrBitmap().height} QR`}
          badgeTone="accent"
        >
          <View class="flex-row flex-wrap items-center justify-between gap-2">
            <View class="flex-row flex-wrap items-center gap-1.5">
              <Text class="text-xs text-muted-foreground">QR ECC:</Text>
              {(["low", "medium", "quartile", "high"] as QrEccLevel[]).map((level) => (
                <PillButton
                  testID={`ecc-${level}`}
                  label={level.toUpperCase()}
                  active={qrEcc() === level}
                  onPress={() => {
                    qrEcc.set(level);
                    rebuildReceipt({ ecc: level });
                  }}
                />
              ))}
            </View>
            <View class="flex-row flex-wrap items-center gap-1.5">
              <Text class="text-xs text-muted-foreground">Dither:</Text>
              <PillButton
                testID="dither-fs"
                label="Floyd-Steinberg"
                active={ditherMode() === "floydSteinberg"}
                tone="good"
                onPress={() => {
                  ditherMode.set("floydSteinberg");
                  rebuildReceipt({ ditherMode: "floydSteinberg" });
                }}
              />
              <PillButton
                testID="dither-threshold"
                label="Threshold"
                active={ditherMode() === "threshold"}
                tone="warn"
                onPress={() => {
                  ditherMode.set("threshold");
                  rebuildReceipt({ ditherMode: "threshold" });
                }}
              />
            </View>
          </View>
        </SectionCard>

        <View class="flex-row flex-wrap gap-3">
          <View class="min-w-[280px] flex-1">
            <SectionCard
              title="Pure-Rust Raster QR Preview"
              subtitle={`Payload: ${qrPayload()}`}
              badge={`${qrBitmap().data.length} B`}
              badgeTone="good"
            >
              <MeterBar
                percent={qrStats.percent}
                tone="accent"
                label="Dark Module Coverage"
                valueLabel={`${qrStats.dark}/${qrStats.total} dots (${qrStats.percent.toFixed(1)}%)`}
              />
              <KeyValueRow
                label="Matrix Geometry"
                value={`${qrBitmap().width}×${qrBitmap().height} px · ${qrBitmap().bytesPerRow} B/row`}
              />
              <View class="rounded-lg border border-border bg-secondary/40 p-3">
                <Text class="text-[10px] font-mono text-foreground">{qrAscii()}</Text>
              </View>
            </SectionCard>
          </View>

          <View class="min-w-[280px] flex-1">
            <SectionCard
              title="Dithered Gradient Bitmap"
              subtitle={`24×10 RGBA gradient · ${ditherMode() === "floydSteinberg" ? "Floyd-Steinberg" : "Threshold"} @ 128`}
              badge={`${ditherBitmap().data.length} B`}
              badgeTone="accent"
            >
              <MeterBar
                percent={ditherStats.percent}
                tone="good"
                label="Thermal Ink Density"
                valueLabel={`${ditherStats.dark}/${ditherStats.total} dots (${ditherStats.percent.toFixed(1)}%)`}
              />
              <KeyValueRow
                label="Packed Layout"
                value={`${ditherBitmap().width}×${ditherBitmap().height} px · ${ditherBitmap().bytesPerRow} B/row`}
              />
              <View class="rounded-lg border border-border bg-secondary/40 p-3">
                <Text class="text-[10px] font-mono text-foreground">
                  {toBlockPreview(ditherAscii())}
                </Text>
              </View>
            </SectionCard>
          </View>
        </View>
      </View>
    );
  };

  const renderPrintersTab = () => {
    return (
      <View class="gap-4">
        <SectionCard
          title="Local Print Spooler"
          subtitle={`Active host backends: ${initialEngine.backends.join(", ")}`}
          badge={`${printers().length} queue(s)`}
          badgeTone={printers().length > 0 ? "good" : "neutral"}
        >
          <View class="flex-row flex-wrap items-center justify-between gap-2">
            <View class="flex-row flex-wrap gap-1.5">
              {initialEngine.backends.map((b) => (
                <Badge label={b} tone="accent" />
              ))}
            </View>
            <View
              role="button"
              onPress={refreshPrinters}
              class="rounded-lg bg-primary px-3.5 py-1.5"
            >
              <Text class="text-xs font-semibold text-primary-foreground">Refresh Queues</Text>
            </View>
          </View>

          {printers().length === 0 ? (
            <EmptyState message="No local printers reported (CUPS / WinSpool idle or headless host)." />
          ) : (
            printers().map((p) => (
              <View class="rounded-lg border border-border/60 bg-secondary/30 p-3 gap-1.5">
                <View class="flex-row flex-wrap items-center justify-between gap-2">
                  <Text class="text-xs font-semibold text-foreground">{p.name}</Text>
                  <View class="flex-row flex-wrap gap-1">
                    {p.isDefault ? <Badge label="Default" tone="good" /> : null}
                    <Badge label={p.state.toUpperCase()} tone={printerStateTone(p.state)} />
                    <Badge label={p.backend} tone="accent" />
                  </View>
                </View>
                <Text class="text-[11px] text-muted-foreground">
                  {`URI: ${p.uri ?? "N/A"} · Model: ${p.makeAndModel ?? "Generic"} · Accepting: ${p.isAcceptingJobs ? "yes" : "no"}`}
                </Text>
              </View>
            ))
          )}
        </SectionCard>

        <SectionCard
          title="IPP & TCP-9100 Transport Inspector"
          subtitle="Pure-Rust RFC 8010/8011 IPP HTTP/1.1 & JetDirect raw socket endpoints"
          badge="RFC 8010 / 9100"
          badgeTone="accent"
        >
          <View class="flex-row flex-wrap gap-3">
            <View class="min-w-[220px] flex-1 gap-1">
              <Text class="text-xs text-muted-foreground">IPP Endpoint URI</Text>
              <Input
                testID="ipp-uri-input"
                value={ippUri()}
                onChange={({ value }) => ippUri.set(value)}
                class="h-8 rounded-lg border border-border bg-background px-3 text-xs text-foreground"
              />
            </View>
            <View class="min-w-[160px] flex-1 gap-1">
              <Text class="text-xs text-muted-foreground">TCP 9100 Host</Text>
              <Input
                testID="tcp-host-input"
                value={tcpHost()}
                onChange={({ value }) => tcpHost.set(value)}
                class="h-8 rounded-lg border border-border bg-background px-3 text-xs text-foreground"
              />
            </View>
            <View class="w-24 gap-1">
              <Text class="text-xs text-muted-foreground">Port</Text>
              <Input
                testID="tcp-port-input"
                value={tcpPort()}
                onChange={({ value }) => tcpPort.set(value)}
                class="h-8 rounded-lg border border-border bg-background px-3 text-xs text-foreground"
              />
            </View>
          </View>
          <KeyValueRow label="IPP Target" value={ippUri()} />
          <KeyValueRow label="Raw Socket Target" value={`socket://${tcpHost()}:${tcpPort()}`} />
          <KeyValueRow
            label="Capability Guards"
            value="application (local/unix) · network.sockets/http (IPP/9100) · fs.read (printFile)"
          />
          <View class="flex-row flex-wrap gap-1.5 pt-1">
            {initialEngine.protocols.map((proto) => (
              <Badge label={proto} tone="neutral" />
            ))}
          </View>
        </SectionCard>
      </View>
    );
  };

  const renderContent = () => {
    switch (activeTab()) {
      case "receipt":
        return renderReceiptTab();
      case "label":
        return renderLabelTab();
      case "raster":
        return renderRasterTab();
      case "printers":
        return renderPrintersTab();
    }
  };

  const payloadBudgetPct = () => Math.min(100, (activePayloadBytes() / 2048) * 100);

  return (
    <View class="flex-1 bg-background">
      <View class="border-b border-border bg-card px-5 py-3.5 gap-3">
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="gap-0.5 flex-1 min-w-[200px]">
            <Text class="text-lg font-semibold text-foreground">Thermal Print Console</Text>
            <Text class="text-xs text-muted-foreground">{status()}</Text>
          </View>
          <View class="flex-row flex-wrap items-center gap-1.5">
            <Badge label={`${initialEngine.name} v${initialEngine.version}`} tone="accent" />
            <Badge label={initialEngine.pureRust ? "Pure Rust" : "Native"} tone="good" />
            <Badge label={`${platform.os}`} />
          </View>
        </View>

        <View class="flex-row flex-wrap gap-3">
          <KpiCard
            title="Active Protocol"
            value={activeProtocolName()}
            subtitle={`${initialEngine.protocols.length} protocol engines ready`}
            badge={activeTab().toUpperCase()}
            badgeTone="accent"
          />
          <KpiCard
            title="Payload Bytes"
            value={`${activePayloadBytes()} B`}
            subtitle={`ESC/POS ${receiptBytes().length}B · Label ${labelByteCount()}B`}
            badge={`${payloadBudgetPct().toFixed(0)}%`}
            badgeTone={payloadBudgetPct() >= 85 ? "warn" : "good"}
            meterPercent={payloadBudgetPct()}
          />
          <KpiCard
            title="QR Modules"
            value={`${qrBitmap().width}×${qrBitmap().height}`}
            subtitle={`ECC ${qrEcc().toUpperCase()} · ${qrBitmap().data.length}B packed`}
            badge="1-BIT"
            badgeTone="good"
          />
          <KpiCard
            title="Host Printers"
            value={`${printers().length} Queue(s)`}
            subtitle={initialEngine.backends.join(" · ")}
            badge={printers().some((p) => p.isDefault) ? "DEFAULT" : "SPOOLER"}
            badgeTone={printers().length > 0 ? "good" : "neutral"}
          />
        </View>
      </View>

      {isCompact() ? (
        <View class="flex-1">
          <View class="border-b border-border bg-card/60 px-4 py-2">
            <View class="flex-row flex-wrap gap-1.5">
              {tabs().map((tab) => (
                <NavItem
                  testID={tab.testID}
                  label={tab.label}
                  count={tab.count}
                  active={activeTab() === tab.id}
                  compact
                  onPress={() => activeTab.set(tab.id)}
                />
              ))}
            </View>
          </View>
          <Scroll class="flex-1">
            <View class="p-4">{renderContent()}</View>
          </Scroll>
        </View>
      ) : (
        <View class="flex-1 flex-row">
          <View class="w-56 border-r border-border bg-card/50 p-3 gap-1.5">
            <Text class="px-2 pb-1 text-[11px] font-semibold text-muted-foreground">WORKBENCH</Text>
            {tabs().map((tab) => (
              <NavItem
                testID={tab.testID}
                label={tab.label}
                count={tab.count}
                active={activeTab() === tab.id}
                compact={false}
                onPress={() => activeTab.set(tab.id)}
              />
            ))}
          </View>
          <Scroll class="flex-1">
            <View class="p-5">{renderContent()}</View>
          </Scroll>
        </View>
      )}
    </View>
  );
}

mount(() => (
  <Window id="main" title="Thermal Print Console" width={1040} height={720}>
    {App}
  </Window>
));
