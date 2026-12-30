import { expect, open, test } from "nsh/test";

test("renders interactive thermal print console across receipt, label, raster, and printer tabs", async () => {
  const app = await open("./App.tsx", { platform: "linux", width: 1040, height: 720 });

  await app.waitFor("text:Thermal Print Console");
  expect(app.texts().some((line) => line.includes("libprint v0.1.0"))).toBe(true);
  expect(app.texts().some((line) => line === "Active Protocol")).toBe(true);
  expect(app.texts().some((line) => line === "Payload Bytes")).toBe(true);
  expect(app.texts().some((line) => line === "QR Modules")).toBe(true);
  expect(app.texts().some((line) => line === "Host Printers")).toBe(true);
  expect(app.texts().some((line) => line.startsWith("ESC/POS Stream:"))).toBe(true);
  expect(app.texts().some((line) => line.startsWith("1B 40"))).toBe(true);

  await app.type("id:store-input", "BISTRO 9100");
  await app.press("id:toggle-drawer");
  await app.waitUntil(
    () => app.texts().some((line) => line === "Drawer Kick: ON"),
    { timeout: 5000 },
  );
  await app.press("Encode Receipt");
  await app.waitUntil(
    () => app.texts().some((line) => line.startsWith("Encoded ESC/POS receipt:")),
    { timeout: 5000 },
  );

  await app.press("id:tab-label");
  await app.waitFor("text:Shipping Label Compiler");
  expect(app.texts().some((line) => line.includes("^XA"))).toBe(true);
  expect(app.texts().some((line) => line.includes("^GFA,"))).toBe(true);

  await app.press("id:btn-lang-tspl");
  await app.waitUntil(
    () => app.texts().some((line) => line.includes("SIZE 100.0 mm, 50.0 mm")),
    { timeout: 5000 },
  );
  expect(app.texts().some((line) => line.includes("BITMAP "))).toBe(true);
  expect(app.texts().some((line) => line.includes("PRINT 1,1"))).toBe(true);

  await app.press("id:tab-raster");
  await app.waitFor("text:QR & Bitmap Rasterizer Controls");
  expect(app.texts().some((line) => line.includes("###"))).toBe(true);
  await app.press("id:dither-threshold");
  await app.waitUntil(
    () => app.texts().some((line) => line.includes("Threshold @ 128")),
    { timeout: 5000 },
  );

  await app.press("id:tab-printers");
  await app.waitFor("text:Local Print Spooler");
  await app.waitFor("text:IPP & TCP-9100 Transport Inspector");
  await app.press("Refresh Queues");
  await app.waitUntil(
    () => app.texts().some((line) => line.startsWith("Discovered ")),
    { timeout: 5000 },
  );
});
