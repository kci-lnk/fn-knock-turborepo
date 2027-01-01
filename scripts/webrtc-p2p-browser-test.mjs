// Run against the loopback fixture only. See docs/webrtc-p2p.md.
import { chromium } from "playwright";
import fs from "node:fs";
import crypto from "node:crypto";
import assert from "node:assert/strict";
import path from "node:path";
const cert = new crypto.X509Certificate(
  fs.readFileSync(path.join(process.env.FN_RTC_FIXTURE, "cert.pem")),
);
const pin = crypto
  .createHash("sha256")
  .update(cert.publicKey.export({ type: "spki", format: "der" }))
  .digest("base64");
const browser = await chromium.launch({
  args: ["--ignore-certificate-errors-spki-list=" + pin],
});
try {
  const benchmark = !!process.env.FN_RTC_BENCH;
  const degrade = !!process.env.FN_RTC_DEGRADE;
  const slow = !!process.env.FN_RTC_SLOW || degrade;
  const warm = !!process.env.FN_RTC_WARM;
  let runs = [null, 0];
  if (slow && !benchmark) runs = [0, 0.1, 0.6, 0.95, 0.99999];
  if (warm) runs = [0, 0];
  if (degrade) runs = [0];
  for (const [index, ratio] of runs.entries()) {
    const expectDirect = slow && ratio !== null;
    const ctx = await browser.newContext({ acceptDownloads: true });
    const page = await ctx.newPage();
    await page.addInitScript(() => {
      window.samples = [];
      const post = MessagePort.prototype.postMessage;
      MessagePort.prototype.postMessage = function (data, ...args) {
        if (data?.type === "passive") window.samples.push(data);
        return post.call(this, data, ...args);
      };
      const PC = window.RTCPeerConnection;
      window.RTCPeerConnection = class extends PC {
        createDataChannel(...args) {
          const c = super.createDataChannel(...args);
          window.dc = c;
          let due = 0;
          const send = c.send.bind(c);
          c.send = (message) => {
            if (typeof message === "string") {
              const { type, offset } = JSON.parse(message);
              if (type === "probe") window.probes = (window.probes || 0) + 1;
              if (type === "ready") {
                window.firstPivot ??= offset;
                window.pivot = offset;
              }
            }
            return send(message);
          };
          c.addEventListener("message", (event) => {
            const { data } = event;
            if (data instanceof ArrayBuffer) {
              window.receivedFrames = (window.receivedFrames || 0) + 1;
              if (new DataView(data).getUint8(1) === 2)
                window.probes = (window.probes || 0) + 1;
            }
            if (
              !(data instanceof ArrayBuffer) ||
              new DataView(data).getUint8(1) !== 1
            )
              return;
            // Deliver real payloads in order at ~640 KiB/s. The channel
            // remains open while the data path slows down.
            if (window.degrade) {
              event.stopImmediatePropagation();
              due = Math.max(performance.now(), due) + 25;
              setTimeout(
                () => c.onmessage?.({ data }),
                due - performance.now(),
              );
              return;
            }
            if (window.dropped) {
              event.stopImmediatePropagation();
              return;
            }
            if (
              window.cut &&
              data instanceof ArrayBuffer &&
              Number(new DataView(data).getBigUint64(8)) +
                data.byteLength -
                20 >=
                window.cut
            ) {
              event.stopImmediatePropagation();
              window.dropped = true;
              window.cut = 0;
              c.close();
            }
          });
          return c;
        }
      };
    });
    const stats = () =>
      page.evaluate(async () =>
        (await (await fetch("/stats")).text()).split(" ").map(Number),
      );
    const connection = () =>
      page.evaluate(
        async () => (await (await fetch("/stats?connections")).json())?.[0],
      );
    const failedOffer = ratio === null && !benchmark;
    if (failedOffer) {
      await page.route("**/__fnknock_p2p__/v1/offer", (route) =>
        route.fulfill({ status: 503, body: "offline" }),
      );
    }
    const refusal = failedOffer
      ? page.waitForResponse(
          (r) => r.url().endsWith("/v1/offer") && r.status() === 503,
        )
      : null;
    if (ratio === null && benchmark)
      await page.route("**/__fnknock_p2p__/v1/bootstrap.js", (route) =>
        route.fulfill({ contentType: "text/javascript", body: "" }),
      );
    const requests = [];
    ctx.on("request", (r) => requests.push(new URL(r.url()).pathname));
    await page.goto(
      (process.env.FN_RTC_FRP
        ? "https://localhost:39254"
        : "https://localhost:39255") + (warm ? "/?full&reset" : "/?reset"),
    );
    if (refusal) await refusal;
    if (ratio !== null) {
      await page.waitForFunction(
        () =>
          window.dc?.readyState === "open" &&
          navigator.serviceWorker.controller,
        null,
        { timeout: 16000 },
      );
      await page.waitForTimeout(100);
    }
    console.log(
      "disconnect at",
      ratio === null ? "HTTPS only" : ratio || "never",
    );
    console.log(
      "page",
      requests,
      await page.evaluate(() => window.samples.slice(-3)),
    );
    const expected = new Set([
      "/",
      "/video.css",
      "/video.js",
      "/video.min.js",
      "/favicon.ico",
      ...["bootstrap.js", "sw.js", "sessions", "offer", "renew", "close"].map(
        (s) => "/__fnknock_p2p__/v1/" + s,
      ),
    ]);
    for (const p of requests)
      assert(expected.has(p), "unexpected preload " + p);
    const library = warm ? "/video.js" : "/video.min.js";
    assert.equal(requests.filter((p) => p === library).length, 1);
    if (warm) {
      const samples = await page.evaluate(() => window.samples);
      assert(!samples.some((s) => s.recentBps));
      assert(samples.some((s) => s.bytes >= 1024 * 1024));
      assert(samples.some((s) => Number.isFinite(s.rtt)));
    }
    assert.equal(await page.evaluate(() => window.receivedFrames || 0), 0);
    const sessionStart = await stats();
    if (!benchmark && !degrade && !(warm && index === 1)) {
      const preVideo = await stats();
      await page.getByText("play", { exact: true }).first().click();
      await page.waitForFunction(
        () => document.querySelector("video").currentTime > 0.5,
        null,
        { timeout: 10000 },
      );
      if (expectDirect)
        await page.waitForFunction(() => window.pivot != null, null, {
          timeout: 8000,
        });
      if (warm && expectDirect)
        assert.equal(await page.evaluate(() => window.firstPivot), 0);
      await page.evaluate(
        () => (document.querySelector("video").currentTime = 34),
      );
      await page.waitForFunction(
        () => document.querySelector("video").currentTime > 34.2,
        null,
        { timeout: 10000 },
      );
      console.log("video seek", await stats());
      assert.equal((await stats())[1] > preVideo[1], expectDirect);
      await page.evaluate(() => videojs.getPlayer("player").dispose());
      await page.waitForTimeout(150);
    }
    const repetitions = benchmark && ratio !== null ? 2 : 1;
    for (let iteration = 0; iteration < repetitions; iteration++) {
      const before = await stats();
      await page.evaluate((d) => {
        window.degrade = d;
        window.pivot = null;
      }, degrade);

      await page.evaluate((r) => (window.cut = r * 64 * 1024 * 1024), ratio);
      const start = performance.now();
      const [download] = await Promise.all([
        page.waitForEvent("download", { timeout: 12000 }),
        page.locator("a[download]").click({ timeout: 3000 }),
      ]);
      assert.equal(download.suggestedFilename(), "test.bin");
      if (degrade) {
        await page.waitForTimeout(1300);
        const live = await connection();
        console.log("slow takeover", live);
        assert.equal(live?.state, "https");
        assert.equal(live?.reason, "slow");
        assert(live.direct_bytes > 0 && live.direct_bytes < 64 * 1024 * 1024);
      }
      const file = await download.path();
      console.log("download seconds", (performance.now() - start) / 1000);
      const hash = (data) =>
        crypto.createHash("sha256").update(data).digest("hex");
      const got = hash(fs.readFileSync(file));
      assert.equal(
        got,
        hash(Buffer.from("0123456789abcdef".repeat(4 * 1024 * 1024))),
      );
      const after = await stats();
      console.log("download", got, after);
      assert.equal(after[4] - before[4], 1);
      assert.equal(after[3] - before[3], ratio || degrade ? 1 : 0);
      if (degrade) {
        assert.equal(await page.evaluate(() => window.dc.readyState), "open");
        assert(after[2] > before[2]);
      }
      const pivot = await page.evaluate(() => window.pivot);
      const probes = await page.evaluate(() => window.probes || 0);
      console.log({ pivot, probes });
      assert.equal(probes, 0);
      if (ratio === 0 && !degrade) {
        const live = await connection();
        console.log("connection", live);
        assert.equal(live?.user, "Demo User");
        assert.equal(live.direct_bytes || 0, after[1] - sessionStart[1]);
        if (warm && index === 1 && slow) assert.equal(live.reason, "warm");
        if (benchmark && slow)
          assert.equal(live.reason, iteration ? "reuse" : "switch");
      }
      if (warm) assert.equal(pivot, expectDirect ? 0 : null);
      if (iteration > 0) {
        assert.equal(pivot, expectDirect ? 0 : null);
      } else if (expectDirect && (benchmark || degrade)) {
        if (!warm) assert(pivot > 0 && pivot < 64 * 1024 * 1024);
        assert.equal(
          after[1] - before[1] + after[2] - before[2] + pivot,
          64 * 1024 * 1024,
        );
      }
      assert.equal(after[1] > before[1], expectDirect);
      if (ratio) {
        assert(await page.evaluate(() => window.dropped));
        assert(after[2] > before[2]);
      }
    }
    await ctx.close();
  }
} finally {
  await browser.close();
}
