import {
  computed,
  onScopeDispose,
  ref,
  shallowRef,
  watch,
  type Ref,
} from "vue";
import { browserT } from "@fn-knock/i18n/vue/admin";
import { toast } from "vue-sonner";
import {
  TerminalFilesAPI,
  type TerminalFileAttachment,
  type TerminalFileCommand,
  type TerminalFileEntry,
  type TerminalFileListing,
} from "@/lib/api/terminal-files";
import {
  extractTerminalError,
  extractTerminalFilePath,
} from "./terminal-errors";

type Command = Omit<TerminalFileCommand, "generation">;
type PasteAction = "copy" | "move";
type OperationInfo = { name: string; progress: number; sending: boolean };

export interface TerminalFileIssue {
  path: string;
  code: string;
  retry?: (name: string) => Promise<void>;
  clipboardId?: symbol;
}

const selection = (entry: TerminalFileEntry) => ({
  path: entry.path,
  revision: entry.revision,
});

export function useTerminalFiles(
  attachment: Readonly<Ref<TerminalFileAttachment | null>>,
) {
  const open = ref(false);
  const listing = shallowRef<TerminalFileListing | null>(null);
  const listingLoading = ref(false);
  const listingError = ref("");
  const scrollPositions = shallowRef(new Map<string, number>());
  const selected = shallowRef(new Set<string>());
  const showCheckboxes = ref(false);
  const issues = shallowRef<TerminalFileIssue[]>([]);
  const operation = shallowRef<OperationInfo | null>(null);
  const clipboard = shallowRef<{
    id: symbol;
    attachmentKey: string;
    action: PasteAction;
    entries: TerminalFileEntry[];
  } | null>(null);

  let listRequest: AbortController | undefined;
  let activeOperation: AbortController | undefined;
  let requestedPath: string | undefined;
  let successfulItems = 0;

  const key = computed(() => {
    const current = attachment.value;
    return current
      ? `${current.targetId}:${current.id}:${current.generation}`
      : "";
  });
  const availableClipboard = computed(() =>
    clipboard.value?.attachmentKey === key.value ? clipboard.value : null,
  );
  const selectedEntries = computed(
    () =>
      listing.value?.entries.filter((entry) =>
        selected.value.has(entry.path),
      ) ?? [],
  );

  const errorCode = (reason: unknown) =>
    extractTerminalError(reason).errorCode || "upstream_unavailable";

  async function load(path = requestedPath) {
    const current = attachment.value;
    if (!current || !open.value) return false;
    const controller = new AbortController();
    listRequest?.abort();
    listRequest = controller;
    listingLoading.value = true;
    listingError.value = "";
    try {
      const data = await TerminalFilesAPI.list(
        current,
        path,
        controller.signal,
      );
      if (listRequest !== controller || controller.signal.aborted) return false;
      if (listing.value?.path !== data.path) {
        selected.value = new Set();
      } else {
        const previous = new Map(
          listing.value.entries.map((entry) => [entry.path, entry.revision]),
        );
        selected.value = new Set(
          data.entries
            .filter(
              (entry) =>
                selected.value.has(entry.path) &&
                previous.get(entry.path) === entry.revision,
            )
            .map((entry) => entry.path),
        );
      }
      listing.value = data;
      requestedPath = data.path;
      return true;
    } catch (reason) {
      if (listRequest === controller && !controller.signal.aborted) {
        listingError.value = errorCode(reason);
      }
      return false;
    } finally {
      if (listRequest === controller) {
        listRequest = undefined;
        listingLoading.value = false;
      }
    }
  }

  watch(
    key,
    () => {
      listRequest?.abort();
      activeOperation?.abort();
      activeOperation = undefined;
      clipboard.value = null;
      requestedPath = undefined;
      listing.value = null;
      listingError.value = "";
      scrollPositions.value = new Map();
      operation.value = null;
      issues.value = [];
      successfulItems = 0;
      selected.value = new Set();
      showCheckboxes.value = false;
      if (!key.value) open.value = false;
      else if (open.value) void load();
    },
    { flush: "sync" },
  );

  watch(open, (show) => {
    if (show) void load();
    else listRequest?.abort();
  });

  onScopeDispose(() => {
    listRequest?.abort();
    activeOperation?.abort();
  });

  function setSelected(path: string, value: boolean) {
    const next = new Set(selected.value);
    if (value) next.add(path);
    else next.delete(path);
    selected.value = next;
  }

  function setCheckboxes(visible: boolean) {
    showCheckboxes.value = visible;
    if (!visible) selected.value = new Set();
  }

  function setClipboard(action: PasteAction, entries: TerminalFileEntry[]) {
    const current = attachment.value;
    if (current && entries.length) {
      clipboard.value = {
        id: Symbol(),
        attachmentKey: key.value,
        action,
        entries,
      };
    }
  }

  async function run(
    label: string,
    work: (
      context: TerminalFileAttachment,
      signal: AbortSignal,
    ) => Promise<number>,
    {
      retryPath,
      refresh = true,
    }: { retryPath?: string; refresh?: boolean } = {},
  ) {
    const current = attachment.value;
    if (!current || operation.value) return;
    const controller = new AbortController();
    activeOperation = controller;
    issues.value =
      retryPath === undefined
        ? []
        : issues.value.filter((issue) => issue.path !== retryPath);
    if (retryPath === undefined) successfulItems = 0;
    operation.value = { name: label, progress: 0, sending: false };
    let completed = 0;
    try {
      completed = await work(current, controller.signal);
    } finally {
      if (activeOperation === controller) {
        activeOperation = undefined;
        operation.value = null;
        if (completed > 0) {
          successfulItems += completed;
          const message = browserT("admin.webTerminal.files.completed", {
            count: successfulItems,
          });
          if (issues.value.length) toast.warning(message, { duration: 3_000 });
          else toast.success(message, { duration: 3_000 });
        } else if (!controller.signal.aborted) {
          toast.error(browserT("admin.webTerminal.files.failed"), {
            duration: 3_000,
          });
        }
        if (refresh) await load(listing.value?.path);
      }
    }
  }

  async function command(
    request: Command,
    retryPath?: string,
    clipboardId?: symbol,
  ) {
    await run(
      request.name || request.directory || "",
      async (current, signal) => {
        const completed = new Set<string>();
        const sources = request.sources ?? [];
        const maxBatch = 100;
        try {
          for (
            let start = 0;
            start < Math.max(sources.length, 1);
            start += maxBatch
          ) {
            if (signal.aborted) break;
            const group = sources.slice(start, start + maxBatch);
            const result = await TerminalFilesAPI.command(
              current,
              { ...request, sources: group },
              signal,
            );
            if (signal.aborted) break;
            const errors: TerminalFileIssue[] = [];
            for (const item of result.items) {
              if (!item.errorCode) {
                completed.add(item.path);
                continue;
              }
              const source = group.find(({ path }) => path === item.path);
              errors.push({
                path: item.path,
                code: item.errorCode,
                clipboardId,
                retry:
                  item.errorCode === "conflict" &&
                  source &&
                  (request.action === "copy" || request.action === "move")
                    ? (name) =>
                        command(
                          { ...request, sources: [source], name },
                          item.path,
                          clipboardId,
                        )
                    : undefined,
              });
            }
            issues.value = [...issues.value, ...errors];
          }
        } catch (reason) {
          if (!signal.aborted) {
            issues.value = [
              ...issues.value,
              { path: request.directory ?? "", code: errorCode(reason) },
            ];
          }
        } finally {
          if (
            key.value ===
            `${current.targetId}:${current.id}:${current.generation}`
          ) {
            updateClipboard(clipboardId, (entry) => !completed.has(entry.path));
            selected.value = new Set(
              [...selected.value].filter((path) => !completed.has(path)),
            );
          }
        }
        return completed.size;
      },
      { retryPath },
    );
  }

  function paste() {
    const pending = availableClipboard.value;
    const directory = listing.value?.path;
    if (pending && directory) {
      return command(
        {
          action: pending.action,
          directory,
          sources: pending.entries.map(selection),
        },
        undefined,
        pending.id,
      );
    }
  }

  async function upload(
    files: Array<{ file: File; name: string }>,
    directory: string,
    retryPath?: string,
  ) {
    await run(
      directory,
      async (current, signal) => {
        const maxBytes = listing.value?.maxUploadBytes ?? 0;
        let completed = 0;
        for (const { file, name } of files) {
          if (signal.aborted) break;
          operation.value = { name, progress: 0, sending: true };
          try {
            if (file.size > maxBytes) {
              issues.value = [
                ...issues.value,
                { path: name, code: "file_too_large" },
              ];
              continue;
            }
            await TerminalFilesAPI.upload(
              current,
              directory,
              file,
              name,
              signal,
              (loaded) => {
                if (!signal.aborted) {
                  operation.value = {
                    name,
                    progress: file.size
                      ? Math.min(100, Math.round((loaded / file.size) * 100))
                      : 100,
                    sending: true,
                  };
                }
              },
            );
            if (!signal.aborted) completed++;
          } catch (reason) {
            if (signal.aborted) break;
            const code = errorCode(reason);
            issues.value = [
              ...issues.value,
              {
                path: name,
                code,
                retry:
                  code === "conflict"
                    ? (newName: string) =>
                        upload([{ file, name: newName }], directory, name)
                    : undefined,
              },
            ];
          }
        }
        return completed;
      },
      { retryPath },
    );
  }

  async function rename(entry: TerminalFileEntry, name: string) {
    let failure = "file_outcome_unknown";
    await run(
      name,
      async (current, signal) => {
        try {
          const result = await TerminalFilesAPI.command(
            current,
            { action: "rename", name, sources: [selection(entry)] },
            signal,
          );
          if (signal.aborted) return 0;
          const item = result.items.find(({ path }) => path === entry.path);
          failure = item ? (item.errorCode ?? "") : "upstream_unavailable";
          if (failure) return 0;
          await load(listing.value?.path);
          return 1;
        } catch (reason) {
          if (!signal.aborted) failure = errorCode(reason);
          return 0;
        }
      },
      { refresh: false },
    );
    return failure;
  }

  async function archive(entries: TerminalFileEntry[]) {
    const directory = listing.value?.path;
    if (!directory || !entries.length) return;
    let archive: Blob | undefined;
    await run(
      "ZIP",
      async (current, signal) => {
        try {
          const blob = await TerminalFilesAPI.archive(
            current,
            { directory, sources: entries.map(selection) },
            signal,
          );
          if (signal.aborted) return 0;
          archive = blob;
          return entries.length;
        } catch (reason) {
          if (!signal.aborted) {
            issues.value = [
              {
                path: extractTerminalFilePath(reason),
                code: errorCode(reason),
              },
            ];
          }
          return 0;
        }
      },
      { refresh: false },
    );
    return archive;
  }

  function updateClipboard(
    clipboardId: symbol | undefined,
    keep: (entry: TerminalFileEntry) => boolean,
  ) {
    const pending = clipboard.value;
    if (!pending || pending.id !== clipboardId) return;
    const entries = pending.entries.filter(keep);
    clipboard.value = entries.length ? { ...pending, entries } : null;
  }

  function skip(issue: TerminalFileIssue) {
    issues.value = issues.value.filter((item) => item !== issue);
    updateClipboard(issue.clipboardId, (entry) => entry.path !== issue.path);
  }

  function cancel() {
    if (!activeOperation) return;
    activeOperation.abort();
    issues.value = [
      ...issues.value,
      {
        path: operation.value?.name ?? "",
        code: "file_outcome_unknown",
      },
    ];
  }

  return {
    open,
    listing,
    listingLoading,
    listingError,
    scrollPositions,
    selected,
    selectedEntries,
    showCheckboxes,
    issues,
    operation,
    availableClipboard,
    load,
    setSelected,
    setCheckboxes,
    setClipboard,
    clearClipboard: () => {
      clipboard.value = null;
    },
    command,
    paste,
    upload,
    cancel,
    skip,
    remove: (entries: TerminalFileEntry[]) =>
      command({ action: "delete", sources: entries.map(selection) }),
    rename,
    archive,
    download: (entry: TerminalFileEntry) =>
      attachment.value
        ? TerminalFilesAPI.downloadUrl(attachment.value, entry.path)
        : undefined,
  };
}

export type TerminalFilesController = ReturnType<typeof useTerminalFiles>;
