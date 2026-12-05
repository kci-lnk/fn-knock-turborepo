// Real Ghostty/Canvas tests; no backend credentials needed for the default run.
// TERMINAL_TEST_BROWSER=chromium|firefox|webkit
// TERMINAL_TEST_RUNTIME=1 additionally starts an isolated macOS/Linux PTY backend.
// TERMINAL_TEST_SSH=1 also exercises a temporary loopback sshd (Unix, ssh-keygen required).
// TERMINAL_TEST_FILES=1 verifies file operations on the selected runtime backends.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import {
  mkdir,
  mkdtemp,
  readFile,
  realpath,
  rm,
  symlink,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createRequire } from "node:module";
import { fileURLToPath, pathToFileURL } from "node:url";
import { chromium, firefox, webkit } from "playwright";

const require = createRequire(
  new URL("../apps/server-admin-view/package.json", import.meta.url),
);
const { createServer } = await import(
  pathToFileURL(require.resolve("vite")).href
);
const fixture = await readFile(
  new URL("./fixtures/terminal-performance-browser.js", import.meta.url),
  "utf8",
);
async function verifyFilesPanel(page, directory, previousOutputMarker) {
  const archiveDirectory = await mkdtemp(
    join(tmpdir(), "terminal-zip-download-"),
  );
  const viewport = page.viewportSize();
  let fullSize;
  try {
    await mkdir(join(directory, "logs", "empty"), { recursive: true });
    await writeFile(join(directory, "logs", "event.txt"), "event");
    await writeFile(join(directory, "report.txt"), "report");
    await writeFile(join(directory, "notes.txt"), "n");

    fullSize = await page.evaluate(async (path) => {
      const { emulator, openFiles } = window.terminalPerf;
      const size = emulator.getTerminalSize();
      await openFiles(path);
      // Match the file panel's effect on the terminal width.
      emulator.getTerminal().resize(Math.floor(size.cols * 0.65), size.rows);
      return size;
    }, directory);
    assert.equal(
      await page.evaluate(
        (marker) =>
          window.terminalPerf.emulator.getTerminalText().includes(marker),
        previousOutputMarker,
      ),
      false,
      "opening the file panel after switching sessions must not show old output",
    );
    const panel = page.getByRole("region", { name: "Files" });
    const row = (name) => panel.getByRole("row").filter({ hasText: name });
    const menuItem = (name) =>
      page.getByRole("menuitem", { name, exact: true });
    const parentRow = row("..");
    const parentEntry = parentRow.getByRole("button", {
      name: "Go to parent directory",
    });
    const toggle = panel.getByRole("checkbox", { name: "Multi-select" });
    const tableCheckboxes = panel.getByRole("table").getByRole("checkbox");
    const assertNameAlignment = async (names) => {
      const starts = await Promise.all(
        names.map(async (name) => {
          const box = await panel
            .getByText(name, { exact: true })
            .boundingBox();
          assert.ok(box, name);
          return box.x;
        }),
      );
      for (const start of starts)
        assert.ok(Math.abs(start - starts[0]) < 1, starts);
    };

    await parentEntry.waitFor();
    await assertNameAlignment(["..", "logs", "report.txt"]);
    await panel.getByText("Multi-select", { exact: true }).click();
    assert.equal(await tableCheckboxes.count(), 4);
    assert.equal(await parentRow.getByRole("checkbox").count(), 0);
    assert.equal(await parentRow.getByRole("button").count(), 1);
    await panel.getByRole("checkbox", { name: "Select all entries" }).click();
    await panel.getByText("Selected 3").waitFor();
    await row("notes.txt").getByRole("checkbox").click();
    await panel.getByText("Selected 2").waitFor();
    await panel.getByRole("button", { name: "Clear selection" }).click();
    await panel.getByText(/Selected \d/).waitFor({ state: "hidden" });
    assert.equal(await toggle.getAttribute("aria-checked"), "true");
    assert.equal(await tableCheckboxes.count(), 4);
    await toggle.click();
    assert.equal(await tableCheckboxes.count(), 0);
    assert.equal(await panel.getByText(/Selected \d/).count(), 0);

    await panel.getByRole("button", { name: "Size", exact: true }).click();
    assert.equal(
      await panel
        .getByRole("columnheader", { name: "Size" })
        .getAttribute("aria-sort"),
      "ascending",
    );
    assert.match(await panel.getByRole("row").nth(1).innerText(), /\.\./);
    assert.match(await panel.getByRole("row").nth(2).innerText(), /logs/);
    assert.match(await panel.getByRole("row").nth(3).innerText(), /notes/);
    await panel.getByRole("button", { name: "Size", exact: true }).click();
    assert.match(await panel.getByRole("row").nth(3).innerText(), /report/);

    const meta = process.platform === "darwin" ? "Meta" : "Control";
    await row("report.txt")
      .getByText("report.txt", { exact: true })
      .click({ modifiers: [meta] });
    await row("logs")
      .getByRole("button", { name: "logs", exact: true })
      .click({ modifiers: [meta] });
    assert.equal(await tableCheckboxes.count(), 0);
    if (page.context().browser()?.browserType().name() === "chromium") {
      await page
        .context()
        .grantPermissions(["clipboard-read", "clipboard-write"], {
          origin: new URL(page.url()).origin,
        });
      const absoluteDirectory = await realpath(directory);
      await row("notes.txt").click({ button: "right" });
      const copyPath = menuItem("Copy path");
      assert.equal(await copyPath.locator("svg").count(), 1);
      await copyPath.click();
      await page.waitForFunction(
        async (expected) => (await navigator.clipboard.readText()) === expected,
        join(absoluteDirectory, "notes.txt"),
      );

      await row("logs").click({ button: "right" });
      await menuItem("Copy paths (2 items)").click();
      await page.waitForFunction(
        async (expected) => {
          const copied = (await navigator.clipboard.readText())
            .split("\n")
            .sort();
          return (
            copied.length === expected.length &&
            copied.every((path, index) => path === expected[index])
          );
        },
        ["logs", "report.txt"].map((name) => join(absoluteDirectory, name)),
      );
      assert.equal(
        await panel.getByRole("button", { name: "Paste", exact: true }).count(),
        0,
      );
    }
    await row("notes.txt").click({ button: "right" });
    await menuItem("Rename").click();
    const rename = panel.getByRole("textbox", { name: "Rename" });
    await rename.waitFor();
    assert.equal(
      await rename.evaluate((field) => document.activeElement === field),
      true,
    );
    await rename.fill("report.txt");
    await rename.press("Enter");
    await panel.getByText(/name conflicts/).waitFor();
    await rename.press("Escape");
    await row("notes.txt")
      .getByRole("button", { name: /actions/i })
      .click();
    await menuItem("Rename").click();
    await rename.fill("memo.txt");
    await rename.press("Enter");
    await row("memo.txt").waitFor();
    await page.getByText("Completed 1 item(s)", { exact: true }).waitFor();
    await panel.getByText("Selected 2").waitFor();

    await row("logs").click({ button: "right" });
    const download = page.waitForEvent("download");
    await menuItem("Archive and download 2 items").click();
    const file = join(archiveDirectory, "files.zip");
    await (await download).saveAs(file);
    const entries = execFileSync("unzip", ["-Z", "-1", file], {
      encoding: "utf8",
    })
      .trim()
      .split("\n");
    assert.deepEqual(entries.sort(), [
      "logs/",
      "logs/empty/",
      "logs/event.txt",
      "report.txt",
    ]);
    assert.equal(
      execFileSync("unzip", ["-p", file, "logs/event.txt"], {
        encoding: "utf8",
      }),
      "event",
    );

    await rm(join(directory, "report.txt"));
    await panel
      .getByRole("button", { name: "Download archive", exact: true })
      .click();
    const failure = panel
      .getByRole("status")
      .filter({ hasText: /no longer exists/i });
    await failure.getByText(/report\.txt$/).waitFor();
    await panel.getByText("Selected 2").waitFor();

    await page.setViewportSize({ width: 375, height: 700 });
    await panel.getByRole("button", { name: "Sort files" }).click();
    await page.getByRole("menuitem", { name: "Modified", exact: true }).click();
    await toggle.click();
    assert.ok((await tableCheckboxes.count()) > 0);
    await assertNameAlignment(["..", "logs", "memo.txt"]);
    await toggle.click();
    assert.equal(await tableCheckboxes.count(), 0);
    assert.equal(await panel.getByText(/Selected \d/).count(), 0);

    await panel.getByRole("button", { name: /^Edit path/ }).click();
    const path = panel.getByRole("textbox", { name: "Path", exact: true });
    assert.equal(
      await path.evaluate((field) => document.activeElement === field),
      true,
    );
    await path.fill(join(directory, "logs"));
    await path.press("Enter");
    await row("event.txt").waitFor();
    await parentEntry.click();
    await row("logs").waitFor();
    await row("logs")
      .getByRole("button", { name: "logs", exact: true })
      .click();
    await row("event.txt").waitFor();
    await panel.getByRole("button", { name: /^Edit path/ }).click();
    await path.fill(directory);
    await panel.getByRole("button", { name: "Go", exact: true }).click();
    await row("logs").waitFor();
    await row("memo.txt").click({ button: "right" });
    await menuItem("Copy").click();
    await panel.getByText("Ready to paste: 1").waitFor();
    await row("logs")
      .getByRole("button", { name: "logs", exact: true })
      .click();
    const completed = page.getByText("Completed 1 item(s)", { exact: true });
    await completed.waitFor({ state: "hidden" });
    const pasteButton = panel.getByRole("button", {
      name: "Paste",
      exact: true,
    });
    await pasteButton.click();
    await completed.waitFor();
    await row("memo.txt").waitFor();
    await pasteButton.waitFor({ state: "hidden" });
    assert.equal(await panel.getByText("Ready to paste: 1").count(), 0);
    await completed.waitFor({ state: "hidden" });
    const dialog = page.getByRole("dialog");
    await panel
      .getByRole("button", { name: "New folder", exact: true })
      .click();
    await dialog.getByRole("textbox", { name: "Name" }).fill("new-folder");
    await dialog.getByRole("button", { name: "Save", exact: true }).click();
    await completed.waitFor();
    await row("new-folder").waitFor();
    await completed.waitFor({ state: "hidden" });

    await row("new-folder").click({ button: "right" });
    await menuItem("Delete").click();
    await dialog.getByRole("button", { name: "Delete", exact: true }).click();
    await completed.waitFor();
    await row("new-folder").waitFor({ state: "hidden" });
    const longDirectory = join(directory, "scroll-fixture");
    const middleDirectory = join(longDirectory, "folder-18");
    await mkdir(middleDirectory, { recursive: true });
    await Promise.all(
      Array.from({ length: 36 }, async (_, index) => {
        const suffix = String(index).padStart(2, "0");
        await mkdir(join(longDirectory, "folder-" + suffix), {
          recursive: true,
        });
        await writeFile(join(middleDirectory, "item-" + suffix), "item");
      }),
    );
    await page.setViewportSize(viewport);
    await panel.getByRole("button", { name: "Name", exact: true }).click();
    await panel.getByRole("button", { name: /^Edit path/ }).click();
    await path.fill(longDirectory);
    await path.press("Enter");

    const scroll = panel.locator('[data-slot="terminal-files-scroll"]');
    const offset = () => scroll.evaluate((element) => element.scrollTop);
    const middleFolder = panel.getByRole("button", {
      name: "folder-18",
      exact: true,
    });
    await middleFolder.evaluate((element) =>
      element.scrollIntoView({ block: "center" }),
    );
    const parentOffset = await offset();
    assert.ok(parentOffset > 0);
    await middleFolder.click();
    await row("item-00").waitFor();
    assert.equal(await offset(), 0);

    await row("item-18").evaluate((element) =>
      element.scrollIntoView({ block: "center" }),
    );
    const childOffset = await offset();
    assert.ok(childOffset > 0);
    await panel
      .getByRole("button", { name: "Go to parent directory", exact: true })
      .first()
      .click();
    await middleFolder.waitFor();
    assert.equal(await offset(), parentOffset);
    await middleFolder.click();
    await row("item-00").waitFor();
    assert.equal(await offset(), childOffset);

    await parentEntry.click();
    await middleFolder.waitFor();
    assert.equal(await offset(), parentOffset);
    await panel.getByRole("button", { name: /^Edit path/ }).click();
    await path.fill("/");
    await path.press("Enter");
    await panel
      .getByRole("button", { name: "Edit path /", exact: true })
      .waitFor();
    assert.equal(await parentRow.count(), 0);
  } finally {
    await page.evaluate((size) => {
      const { emulator, closeFiles } = window.terminalPerf;
      closeFiles();
      if (size) emulator.getTerminal().resize(size.cols, size.rows);
    }, fullSize);
    await page.setViewportSize(viewport);
    await rm(archiveDirectory, { recursive: true, force: true });
  }
}

