<script setup lang="ts">
import { computed, nextTick, ref, shallowRef, useId, watch } from "vue";
import { useI18n } from "vue-i18n";
import {
  ArrowDown,
  ArrowDownUp,
  ArrowUp,
  Check,
  ClipboardCopy,
  Copy,
  CornerDownLeft,
  Download,
  File,
  FileArchive,
  Folder,
  FolderUp,
  Link2,
  LoaderCircle,
  MoreHorizontal,
  Pencil,
  RefreshCcw,
  Scissors,
  Trash2,
  Upload,
  X,
} from "lucide-vue-next";
import { copyTextToClipboard } from "@admin-shared/utils/copyTextToClipboard";
import { toast } from "@admin-shared/utils/toast";
import { Button } from "@/components/ui/button";
import {
  Breadcrumb,
  BreadcrumbItem,
  BreadcrumbList,
  BreadcrumbSeparator,
} from "@/components/ui/breadcrumb";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { Progress } from "@/components/ui/progress";
import {
  Table,
  TableBody,
  TableCell,
  TableEmpty,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import type { TerminalFileEntry } from "@/lib/api/terminal-files";
import type {
  TerminalFilesController,
  TerminalFileIssue,
} from "./useTerminalFiles";

const props = defineProps<{
  controller: TerminalFilesController;
  target: string;
  identity: string;
  drawer?: boolean;
}>();
const emit = defineEmits<{ close: [] }>();
const { t, locale } = useI18n();
const text = (key: string, values: Record<string, string | number> = {}) =>
  t(`admin.webTerminal.files.${key}`, values);
const {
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
  clearClipboard,
  command,
  paste,
  upload,
  cancel,
  skip,
  remove,
  rename,
  download,
  archive,
} = props.controller;
const input = ref<HTMLInputElement>();
const listViewport = ref<HTMLElement>();
const pathInput = ref("");
const pathEditing = ref(false);
const id = useId();
const renameDraft = ref<{
  entry: TerminalFileEntry;
  name: string;
  error: string;
}>();
const menuPath = ref<string>();
const menuReference = shallowRef<{ getBoundingClientRect: () => DOMRect }>();
const nameInput = ref("");
const dialog = ref<
  | { kind: "create" }
  | { kind: "retry"; issue: TerminalFileIssue }
  | { kind: "delete"; entries: TerminalFileEntry[] }
  | null
>(null);

const entryLabelClass =
  "flex h-8 w-full min-w-0 items-center gap-1.5 px-0 text-xs";

const sortColumns = [
  { key: "name", class: "min-w-0" },
  { key: "size", class: "hidden w-16 @xs/files:table-cell" },
  { key: "modified", class: "hidden w-[7rem] @sm/files:table-cell" },
] as const;
type SortField = (typeof sortColumns)[number]["key"];
const sortField = ref<SortField>("name");
const sortDescending = ref(false);
const sortDirection = computed(() =>
  sortDescending.value ? "descending" : "ascending",
);
const collator = computed(
  () => new Intl.Collator(locale.value, { numeric: true }),
);
const displayedEntries = computed(() => {
  const field = sortField.value;
  const direction = sortDescending.value ? -1 : 1;
  const byName = collator.value.compare;
  return [...(listing.value?.entries ?? [])].sort((left, right) => {
    const byKind =
      Number(right.kind === "directory") - Number(left.kind === "directory");
    if (byKind) return byKind;
    if (field === "name") return direction * byName(left.name, right.name);
    const first = left[field];
    const second = right[field];
    if (first == null || second == null) {
      return (
        Number(first == null) - Number(second == null) ||
        byName(left.name, right.name)
      );
    }
    return direction * (first - second) || byName(left.name, right.name);
  });
});

function changeSort(field: SortField) {
  sortDescending.value = field === sortField.value && !sortDescending.value;
  sortField.value = field;
}
const selectionState = computed(() =>
  selected.value.size > 0 &&
  selected.value.size === displayedEntries.value.length
    ? true
    : selected.value.size > 0
      ? ("indeterminate" as const)
      : false,
);
const blocked = computed(
  () => listingLoading.value || !!operation.value || !listing.value,
);
const crumbs = computed(() => {
  const names = listing.value?.path.split("/").filter(Boolean) ?? [];
  return [
    { name: "/", path: "/" },
    ...names.map((name, index) => ({
      name,
      path: `/${names.slice(0, index + 1).join("/")}`,
    })),
  ];
});
const isValidName = (name: string) =>
  !!name &&
  name !== "." &&
  name !== ".." &&
  !name.includes("/") &&
  !name.includes("\0") &&
  new TextEncoder().encode(name).length <= 255;
const validName = computed(() => isValidName(nameInput.value));

function clearEditors() {
  pathEditing.value = false;
  renameDraft.value = undefined;
  dialog.value = null;
  menuPath.value = undefined;
  menuReference.value = undefined;
}

watch(() => props.target, clearEditors);
watch(
  () => listing.value?.path,
  (path) => {
    if (!path) clearEditors();
    renameDraft.value = undefined;
    menuPath.value = undefined;
    menuReference.value = undefined;
  },
);

watch(
  [listViewport, () => listing.value?.path, scrollPositions],
  ([viewport, path, positions], _, onCleanup) => {
    if (!viewport || !path) return;
    let active = true;
    let restored = false;
    onCleanup(() => {
      // The old rows are still mounted when the directory changes.
      if (restored) positions.set(path, viewport.scrollTop);
      active = false;
    });
    void nextTick(() => {
      if (!active) return;
      viewport.scrollTop = positions.get(path) ?? 0;
      restored = true;
    });
  },
);

function selectAll(value: boolean | "indeterminate") {
  // A single update keeps selection cheap even in a large directory.
  selected.value = new Set(
    value === true ? displayedEntries.value.map(({ path }) => path) : [],
  );
}

async function clearSelection() {
  selectAll(false);
  await nextTick();
  document.getElementById(id + "-multi-select")?.focus();
}

async function goToPath() {
  if (
    listingLoading.value ||
    operation.value ||
    !pathInput.value.startsWith("/")
  )
    return;
  if (await load(pathInput.value)) await closePathEditor();
}

function beginDialog(value: NonNullable<typeof dialog.value>) {
  nameInput.value =
    value.kind === "retry" ? (value.issue.path.split("/").pop() ?? "") : "";
  dialog.value = value;
}

async function submit() {
  const current = dialog.value;
  if (
    !current ||
    busyDialog.value ||
    (current.kind !== "delete" && !validName.value)
  )
    return;
  const directory = listing.value?.path;
  dialog.value = null;
  switch (current.kind) {
    case "create":
      if (directory)
        await command({
          action: "createDirectory",
          name: nameInput.value,
          directory,
        });
      break;
    case "retry":
      await current.issue.retry?.(nameInput.value);
      break;
    case "delete":
      await remove(current.entries);
      break;
  }
}

const busyDialog = computed(() => !listing.value || !!operation.value);

function chooseFiles(event: Event) {
  const target = event.target as HTMLInputElement;
  const directory = listing.value?.path;
  const files = Array.from(target.files ?? [], (file) => ({
    file,
    name: file.name,
  }));
  target.value = "";
  if (directory && files.length) void upload(files, directory);
}

function keyboard(event: KeyboardEvent) {
  if (
    blocked.value ||
    !(event.ctrlKey || event.metaKey) ||
    event.altKey ||
    dialog.value
  )
    return;
  if (
    event.target instanceof HTMLElement &&
    event.target.closest("input, textarea, [contenteditable], [role=menu]")
  )
    return;
  const key = event.key.toLowerCase();
  if (key === "v" && availableClipboard.value) {
    event.preventDefault();
    void paste();
  } else if ((key === "c" || key === "x") && selectedEntries.value.length) {
    event.preventDefault();
    setClipboard(key === "c" ? "copy" : "move", selectedEntries.value);
  }
}

function size(bytes?: number | null) {
  if (bytes == null) return "—";
  const unit =
    bytes < 1024
      ? "byte"
      : bytes < 1024 ** 2
        ? "kilobyte"
        : bytes < 1024 ** 3
          ? "megabyte"
          : "gigabyte";
  const exponent = { byte: 0, kilobyte: 1, megabyte: 2, gigabyte: 3 }[unit];
  return new Intl.NumberFormat(locale.value, {
    style: "unit",
    unit,
    unitDisplay: "narrow",
    maximumFractionDigits: 1,
  }).format(bytes / 1024 ** exponent);
}

const dateFormat = computed(
  () =>
    new Intl.DateTimeFormat(locale.value, {
      dateStyle: "short",
      timeStyle: "short",
    }),
);
const date = (seconds?: number | null) =>
  seconds == null ? "—" : dateFormat.value.format(seconds * 1000);

function errorMessage(code: string) {
  switch (code) {
    case "file_service_unavailable":
      return text("sftpUnavailable");
    case "file_not_found":
      return text("notFound");
    case "file_permission_denied":
      return text("permissionDenied");
    case "file_too_large":
      return text("tooLarge");
    case "file_unsupported_type":
      return text("unsupportedArchiveEntry");
    case "file_outcome_unknown":
      return text("outcomeUnknown");
    case "file_partial_delete":
      return text("partialDelete");
    case "file_entry_changed":
      return text("entryChanged");
    case "file_source_not_removed":
      return text("sourceNotRemoved");
    case "conflict":
      return text("conflict");
    case "invalid_request":
      return text("invalidPath");
    case "attachment_expired":
    case "controller_conflict":
    case "session_lost":
    case "feature_disabled":
      return text("sessionUnavailable");
    default:
      return text("failed");
  }
}

function startDownload(url: string, name: string) {
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  document.body.append(link);
  link.click();
  link.remove();
}

function downloadFile(entry: TerminalFileEntry) {
  const url = download(entry);
  if (url) startDownload(url, entry.name);
}

async function copyPaths(entries: TerminalFileEntry[]) {
  const paths = entries.map(({ path }) => path).join("\n");
  try {
    const { method } = await copyTextToClipboard(paths, {
      strategy: "write-text-first",
      verify: false,
    });
    if (method === "clipboard.writeText") {
      toast.success(t("admin.webTerminal.copyCompleted"));
    } else {
      toast.info(t("admin.webTerminal.copyAttempted"));
    }
  } catch {
    toast.error(t("admin.webTerminal.copyFailed"));
  }
}

async function downloadZip(entries: TerminalFileEntry[]) {
  const blob = await archive(entries);
  if (!blob) return;
  const url = URL.createObjectURL(blob);
  startDownload(url, "files.zip");
  window.setTimeout(() => URL.revokeObjectURL(url), 30_000);
}

async function editPath() {
  pathInput.value = listing.value?.path ?? "/";
  pathEditing.value = true;
  await nextTick();
  const field = document.getElementById(id + "-path");
  if (field instanceof HTMLInputElement) {
    field.focus();
    field.select();
  }
}

async function closePathEditor() {
  pathEditing.value = false;
  await nextTick();
  document.getElementById(id + "-edit-path")?.focus();
}

const actionsId = (path: string) => id + "-actions-" + encodeURIComponent(path);
const renameId = (path: string) => id + "-rename-" + encodeURIComponent(path);
const isModifierClick = (event: MouseEvent) =>
  event.button === 0 && (event.metaKey || event.ctrlKey);

function toggleRow(entry: TerminalFileEntry, event: MouseEvent) {
  if (blocked.value || !isModifierClick(event)) return;
  if (
    event.target instanceof Element &&
    event.target.closest("input, form, button, [role=checkbox]")
  )
    return;
  event.preventDefault();
  setSelected(entry.path, !selected.value.has(entry.path));
}

function openDirectory(entry: TerminalFileEntry, event: MouseEvent) {
  if (isModifierClick(event)) {
    event.preventDefault();
    setSelected(entry.path, !selected.value.has(entry.path));
  } else {
    void load(entry.path);
  }
}

function menuTargets(entry: TerminalFileEntry) {
  return selected.value.has(entry.path) ? selectedEntries.value : [entry];
}

function setMenuOpen(path: string, open: boolean) {
  if (open) {
    menuPath.value = path;
    menuReference.value = undefined;
  } else if (menuPath.value === path) {
    menuPath.value = undefined;
    menuReference.value = undefined;
  }
}

function openRowMenu(entry: TerminalFileEntry, event: MouseEvent) {
  if (blocked.value || renameDraft.value?.entry.path === entry.path) return;
  event.preventDefault();
  event.stopPropagation();
  const { clientX, clientY } = event;
  menuReference.value =
    clientX || clientY
      ? { getBoundingClientRect: () => new DOMRect(clientX, clientY, 0, 0) }
      : undefined;
  menuPath.value = entry.path;
}

async function focusRename() {
  await nextTick();
  const draft = renameDraft.value;
  if (!draft) return;
  const field = document.getElementById(renameId(draft.entry.path));
  if (field instanceof HTMLInputElement) {
    field.focus();
    const extension =
      draft.entry.kind === "file" ? field.value.lastIndexOf(".") : -1;
    field.setSelectionRange(0, extension > 0 ? extension : field.value.length);
  }
}

function beginRename(entry: TerminalFileEntry) {
  renameDraft.value = { entry, name: entry.name, error: "" };
  void focusRename();
}

function keepRenameFocus(event: Event, path: string) {
  if (renameDraft.value?.entry.path === path) {
    event.preventDefault();
    void focusRename();
  }
}

async function closeRename(focusPath: string) {
  renameDraft.value = undefined;
  await nextTick();
  (
    document.querySelector<HTMLElement>(
      "[data-file-actions=" + JSON.stringify(actionsId(focusPath)) + "]",
    ) ?? document.getElementById(id + "-edit-path")
  )?.focus();
}

async function submitRename() {
  const draft = renameDraft.value;
  if (!draft || blocked.value || !isValidName(draft.name)) return;
  if (draft.name === draft.entry.name) {
    await closeRename(draft.entry.path);
    return;
  }
  draft.error = await rename(draft.entry, draft.name);
  if (renameDraft.value !== draft) return;
  if (!draft.error) {
    const newPath =
      draft.entry.path.slice(0, -draft.entry.name.length) + draft.name;
    await closeRename(newPath);
  } else {
    await nextTick();
    document.getElementById(renameId(draft.entry.path))?.focus();
  }
}
</script>

<template>
  <!-- eslint-disable-next-line vuejs-accessibility/no-static-element-interactions -->
  <section
    class="flex h-full min-h-0 min-w-0 flex-col overflow-hidden bg-background"
    :aria-label="text('title')"
    @keydown="keyboard"
  >
    <header
      class="flex shrink-0 items-start justify-between gap-2 border-b border-border/70 px-3 py-3"
    >
      <div class="min-w-0">
        <h2 class="text-sm font-semibold">{{ text("title") }}</h2>
        <p
          class="mt-0.5 truncate text-xs text-muted-foreground"
          :title="`${target} · ${identity}`"
        >
          {{ [target, identity].filter(Boolean).join(" · ") }}
        </p>
      </div>
      <Button
        v-if="!drawer"
        variant="ghost"
        size="icon-sm"
        :aria-label="text('close')"
        @click="emit('close')"
      >
        <X class="size-4" />
      </Button>
    </header>

    <div class="shrink-0 space-y-2 border-b border-border/70 px-3 py-2">
      <!-- eslint-disable-next-line vuejs-accessibility/no-static-element-interactions -->
      <form
        v-if="pathEditing"
        class="flex items-center gap-1"
        @submit.prevent="goToPath"
        @keydown.esc.stop.prevent="closePathEditor"
      >
        <Input
          :id="id + '-path'"
          v-model="pathInput"
          class="h-8 min-w-0 text-xs"
          :aria-label="text('path')"
          placeholder="/"
          :readonly="listingLoading"
          :aria-invalid="!!listingError"
          required
        />
        <Button
          size="icon-sm"
          type="submit"
          :aria-label="text('go')"
          :title="text('go')"
          :disabled="
            !pathInput.startsWith('/') || listingLoading || !!operation
          "
          ><CornerDownLeft class="size-4"
        /></Button>
        <Button
          variant="ghost"
          size="icon-sm"
          type="button"
          :aria-label="text('close')"
          @click="closePathEditor"
          ><X class="size-4"
        /></Button>
      </form>
      <div v-else class="flex min-w-0 items-center gap-1">
        <Button
          variant="ghost"
          size="icon-sm"
          :aria-label="text('parent')"
          :disabled="blocked || !listing?.parent"
          @click="listing?.parent && load(listing.parent)"
        >
          <ArrowUp class="size-4" />
        </Button>
        <Breadcrumb class="min-w-0 flex-1 overflow-hidden">
          <BreadcrumbList
            class="w-full flex-nowrap gap-1 overflow-hidden text-xs"
          >
            <template
              v-for="(item, index) in crumbs.slice(-2)"
              :key="item.path"
            >
              <BreadcrumbSeparator v-if="index" class="shrink-0" />
              <BreadcrumbItem
                class="min-w-0 overflow-hidden"
                :class="
                  item.path === (listing?.path ?? '/')
                    ? 'flex-1'
                    : 'max-w-[42%]'
                "
              >
                <Button
                  v-if="item.path === (listing?.path ?? '/')"
                  :id="id + '-edit-path'"
                  type="button"
                  variant="ghost"
                  size="sm"
                  class="group h-8 w-full min-w-0 justify-start gap-1.5 px-1.5 text-xs hover:bg-muted focus-visible:bg-muted"
                  :disabled="listingLoading || !!operation"
                  :title="item.path"
                  :aria-label="text('editPath', { path: item.path })"
                  @click="editPath"
                >
                  <span class="min-w-0 truncate">{{ item.name }}</span>
                  <Pencil
                    class="size-3 shrink-0 text-muted-foreground group-hover:text-foreground group-focus-visible:text-foreground"
                  />
                </Button>
                <Button
                  v-else
                  variant="link"
                  size="sm"
                  class="h-6 w-full min-w-0 justify-start overflow-hidden px-1 text-xs"
                  :disabled="blocked"
                  :title="item.path"
                  @click="load(item.path)"
                >
                  <span class="block min-w-0 truncate">{{ item.name }}</span>
                </Button>
              </BreadcrumbItem>
            </template>
          </BreadcrumbList>
        </Breadcrumb>
        <Button
          variant="ghost"
          size="icon-sm"
          :disabled="listingLoading || !!operation"
          :aria-label="text('refresh')"
          @click="load()"
        >
          <LoaderCircle v-if="listingLoading" class="size-4 animate-spin" />
          <RefreshCcw v-else class="size-4" />
        </Button>
      </div>

      <div class="flex flex-wrap items-center gap-1">
        <input
          ref="input"
          class="hidden"
          type="file"
          multiple
          @change="chooseFiles"
        />
        <Button
          variant="outline"
          size="sm"
          :disabled="blocked"
          @click="input?.click()"
          ><Upload class="size-4" />{{ text("upload") }}</Button
        >
        <Button
          variant="outline"
          size="sm"
          :disabled="blocked"
          @click="beginDialog({ kind: 'create' })"
          >{{ text("newDirectory") }}</Button
        >
        <div class="ml-auto flex items-center gap-2">
          <DropdownMenu>
            <DropdownMenuTrigger as-child>
              <Button
                variant="ghost"
                size="icon-sm"
                class="@sm/files:hidden"
                :aria-label="text('sort')"
                :title="text('sort')"
                ><ArrowDownUp class="size-4"
              /></Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              <DropdownMenuItem
                v-for="{ key } in sortColumns"
                :key="key"
                @select="changeSort(key)"
              >
                {{ text(key) }}
                <component
                  :is="sortDescending ? ArrowDown : ArrowUp"
                  v-if="sortField === key"
                  class="ml-auto size-4"
                />
                <span v-if="sortField === key" class="sr-only">{{
                  text(sortDirection)
                }}</span>
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
          <label
            class="flex min-h-8 cursor-pointer items-center gap-1.5 text-xs"
            :for="id + '-multi-select'"
          >
            <Checkbox
              :id="id + '-multi-select'"
              :model-value="showCheckboxes"
              :disabled="blocked"
              @update:model-value="setCheckboxes($event === true)"
            />
            {{ text("multiSelect") }}
          </label>
        </div>
      </div>
      <div
        v-if="availableClipboard"
        class="flex flex-wrap items-center gap-1 rounded-md border border-border bg-muted/30 p-1.5"
      >
        <span class="min-w-0 flex-1 text-xs">{{
          text("pendingPaste", { count: availableClipboard.entries.length })
        }}</span>
        <Button size="sm" :disabled="blocked" @click="paste">{{
          text("paste")
        }}</Button>
        <Button
          variant="ghost"
          size="icon-sm"
          :aria-label="text('clearClipboard')"
          @click="clearClipboard"
          ><X class="size-4"
        /></Button>
      </div>
      <div
        v-if="selectedEntries.length"
        class="flex flex-wrap items-center gap-1"
      >
        <span class="mr-1 text-xs text-muted-foreground">{{
          text("selected", { count: selectedEntries.length })
        }}</span>
        <Button
          variant="ghost"
          size="sm"
          :disabled="blocked"
          @click="clearSelection"
          >{{ text("clearSelection") }}</Button
        >
        <Button
          variant="outline"
          size="sm"
          :disabled="blocked"
          @click="downloadZip(selectedEntries)"
          ><FileArchive class="size-4" />{{ text("downloadZip") }}</Button
        >
        <Button
          variant="ghost"
          size="sm"
          :disabled="blocked"
          @click="setClipboard('copy', selectedEntries)"
          >{{ text("copy") }}</Button
        >
        <Button
          variant="ghost"
          size="sm"
          :disabled="blocked"
          @click="setClipboard('move', selectedEntries)"
          >{{ text("cut") }}</Button
        >
        <Button
          variant="ghost"
          size="sm"
          class="text-destructive"
          :disabled="blocked"
          @click="beginDialog({ kind: 'delete', entries: selectedEntries })"
          >{{ text("delete") }}</Button
        >
      </div>
    </div>

    <div
      v-if="listingError"
      class="mx-3 mt-2 rounded-md border border-destructive/25 bg-destructive/5 p-2 text-xs text-destructive"
      role="alert"
    >
      {{ errorMessage(listingError) }}
    </div>
    <div
      v-if="operation"
      class="shrink-0 space-y-1.5 border-b border-border/70 px-3 py-2"
      role="status"
    >
      <div class="flex items-center justify-between gap-2 text-xs">
        <span class="min-w-0 truncate" :title="operation.name">
          {{
            operation.sending && operation.progress === 100
              ? text("finishing")
              : text("working")
          }}
          {{ operation.name }}
        </span>
        <Button size="sm" variant="ghost" @click="cancel">{{
          t("common.cancel")
        }}</Button>
      </div>
      <Progress
        v-if="operation.sending"
        :model-value="operation.progress"
        :aria-label="text('upload')"
      />
    </div>
    <div
      v-if="issues.length"
      class="max-h-32 shrink-0 overflow-y-auto border-b border-border/70 px-3 py-2 text-xs"
      role="status"
    >
      <div
        v-for="issue in issues"
        :key="`${issue.path}:${issue.code}`"
        class="flex min-w-0 items-start gap-2 py-1"
      >
        <div class="min-w-0 flex-1">
          <p v-if="issue.path" class="break-all font-medium">
            {{ issue.path }}
          </p>
          <p class="text-destructive">{{ errorMessage(issue.code) }}</p>
        </div>
        <Button
          v-if="issue.retry"
          variant="outline"
          size="sm"
          :disabled="blocked"
          @click="beginDialog({ kind: 'retry', issue })"
          >{{ text("rename") }}</Button
        >
        <Button
          v-if="issue.retry"
          variant="outline"
          size="sm"
          :disabled="blocked"
          @click="skip(issue)"
          >{{ text("skip") }}</Button
        >
      </div>
    </div>

    <div
      ref="listViewport"
      data-slot="terminal-files-scroll"
      class="min-h-0 flex-1 overflow-auto overscroll-contain px-1.5"
      :aria-busy="listingLoading"
    >
      <Table class="table-fixed">
        <TableHeader>
          <TableRow>
            <TableHead v-if="showCheckboxes" class="w-8 px-1">
              <Checkbox
                :model-value="selectionState"
                :disabled="blocked || !displayedEntries.length"
                :aria-label="text('selectAll')"
                @update:model-value="selectAll"
              />
            </TableHead>
            <TableHead
              v-for="{ key, class: columnClass } in sortColumns"
              :key="key"
              :class="columnClass"
              class="px-1"
              :aria-sort="sortField === key ? sortDirection : undefined"
            >
              <Button
                variant="ghost"
                size="sm"
                class="h-8 w-full justify-start gap-1 px-0 text-xs has-[>svg]:px-0"
                :class="{ 'justify-end': key === 'size' }"
                @click="changeSort(key)"
              >
                <span class="min-w-0 truncate">{{ text(key) }}</span>
                <component
                  :is="sortDescending ? ArrowDown : ArrowUp"
                  v-if="sortField === key"
                  class="size-3"
                  :class="{ 'order-first': key === 'size' }"
                />
              </Button>
            </TableHead>
            <TableHead class="w-8 px-0"
              ><span class="sr-only">{{ text("actions") }}</span></TableHead
            >
          </TableRow>
        </TableHeader>
        <TableBody>
          <TableRow v-if="listing?.parent">
            <TableCell v-if="showCheckboxes" />
            <TableCell class="min-w-0 px-1 py-2">
              <Button
                variant="ghost"
                size="sm"
                type="button"
                :class="entryLabelClass"
                class="justify-start has-[>svg]:px-0"
                :aria-label="text('parent')"
                :title="listing.parent"
                :disabled="blocked"
                @click="listing?.parent && load(listing.parent)"
              >
                <FolderUp
                  class="size-4 shrink-0 text-muted-foreground"
                  aria-hidden="true"
                />
                <span>..</span>
              </Button>
            </TableCell>
            <TableCell class="hidden @xs/files:table-cell" />
            <TableCell class="hidden @sm/files:table-cell" />
            <TableCell />
          </TableRow>
          <TableRow
            v-for="entry in displayedEntries"
            :key="entry.path"
            :data-state="selected.has(entry.path) ? 'selected' : undefined"
            :aria-selected="selected.has(entry.path) ? true : undefined"
            @click="toggleRow(entry, $event)"
            @contextmenu="openRowMenu(entry, $event)"
          >
            <TableCell v-if="showCheckboxes" class="px-1">
              <Checkbox
                :model-value="selected.has(entry.path)"
                :disabled="blocked"
                :aria-label="text('selectEntry', { name: entry.name })"
                @update:model-value="setSelected(entry.path, $event === true)"
              />
            </TableCell>
            <TableCell class="min-w-0 px-1 py-2">
              <!-- eslint-disable-next-line vuejs-accessibility/no-static-element-interactions -->
              <form
                v-if="renameDraft?.entry.path === entry.path"
                class="space-y-1"
                @submit.prevent="submitRename"
                @keydown.esc.stop.prevent="
                  !operation && closeRename(entry.path)
                "
              >
                <div class="flex min-w-0 items-center gap-1">
                  <Input
                    :id="renameId(entry.path)"
                    v-model="renameDraft.name"
                    class="h-8 min-w-0 px-1.5 text-xs"
                    :aria-label="text('rename')"
                    :aria-invalid="!!renameDraft.error"
                    :aria-describedby="
                      renameDraft.error
                        ? renameId(entry.path) + '-error'
                        : undefined
                    "
                    :readonly="!!operation"
                    @update:model-value="renameDraft.error = ''"
                  />
                  <Button
                    type="submit"
                    variant="ghost"
                    size="icon-sm"
                    :aria-label="text('save')"
                    :title="text('save')"
                    :disabled="blocked || !isValidName(renameDraft.name)"
                    ><Check class="size-4"
                  /></Button>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-sm"
                    :aria-label="t('common.cancel')"
                    :disabled="!!operation"
                    @click="closeRename(entry.path)"
                    ><X class="size-4"
                  /></Button>
                </div>
                <p
                  v-if="renameDraft.error"
                  :id="renameId(entry.path) + '-error'"
                  class="break-words text-xs text-destructive"
                  role="alert"
                >
                  {{ errorMessage(renameDraft.error) }}
                </p>
              </form>
              <Button
                v-else-if="entry.kind === 'directory'"
                variant="ghost"
                size="sm"
                :class="entryLabelClass"
                class="justify-start has-[>svg]:px-0"
                :title="entry.name"
                :disabled="blocked"
                @click.stop="openDirectory(entry, $event)"
              >
                <Folder class="size-4 shrink-0 text-muted-foreground" /><span
                  class="truncate"
                  >{{ entry.name }}</span
                >
              </Button>
              <span v-else :class="entryLabelClass" :title="entry.name">
                <component
                  :is="entry.kind === 'link' ? Link2 : File"
                  class="size-4 shrink-0 text-muted-foreground"
                />
                <span class="truncate">{{ entry.name }}</span>
              </span>
            </TableCell>
            <TableCell
              class="hidden px-1 text-right text-xs tabular-nums text-muted-foreground @xs/files:table-cell"
              >{{ size(entry.size) }}</TableCell
            >
            <TableCell
              class="hidden truncate px-1 text-xs text-muted-foreground @sm/files:table-cell"
              >{{ date(entry.modified) }}</TableCell
            >
            <TableCell class="px-0">
              <DropdownMenu
                :open="menuPath === entry.path"
                @update:open="setMenuOpen(entry.path, $event)"
              >
                <DropdownMenuTrigger as-child>
                  <Button
                    :data-file-actions="actionsId(entry.path)"
                    variant="ghost"
                    size="icon-sm"
                    :disabled="
                      blocked || renameDraft?.entry.path === entry.path
                    "
                    :aria-label="text('entryActions', { name: entry.name })"
                    ><MoreHorizontal class="size-4"
                  /></Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent
                  :align="menuReference ? 'start' : 'end'"
                  :reference="menuReference"
                  @close-auto-focus="keepRenameFocus($event, entry.path)"
                >
                  <DropdownMenuItem
                    v-if="
                      menuTargets(entry).length === 1 && entry.kind === 'file'
                    "
                    @select="downloadFile(entry)"
                    ><Download class="size-4" />{{
                      text("download")
                    }}</DropdownMenuItem
                  >
                  <DropdownMenuItem
                    v-if="
                      menuTargets(entry).length > 1 ||
                      entry.kind === 'directory'
                    "
                    @select="downloadZip(menuTargets(entry))"
                  >
                    <FileArchive class="size-4" />
                    {{
                      menuTargets(entry).length > 1
                        ? text("downloadZipCount", {
                            count: menuTargets(entry).length,
                          })
                        : text("downloadZip")
                    }}
                  </DropdownMenuItem>
                  <DropdownMenuItem
                    @select="setClipboard('copy', menuTargets(entry))"
                  >
                    <Copy class="size-4" />
                    {{
                      menuTargets(entry).length > 1
                        ? text("copyCount", {
                            count: menuTargets(entry).length,
                          })
                        : text("copy")
                    }}
                  </DropdownMenuItem>
                  <DropdownMenuItem @select="copyPaths(menuTargets(entry))">
                    <ClipboardCopy class="size-4" />
                    {{
                      menuTargets(entry).length > 1
                        ? text("copyPathCount", {
                            count: menuTargets(entry).length,
                          })
                        : text("copyPath")
                    }}
                  </DropdownMenuItem>
                  <DropdownMenuItem
                    @select="setClipboard('move', menuTargets(entry))"
                  >
                    <Scissors class="size-4" />
                    {{
                      menuTargets(entry).length > 1
                        ? text("cutCount", { count: menuTargets(entry).length })
                        : text("cut")
                    }}
                  </DropdownMenuItem>
                  <DropdownMenuItem
                    v-if="menuTargets(entry).length === 1"
                    @select="beginRename(entry)"
                    ><Pencil class="size-4" />{{
                      text("rename")
                    }}</DropdownMenuItem
                  >
                  <DropdownMenuSeparator />
                  <DropdownMenuItem
                    variant="destructive"
                    @select="
                      beginDialog({
                        kind: 'delete',
                        entries: menuTargets(entry),
                      })
                    "
                  >
                    <Trash2 class="size-4" />
                    {{
                      menuTargets(entry).length > 1
                        ? text("deleteCount", {
                            count: menuTargets(entry).length,
                          })
                        : text("delete")
                    }}
                  </DropdownMenuItem>
                </DropdownMenuContent>
              </DropdownMenu>
            </TableCell>
          </TableRow>
          <TableEmpty
            v-if="!displayedEntries.length && !listingError"
            :colspan="showCheckboxes ? 5 : 4"
          >
            <span v-if="listingLoading" class="inline-flex items-center gap-2"
              ><LoaderCircle class="size-4 animate-spin" />{{
                text("working")
              }}</span
            >
            <span v-else-if="listing">{{ text("empty") }}</span>
          </TableEmpty>
        </TableBody>
      </Table>
    </div>

    <Dialog :open="!!dialog" @update:open="!$event && (dialog = null)">
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{{
            text(
              dialog?.kind === "delete"
                ? "confirmDelete"
                : dialog?.kind === "create"
                  ? "newDirectory"
                  : "rename",
            )
          }}</DialogTitle>
          <DialogDescription>
            {{ target }} · {{ listing?.path }}
          </DialogDescription>
        </DialogHeader>
        <form class="space-y-4" @submit.prevent="submit">
          <template v-if="dialog?.kind === 'delete'">
            <p class="text-sm text-destructive">{{ text("deleteWarning") }}</p>
            <ul class="max-h-48 list-disc space-y-1 overflow-auto pl-5 text-sm">
              <li
                v-for="entry in dialog.entries"
                :key="entry.path"
                class="break-all"
              >
                {{ entry.path }}
              </li>
            </ul>
          </template>
          <label v-else class="block space-y-1.5 text-sm">
            <span>{{ text("name") }}</span>
            <Input v-model="nameInput" required autocomplete="off" />
          </label>
          <DialogFooter>
            <Button type="button" variant="outline" @click="dialog = null">{{
              t("common.cancel")
            }}</Button>
            <Button
              type="submit"
              :variant="dialog?.kind === 'delete' ? 'destructive' : 'default'"
              :disabled="
                busyDialog || (dialog?.kind !== 'delete' && !validName)
              "
              >{{ text(dialog?.kind === "delete" ? "delete" : "save") }}</Button
            >
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  </section>
</template>
