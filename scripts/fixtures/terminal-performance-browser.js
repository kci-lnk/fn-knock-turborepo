import { computed, createApp, h, nextTick, onMounted, ref } from "vue";
import { createFnKnockI18n } from "@fn-knock/i18n/vue/admin";
import "/src/assets/index.css";
import "vue-sonner/style.css";
import { Toaster } from "vue-sonner";
import TerminalFilesPanel from "/src/views/web-terminal/TerminalFilesPanel.vue";
import { useTerminalFiles } from "/src/views/web-terminal/useTerminalFiles.ts";
import { useTerminalEmulator } from "/src/views/web-terminal/useTerminalEmulator.ts";
import { useTerminalInputQueue } from "/src/views/web-terminal/useTerminalInputQueue.ts";
import { useTerminalAttachment } from "/src/views/web-terminal/useTerminalAttachment.ts";
import { TerminalAPI } from "/src/lib/api/terminal.ts";
import { TerminalFilesAPI } from "/src/lib/api/terminal-files.ts";
import { ensureGhostty } from "/src/views/web-terminal/terminal-runtime.ts";
import { bindTerminalRenderCache } from "/src/views/web-terminal/terminal-render-cache.ts";

createApp({
  setup() {
    const frame = ref(null),
      sent = [],
      samples = [];
    let sshTarget = null;
    let delayMs = 0,
      echo = false,
      cursor = 0,
      backend = false;
    const attachment = ref({ id: "probe", generation: 1 });
    const controller = useTerminalAttachment({
      getTerminalSize: () => emulator.getTerminalSize(),
      onOutput: (event) => {
        const start = performance.now();
        emulator.applyOutputEvent(event);
        samples.push({
          stage: "output",
          durationMs: performance.now() - start,
        });
      },
      onReset: () => emulator.clearTerminal(),
      onSessionState() {},
    });
    const files = useTerminalFiles(
      computed(() => {
        const current = controller.attachment.value;
        return current
          ? { ...current, targetId: sshTarget?.id ?? "local" }
          : null;
      }),
    );
    const queue = useTerminalInputQueue({
      activeAttachment: attachment,
      connectionState: ref("connected"),
      selectedSessionId: ref("probe"),
      onSendError: (error) => {
        throw error;
      },
      onUserInput: () => emulator.markInputActivity(),
      translate: (key) => key,
      sendInput: async (_id, data) => {
        const startedAt = performance.now();
        sent.push(atob(data));
        if (delayMs)
          await new Promise((resolve) => setTimeout(resolve, delayMs));
        if (backend) await controller.sendInput(data);
        else if (echo)
          write(
            new TextDecoder().decode(
              Uint8Array.from(atob(data), (c) => c.charCodeAt(0)),
            ),
          );
        samples.push({
          stage: "inputRequest",
          startedAt,
          durationMs: performance.now() - startedAt,
        });
      },
    });
    const emulator = useTerminalEmulator({
      applyFontSize() {},
      canAcceptInput: () => true,
      compactViewport: ref(false),
      persistFontSize() {},
      queueInput: queue.queueTerminalInput,
      queueRemoteResponse: queue.queueRemoteTerminalResponse,
      scheduleResize() {},
      terminalFontSize: ref(14),
      terminalFrameRef: frame,
      translate: (key) => key,
    });
    const write = (text) =>
      emulator.applyOutputEvent({
        type: "output",
        cursor: ++cursor,
        dataBase64: btoa(
          Array.from(new TextEncoder().encode(text), (byte) =>
            String.fromCharCode(byte),
          ).join(""),
        ),
        reset: false,
      });
    onMounted(async () => {
      await emulator.ensureTerminalReady();
      emulator.clearTerminal();
      window.terminalPerf = {
        emulator,
        queue,
        sent,
        samples,
        write,
        configure: (options) => {
          delayMs = options.delayMs ?? 0;
          echo = options.echo ?? false;
        },
        async startLocal() {
          const status = await TerminalAPI.getLocalStatus();
          await TerminalAPI.updateLocalStatus({
            enabled: true,
            revision: status.revision,
            acknowledgeRisk: true,
          });
          const session = await TerminalAPI.createLocalSession({
            ...emulator.getTerminalSize(),
          });
          backend = true;
          await controller.attach(session);
          attachment.value = controller.attachment.value;
          return session.id;
        },
        async startSsh({ host, port, username, secret }) {
          const trustedHostKey = await TerminalAPI.probeHostKey({ host, port });
          const draft = {
            host,
            port,
            username,
            authMethod: "privateKey",
            trustedHostKey,
          };
          const credential = { action: "replace", secret },
            passphrase = { action: "clear" };
          const tested = await TerminalAPI.testConnection({
            draft,
            credential,
            passphrase,
          });
          sshTarget = await TerminalAPI.createTarget({
            ...draft,
            credential,
            passphrase,
            name: "Performance fixture",
            verificationToken: tested.verificationToken,
          });
          const session = await TerminalAPI.createSession(
            sshTarget.id,
            emulator.getTerminalSize(),
          );
          backend = true;
          samples.length = 0;
          await controller.attach(session);
          attachment.value = controller.attachment.value;
        },
        async openFiles(path) {
          files.open.value = true;
          await nextTick();
          if (!(await files.load(path))) throw new Error("file listing failed");
        },
        closeFiles() {
          files.open.value = false;
        },
        async verifyFileOperations(directory) {
          const current = controller.attachment.value;
          const context = { ...current, targetId: sshTarget?.id ?? "local" };
          const signal = AbortSignal.timeout(15_000);
          const payload = new File(
            [new Uint8Array([0, 1, 13, 255])],
            "中文 report.bin",
          );
          const command = async (request) => {
            const result = await TerminalFilesAPI.command(
              context,
              request,
              signal,
            );
            if (result.items.some((item) => item.errorCode)) {
              throw new Error(JSON.stringify(result.items));
            }
          };
          const list = async (path) =>
            (await TerminalFilesAPI.list(context, path, signal)).entries;
          const names = (entries) =>
            entries.map(({ path, revision }) => ({ path, revision }));
          await command({
            action: "createDirectory",
            directory,
            name: "archive",
          });
          await TerminalFilesAPI.upload(
            context,
            directory,
            payload,
            payload.name,
            signal,
            () => {},
          );
          await TerminalFilesAPI.upload(
            context,
            directory,
            payload,
            "second.bin",
            signal,
            () => {},
          );
          const initial = await list(directory);
          const archive = initial.find(
            (entry) => entry.kind === "directory",
          ).path;
          const files = initial.filter(({ kind }) => kind === "file");
          const original = files.find(({ name }) => name === payload.name);
          const conflict = await TerminalFilesAPI.upload(
            context,
            directory,
            payload,
            payload.name,
            signal,
            () => {},
          ).then(
            () => "",
            (error) => error.response?.data?.errorCode,
          );
          const downloaded = await fetch(
            TerminalFilesAPI.downloadUrl(context, original.path),
            { signal },
          );
          if (!downloaded.ok) throw new Error(await downloaded.text());
          const bytes = Array.from(
            new Uint8Array(await downloaded.arrayBuffer()),
          );
          await command({
            action: "copy",
            directory: archive,
            sources: names(files),
          });
          const link = initial.find(({ kind }) => kind === "link");
          await command({
            action: "copy",
            directory: archive,
            sources: names([link]),
          });
          const copied = await list(archive);
          if (
            copied.length !== 3 ||
            !copied.some(({ kind }) => kind === "link")
          ) {
            throw new Error("both files and the symbolic link must be copied");
          }
          const folder = initial.find(({ kind }) => kind === "directory");
          const refreshedFolder = (await list(directory)).find(
            ({ path }) => path === folder.path,
          );
          await command({
            action: "rename",
            name: "moved",
            sources: names([refreshedFolder]),
          });
          const moved = (await list(directory)).find(
            ({ name }) => name === "moved",
          );
          await command({
            action: "createDirectory",
            directory: moved.path,
            name: "originals",
          });
          await command({
            action: "move",
            directory: `${moved.path}/originals`,
            sources: names(files),
          });
          if ((await list(directory)).some(({ kind }) => kind === "file")) {
            throw new Error("cut-and-paste must remove the source files");
          }
          await command({
            action: "delete",
            sources: names(await list(directory)),
          });
          return {
            bytes,
            disposition: downloaded.headers.get("content-disposition"),
            conflict,
            remaining: await list(directory),
          };
        },
        async stopBackend() {
          const id = controller.sessionId.value;
          queue.clearPendingInput();
          await controller.detach();
          if (id) await TerminalAPI.deleteSession(id);
          if (sshTarget) {
            await TerminalAPI.deleteTarget(sshTarget.id, sshTarget.revision);
            sshTarget = null;
          }
          backend = false;
        },
        readyForInput: () => controller.canInput.value,
        async benchmark() {
          const { Terminal, ghostty } = await ensureGhostty();
          const result = [];
          for (const [cols, rows] of [
            [120, 32],
            [200, 60],
            [300, 100],
          ]) {
            const mount = document.createElement("div");
            document.body.append(mount);
            const term = new Terminal({
              ghostty,
              cols,
              rows,
              fontSize: 14,
              cursorBlink: true,
              fontFamily:
                '"SFMono-Regular", "SF Mono", ui-monospace, Menlo, Monaco, Consolas, monospace',
            });
            term.open(mount);
            const renderer = term.renderer,
              wasm = term.wasmTerm;
            const original = wasm.getViewport;
            let reads = 0;
            wasm.getViewport = function () {
              reads++;
              return original.call(wasm);
            };
            const screen =
              "\x1b[?1049h\x1b[H\x1b[2J" +
              Array.from(
                { length: rows },
                (_, y) =>
                  `\x1b[${y + 1};1H${"text syntax 1234 ".repeat(30).slice(0, cols - 1)}`,
              ).join("");
            const stats = { cols, rows };
            for (const mode of ["baseline", "cached"]) {
              const unbind =
                mode === "cached" ? bindTerminalRenderCache(term) : () => {};
              const times = [];
              for (let i = 0; i < 60; i++) {
                term.write(screen);
                reads = 0;
                const start = performance.now();
                renderer.render(wasm, false, 0, term, 0);
                if (i >= 15) times.push(performance.now() - start);
              }
              times.sort((a, b) => a - b);
              stats[mode] = {
                p50Ms: times[Math.floor(times.length / 2)],
                p95Ms: times[Math.floor(times.length * 0.95)],
                viewportReads: reads,
              };
              unbind();
            }
            term.dispose();
            mount.remove();
            result.push(stats);
          }
          emulator.focusTerminal();
          return result;
        },
      };
    });
    return () =>
      h(
        "div",
        { ref: frame, style: "position:relative;width:1100px;height:600px" },
        [
          h("div", {
            id: "terminal",
            ref: emulator.terminalMountRef,
            style: "width:100%;height:100%",
          }),
          h(Toaster, { position: "bottom-center" }),
          files.open.value
            ? h(
                "div",
                {
                  class:
                    "@container/files fixed inset-y-0 left-0 z-10 w-[min(100vw,30rem)]",
                },
                [
                  h(TerminalFilesPanel, {
                    controller: files,
                    target: "File fixture",
                    identity: "Loopback",
                  }),
                ],
              )
            : null,
        ],
      );
  },
})
  .use(await createFnKnockI18n({ defaultLocale: "en" }))
  .mount("#app");