let runtime, browser, server, ssh;
try {
  if (
    process.env.TERMINAL_TEST_RUNTIME === "1" ||
    process.env.TERMINAL_TEST_SSH === "1"
  ) {
    const { startRuntime } = await import("./runtime-test-harness.mjs");
    runtime = await startRuntime({
      serverBinary:
        process.env.FN_KNOCK_RUNTIME_SERVER_BIN ??
        "apps/server-admin-rs/target/runtime-test/server-admin-rs",
      gatewayBinary: process.env.FN_KNOCK_RUNTIME_GATEWAY_BIN,
      runtimeTarget: process.platform === "darwin" ? "macos" : "linux",
      protectedAdmin: true,
      collectMetrics: false,
      tempPrefix: "terminal-perf-",
    });
  }
  server = await createServer({
    root: fileURLToPath(new URL("../apps/server-admin-view/", import.meta.url)),
    logLevel: "error",
    server: {
      host: "127.0.0.1",
      port: 0,
      ...(runtime ? { proxy: { "/api": runtime.adminUrl } } : {}),
    },
    plugins: [
      {
        name: "terminal-performance-fixture",
        configureServer(dev) {
          dev.middlewares.use(async (request, response, next) => {
            if (request.url !== "/__terminal-performance.html") return next();
            response.setHeader("Content-Type", "text/html");
            response.end(
              await dev.transformIndexHtml(
                request.url,
                '<html><body><div id="app"></div><script type="module" src="/__terminal-performance.js"></script></body></html>',
              ),
            );
          });
        },
        resolveId(id) {
          if (id === "/__terminal-performance.js") return "\0terminal-perf";
        },
        load(id) {
          if (id === "\0terminal-perf") return fixture;
        },
      },
    ],
  });
  await server.listen();
  const browserName = process.env.TERMINAL_TEST_BROWSER ?? "chromium";
  browser = await { chromium, firefox, webkit }[browserName].launch({
    headless: true,
  });
  const page = await browser.newPage({
    viewport: { width: 1800, height: 1100 },
    deviceScaleFactor: 2,
  });
  const errors = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await page.goto(`${server.resolvedUrls.local[0]}__terminal-performance.html`);
  await page.waitForFunction(() => window.terminalPerf);

  // Observe the real blink phase and actual canvas cursor paints. Private fields
  // are used only by this test, never by the production adapter.
  const cursor = await page.evaluate(async () => {
    const t = window.terminalPerf,
      term = t.emulator.getTerminal(),
      r = term.renderer;
    t.emulator.resetInputActivity();
    await new Promise((resolve, reject) => {
      const deadline = performance.now() + 5000;
      const check = () => {
        if (!r.cursorVisible) return resolve();
        if (performance.now() >= deadline)
          return reject(
            new Error("cursor never entered its hidden blink phase"),
          );
        setTimeout(check, 2);
      };
      check();
    });
    const original = r.renderCursor;
    let paintedAt = null;
    r.renderCursor = function (...args) {
      paintedAt ??= performance.now();
      return original.apply(this, args);
    };
    t.configure({ echo: true });
    const start = performance.now();
    term.element.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "x",
        code: "KeyX",
        keyCode: 88,
        bubbles: true,
        cancelable: true,
      }),
    );
    const immediatelyVisible = r.cursorVisible;
    await t.queue.flushPendingInput();
    await new Promise(requestAnimationFrame);
    const result = {
      immediatelyVisible,
      painted: paintedAt !== null,
      paintDelayMs: paintedAt === null ? null : paintedAt - start,
    };
    r.renderCursor = original;
    t.configure({});
    return result;
  });
  assert.equal(cursor.immediatelyVisible, true);
  assert.equal(cursor.painted, true);
  console.log(JSON.stringify({ browser: browserName, cursor }));

  // All input sources use the same activity hook, including IME and toolbar/paste.
  await page.evaluate(async () => {
    const t = window.terminalPerf,
      term = t.emulator.getTerminal(),
      input = term.textarea;
    t.sent.length = 0;
    input.dispatchEvent(
      new CompositionEvent("compositionstart", { bubbles: true }),
    );
    input.value = "中文";
    input.dispatchEvent(
      new CompositionEvent("compositionend", { data: "中文", bubbles: true }),
    );
    input.value = "中文";
    input.dispatchEvent(
      new InputEvent("input", {
        data: "中文",
        inputType: "insertText",
        bubbles: true,
      }),
    );
    t.queue.queueTerminalInput("\x1b[D", { immediate: true });
    await t.queue.sendTerminalPayloadNow("paste");
    t.write("\x1b[?25l");
  });
  const inputResult = await page.evaluate(() => {
    const t = window.terminalPerf,
      term = t.emulator.getTerminal();
    return {
      input: new TextDecoder().decode(
        Uint8Array.from(t.sent.join(""), (c) => c.charCodeAt(0)),
      ),
      blink: term.options.cursorBlink,
      visible: Boolean(term.wasmTerm.getCursor().visible),
    };
  });
  assert.equal(inputResult.input, "中文\x1b[Dpaste");
  assert.equal(inputResult.blink, false);
  assert.equal(inputResult.visible, false);
  await page.waitForFunction(
    () => window.terminalPerf.emulator.getTerminal().options.cursorBlink,
  );
  await page.evaluate(() => window.terminalPerf.write("\x1b[?25h"));

  // A hidden cursor must disappear from the canvas, not just from WASM state.
  assert.equal(
    await page.evaluate(() => {
      const t = window.terminalPerf,
        term = t.emulator.getTerminal(),
        renderer = term.renderer;
      t.emulator.clearTerminal();
      t.queue.queueTerminalInput("x");
      renderer.render(term.wasmTerm, true, 0, term, 0);
      t.write("\x1b[?25l");
      renderer.render(term.wasmTerm, false, 0, term, 0);
      const canvas = term.element.querySelector("canvas");
      const context = canvas.getContext("2d");
      const pixels = () =>
        Array.from(context.getImageData(0, 0, 10, 10).data).join(",");
      const hidden = pixels();
      renderer.render(term.wasmTerm, true, 0, term, 0);
      return hidden === pixels();
    }),
    true,
    "hiding the cursor during input must erase its painted pixels",
  );

  // Single render scopes are invalidated on screen changes, resize and reset;
  // compare actual cells, not just read counts.
  assert.deepEqual(
    await page.evaluate(() => {
      const t = window.terminalPerf,
        term = t.emulator.getTerminal();
      t.emulator.clearTerminal();
      t.write("MAIN 中文\r\nline two");
      term.select(0, 0, 4);
      const selected = term.getSelection();
      term.clearSelection();
      t.write("\x1b[?1049h\x1b[HEDIT");
      term.resize(100, 30);
      term.renderer.render(term.wasmTerm, true, 0, term, 0);
      const alt = term.wasmTerm
        .getLine(0)
        .slice(0, 4)
        .map((c) => String.fromCodePoint(c.codepoint))
        .join("");
      t.write("\x1b[?1049l");
      term.options.fontSize = 16;
      const main = t.emulator.getTerminalText();
      t.write(
        "\r\n" +
          Array.from({ length: 100 }, (_, i) => `history ${i}\r\n`).join(""),
      );
      term.scrollLines(-10);
      term.renderer.render(term.wasmTerm, false, term.viewportY, term, 0);
      term.scrollToBottom();
      t.emulator.clearTerminal();
      t.write("RESET");
      term.renderer.render(term.wasmTerm, true, 0, term, 0);
      return {
        selected,
        alt,
        main: main.includes("MAIN 中文"),
        reset: t.emulator.getTerminalText().trim(),
      };
    }),
    { selected: "MAIN", alt: "EDIT", main: true, reset: "RESET" },
  );

  // A file panel narrows the terminal after a target switch. Resize must
  // not bring the previous session's wrapped rows or history back on screen.
  const resizedAfterReset = await page.evaluate(() => {
    const { emulator, write } = window.terminalPerf;
    const term = emulator.getTerminal();
    const { cols, rows } = term;
    const previousOutput = Array.from(
      { length: 100 },
      (_, index) => "PREVIOUS_SESSION_" + index + " " + "ghost ".repeat(30),
    ).join("\r\n");
    const results = ["main", "active-alternate", "inactive-alternate"].map(
      (screen) => {
        term.resize(140, 34);
        emulator.clearTerminal();
        write(previousOutput);
        if (screen !== "main") {
          write("\x1b[?47h\x1b[H" + previousOutput);
          if (screen === "inactive-alternate") write("\x1b[?47l");
        }
        emulator.clearTerminal();
        write("CURRENT_SESSION");
        const isCurrentScreen = () =>
          emulator.getTerminalText().trim() === "CURRENT_SESSION";
        const before = isCurrentScreen();
        term.resize(82, 34);
        const narrowed = isCurrentScreen();
        term.resize(140, 34);
        const widened = isCurrentScreen();
        write("\x1b[?47h");
        term.resize(82, 34);
        const alternateEmpty = emulator.getTerminalText().trim() === "";
        write("\x1b[?47l");
        return { screen, before, narrowed, widened, alternateEmpty };
      },
    );
    term.resize(cols, rows);
    emulator.clearTerminal();
    return results;
  });
  for (const {
    screen,
    before,
    narrowed,
    widened,
    alternateEmpty,
  } of resizedAfterReset) {
    assert.ok(before, screen + ": reset before resizing");
    assert.ok(narrowed, screen + ": after narrowing");
    assert.ok(widened, screen + ": after widening");
    assert.ok(
      alternateEmpty,
      screen + ": opening the new session's alternate screen",
    );
  }

  if (!runtime) {
    const measurements = await page.evaluate(() =>
      window.terminalPerf.benchmark(),
    );
    for (const result of measurements)
      assert.equal(result.cached.viewportReads, 1);
    console.log(JSON.stringify({ browser: browserName, measurements }));
    // Timing is an explicit acceptance mode so unrelated CI host contention does
    // not make correctness tests flaky. Always print raw before/after samples.
    if (process.env.TERMINAL_TEST_PERF_GATE === "1") {
      const medium = measurements.find((item) => item.cols === 200);
      assert.ok(
        medium.cached.p50Ms <= medium.baseline.p50Ms * 0.7,
        "200x60 median must improve by at least 30%",
      );
    }
  }
  if (runtime) {
    await page.evaluate(async () => {
      for (const route of ["password", "login"]) {
        const response = await fetch(`/api/admin/panel/${route}`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            password: "terminal-test-password-123",
            rememberMe: false,
          }),
        });
        if (!response.ok) throw new Error(await response.text());
      }
    });
    if (process.env.TERMINAL_TEST_SSH === "1") {
      const { startTerminalTestSshd } =
        await import("./fixtures/terminal-test-sshd.mjs");
      ssh = await startTerminalTestSshd();
    }
    for (const transport of ssh ? ["local", "ssh"] : ["local"]) {
      const previousOutputMarker = "PREVIOUS_TARGET_OUTPUT";
      if (process.env.TERMINAL_TEST_FILES === "1") {
        await page.evaluate((marker) => {
          window.terminalPerf.write(
            Array.from({ length: 100 }, () => marker.repeat(10)).join("\r\n"),
          );
        }, previousOutputMarker);
      }
      if (transport === "local")
        await page.evaluate(() => window.terminalPerf.startLocal());
      else
        await page.evaluate(
          (connection) => window.terminalPerf.startSsh(connection),
          ssh.connection,
        );
      await page.waitForFunction(() => window.terminalPerf.readyForInput());
      if (process.env.TERMINAL_TEST_FILES === "1") {
        const directory = await mkdtemp(
          join(tmpdir(), "fn-knock-terminal-files-"),
        );
        try {
          await symlink("missing-target", join(directory, "dangling-link"));
          const result = await page.evaluate(
            (path) => window.terminalPerf.verifyFileOperations(path),
            directory,
          );
          assert.deepEqual(result.bytes, [0, 1, 13, 255]);
          assert.match(result.disposition, /filename\*=UTF-8''/);
          assert.equal(result.conflict, "conflict");
          assert.deepEqual(result.remaining, []);
          await verifyFilesPanel(page, directory, previousOutputMarker);
          console.log(`[terminal files] ${transport} passed`);
        } finally {
          await rm(directory, { recursive: true, force: true });
        }
      }
      // Both editors operate on unnamed buffers in an isolated runtime; no user files.
      await page.evaluate(() =>
        window.terminalPerf.queue.sendTerminalPayloadNow(
          "env TERM=xterm-256color vim -Nu NONE -n -i NONE\r",
        ),
      );
      await page.waitForFunction(() =>
        window.terminalPerf.emulator.getTerminal().wasmTerm.isAlternateScreen(),
      );
      await page.evaluate(() =>
        window.terminalPerf.queue.sendTerminalPayloadNow(
          "i" + "X".repeat(100) + "VIM-INPUT-中文Z\x7f\x1b",
        ),
      );
      await page.waitForFunction(() =>
        window.terminalPerf.emulator
          .getTerminalText()
          .includes("VIM-INPUT-中文"),
      );
      await page.evaluate(() =>
        window.terminalPerf.queue.sendTerminalPayloadNow("0"),
      );
      await page.waitForFunction(
        () =>
          window.terminalPerf.emulator.getTerminal().wasmTerm.getCursor().x ===
          0,
      );
      const pressure = await page.evaluate(async () => {
        const t = window.terminalPerf;
        t.configure({ delayMs: 80 });
        t.samples.length = 0;
        let lastKeyAt = 0;
        await new Promise((resolve) => {
          for (let i = 0; i < 60; i++)
            setTimeout(
              () => {
                lastKeyAt = performance.now();
                t.emulator.getTerminal().element.dispatchEvent(
                  new KeyboardEvent("keydown", {
                    key: "ArrowRight",
                    code: "ArrowRight",
                    keyCode: 39,
                    bubbles: true,
                    cancelable: true,
                  }),
                );
                if (i === 59) resolve();
              },
              (i * 1000) / 30,
            );
        });
        await t.queue.flushPendingInput();
        const result = {
          keys: 60,
          delayMs: 80,
          requests: t.samples.filter((s) => s.stage === "inputRequest").length,
          drainAfterLastKeyMs: performance.now() - lastKeyAt,
        };
        t.configure({});
        return result;
      });
      await page.waitForFunction(
        () =>
          window.terminalPerf.emulator.getTerminal().wasmTerm.getCursor().x ===
          60,
      );
      assert.ok(
        pressure.requests < 35,
        "repeat keys must coalesce while requests are pending",
      );
      assert.ok(
        pressure.drainAfterLastKeyMs < 500,
        "input must not build a seconds-long backlog",
      );
      console.log(
        JSON.stringify({ browser: browserName, transport, pressure }),
      );
      await page.evaluate(() =>
        window.terminalPerf.queue.sendTerminalPayloadNow(":q!\r"),
      );
      await page.waitForFunction(
        () =>
          !window.terminalPerf.emulator
            .getTerminal()
            .wasmTerm.isAlternateScreen(),
      );
      await page.evaluate(() =>
        window.terminalPerf.queue.sendTerminalPayloadNow(
          "env TERM=xterm-256color nano\r",
        ),
      );
      await page.waitForFunction(() =>
        window.terminalPerf.emulator.getTerminalText().includes("Write"),
      );
      await page.evaluate(() =>
        window.terminalPerf.queue.sendTerminalPayloadNow("NANO-INPUT-中文"),
      );
      await page.waitForFunction(() =>
        window.terminalPerf.emulator
          .getTerminalText()
          .includes("NANO-INPUT-中文"),
      );
      await page.evaluate(() =>
        window.terminalPerf.queue.sendTerminalPayloadNow("\x18n"),
      );
      console.log(
        JSON.stringify({
          browser: browserName,
          transport,
          editors: "vim/nano passed",
          samples: await page.evaluate(() =>
            window.terminalPerf.samples.slice(-12),
          ),
        }),
      );
      await page.evaluate(() => window.terminalPerf.stopBackend());
    }
  }
  await page.evaluate(() => window.terminalPerf.emulator.dispose());
  assert.deepEqual(errors, []);
} finally {
  await browser?.close();
  await server?.close();
  await runtime?.stop();
  await ssh?.stop();
}
