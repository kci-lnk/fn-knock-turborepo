import { flushPromises } from "@vue/test-utils";
import { effectScope, ref } from "vue";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { TerminalFileEntry } from "@/lib/api/terminal-files";
import { useTerminalFiles } from "@/views/web-terminal/useTerminalFiles";

const filesApi = vi.hoisted(() => ({
  list: vi.fn(),
  command: vi.fn(),
  upload: vi.fn(),
  downloadUrl: vi.fn(),
}));
vi.mock("@/lib/api/terminal-files", () => ({ TerminalFilesAPI: filesApi }));
const toast = vi.hoisted(() => ({
  success: vi.fn(),
  warning: vi.fn(),
  error: vi.fn(),
}));
vi.mock("vue-sonner", () => ({ toast }));
vi.mock("@fn-knock/i18n/vue/admin", () => ({
  browserT: (key: string, values?: { count: number }) =>
    values ? key + ":" + values.count : key,
}));

const entry = (path: string): TerminalFileEntry => ({
  name: path.split("/").pop() ?? path,
  path,
  kind: "file",
  size: 3,
  modified: 1,
  revision: "revision",
});
const listing = (path: string, ...entries: TerminalFileEntry[]) => ({
  path,
  parent: "/",
  entries,
  maxUploadBytes: 512 * 1024 * 1024,
});
const first = { id: "attachment-1", generation: 1, targetId: "target-1" };

afterEach(() => vi.resetAllMocks());

describe("Web Terminal file workspace", () => {
  it("discards late directory responses and clipboard items when the active session changes", async () => {
    const scope = effectScope();
    try {
      const attachment = ref(first);
      let respond: (value: ReturnType<typeof listing>) => void = () => {};
      filesApi.list
        .mockResolvedValueOnce(listing("/first", entry("/first/config")))
        .mockImplementationOnce(
          () =>
            new Promise((resolve) => {
              respond = resolve;
            }),
        )
        .mockResolvedValueOnce(listing("/second", entry("/second/other")));
      const files = scope.run(() => useTerminalFiles(attachment))!;
      files.open.value = true;
      await flushPromises();
      files.setClipboard("copy", files.listing.value!.entries);
      files.scrollPositions.value.set("/first", 200);

      const oldRequest = files.load("/unrelated");
      attachment.value = {
        id: "attachment-2",
        generation: 1,
        targetId: "target-2",
      };
      await flushPromises();
      respond(listing("/unrelated", entry("/unrelated/late")));
      await oldRequest;

      expect(files.listing.value?.path).toBe("/second");
      expect(files.availableClipboard.value).toBeNull();
      expect(files.scrollPositions.value.size).toBe(0);
    } finally {
      scope.stop();
    }
  });

  it.each(["copy", "move"] as const)(
    "retains only failed %s items and shows the completion count through a conflict retry",
    async (action) => {
      const scope = effectScope();
      try {
        const files = scope.run(() => useTerminalFiles(ref(first)))!;
        filesApi.list.mockResolvedValue(listing("/dest"));
        const left = entry("/source/left");
        const right = entry("/source/right");
        filesApi.command
          .mockResolvedValueOnce({
            items: [
              { path: left.path },
              { path: right.path, errorCode: "conflict" },
            ],
          })
          .mockResolvedValueOnce({ items: [{ path: right.path }] });
        files.open.value = true;
        await flushPromises();
        files.setClipboard(action, [left, right]);
        await files.paste();

        expect(toast.warning).toHaveBeenCalledWith(
          "admin.webTerminal.files.completed:1",
          { duration: 3_000 },
        );
        expect(files.availableClipboard.value?.entries).toEqual([right]);
        await files.issues.value[0]!.retry?.("right (2)");

        expect(filesApi.command.mock.calls[1]?.[1]).toEqual({
          action,
          directory: "/dest",
          name: "right (2)",
          sources: [{ path: right.path, revision: right.revision }],
        });
        expect(toast.success).toHaveBeenCalledWith(
          "admin.webTerminal.files.completed:2",
          { duration: 3_000 },
        );
        expect(files.availableClipboard.value).toBeNull();
        expect(files.issues.value).toEqual([]);
      } finally {
        scope.stop();
      }
    },
  );
});
