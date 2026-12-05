<script setup lang="ts">
import { computed, nextTick, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import {
  ArrowUp,
  File,
  Folder,
  Link2,
  LoaderCircle,
  MoreHorizontal,
  RefreshCcw,
  Upload,
  X,
} from "lucide-vue-next";
import { Button } from "@/components/ui/button";
import {
  Breadcrumb,
  BreadcrumbItem,
  BreadcrumbList,
  BreadcrumbPage,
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
  selected,
  selectedEntries,
  issues,
  successes,
  completedItems,
  operation,
  availableClipboard,
  load,
  setSelected,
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
} = props.controller;
const input = ref<HTMLInputElement>();
const pathInput = ref("");
const pathEditing = ref(false);
const nameInput = ref("");
const dialog = ref<
  | { kind: "create" }
  | { kind: "rename"; entry: TerminalFileEntry }
  | { kind: "retry"; issue: TerminalFileIssue }
  | { kind: "delete"; entries: TerminalFileEntry[] }
  | null
>(null);

const displayedEntries = computed(() => listing.value?.entries ?? []);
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
const validName = computed(
  () =>
    !!nameInput.value &&
    nameInput.value !== "." &&
    nameInput.value !== ".." &&
    !nameInput.value.includes("/") &&
    !nameInput.value.includes("\0") &&
    new TextEncoder().encode(nameInput.value).length <= 255,
);

watch(
  () => listing.value?.path,
  (path) => {
    pathInput.value = path ?? "";
    if (!path) dialog.value = null;
  },
);
watch(
  () => props.target,
  () => {
    dialog.value = null;
    pathEditing.value = false;
  },
);

function selectAll(value: boolean | "indeterminate") {
  // A single update keeps selection cheap even in a large directory.
  selected.value = new Set(
    value === true ? displayedEntries.value.map(({ path }) => path) : [],
  );
}

async function goToPath() {
  if (operation.value) return;
  if (pathInput.value.startsWith("/")) {
    pathEditing.value = false;
    await load(pathInput.value);
  }
}

function beginDialog(value: NonNullable<typeof dialog.value>) {
  nameInput.value =
    value.kind === "rename"
      ? value.entry.name
      : value.kind === "retry"
        ? (value.issue.path.split("/").pop() ?? "")
        : "";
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
    case "rename":
      await rename(current.entry, nameInput.value);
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

function downloadFile(entry: TerminalFileEntry) {
  const url = download(entry);
  if (!url) return;
  const link = document.createElement("a");
  link.href = url;
  link.download = entry.name;
  document.body.append(link);
  link.click();
  link.remove();
}

async function editPath() {
  pathInput.value = listing.value?.path ?? "";
  pathEditing.value = true;
  await nextTick();
  document.getElementById("terminal-files-path")?.focus();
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
      <form
        v-if="pathEditing"
        class="flex items-center gap-1"
        @submit.prevent="goToPath"
      >
        <Input
          id="terminal-files-path"
          v-model="pathInput"
          class="h-8 min-w-0 text-xs"
          :aria-label="text('path')"
          placeholder="/"
          required
        />
        <Button
          size="sm"
          type="submit"
          :disabled="!pathInput.startsWith('/') || !!operation"
          >{{ text("go") }}</Button
        >
        <Button
          variant="ghost"
          size="icon-sm"
          type="button"
          :aria-label="text('close')"
          @click="pathEditing = false"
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
                :class="item.path === listing?.path ? 'flex-1' : 'max-w-[42%]'"
              >
                <BreadcrumbPage
                  v-if="item.path === listing?.path"
                  class="block min-w-0 truncate"
                  :title="item.path"
                  >{{ item.name }}</BreadcrumbPage
                >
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
          size="sm"
          class="h-8 shrink-0 text-xs"
          :disabled="!!operation"
          :title="listing?.path || text('path')"
          @click="editPath"
          >{{ text("path") }}</Button
        >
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
      </div>
      <div
        v-if="availableClipboard"
        class="flex flex-wrap items-center gap-1 rounded-md border border-border bg-muted/30 p-1.5"
      >
        <span class="min-w-0 flex-1 text-xs">{{
          text(
            availableClipboard.action === "move" ? "cutReady" : "copyReady",
            { count: availableClipboard.entries.length },
          )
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
      v-if="issues.length || successes"
      class="max-h-32 shrink-0 overflow-y-auto border-b border-border/70 px-3 py-2 text-xs"
      role="status"
    >
      <details v-if="successes" class="text-muted-foreground">
        <summary class="cursor-pointer">
          {{ text("completed", { count: successes }) }}
        </summary>
        <ul class="space-y-1 break-all pt-1">
          <li v-for="(path, index) in completedItems" :key="index">
            {{ path }}
          </li>
        </ul>
      </details>
      <div
        v-for="issue in issues"
        :key="`${issue.path}:${issue.code}`"
        class="flex min-w-0 items-start gap-2 py-1"
      >
        <div class="min-w-0 flex-1">
          <p v-if="issue.path" class="truncate font-medium" :title="issue.path">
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
      class="min-h-0 flex-1 overflow-auto overscroll-contain px-1.5"
      :aria-busy="listingLoading"
    >
      <Table class="table-fixed">
        <TableHeader>
          <TableRow>
            <TableHead class="w-8 px-1">
              <Checkbox
                :model-value="selectionState"
                :disabled="blocked || !displayedEntries.length"
                :aria-label="text('selectAll')"
                @update:model-value="selectAll"
              />
            </TableHead>
            <TableHead class="px-1">{{ text("name") }}</TableHead>
            <TableHead
              class="hidden w-16 px-1 text-right @xs/files:table-cell"
              >{{ text("size") }}</TableHead
            >
            <TableHead class="hidden w-[7rem] px-1 @sm/files:table-cell">{{
              text("modified")
            }}</TableHead>
            <TableHead class="w-8 px-0"
              ><span class="sr-only">{{ text("actions") }}</span></TableHead
            >
          </TableRow>
        </TableHeader>
        <TableBody>
          <TableRow
            v-for="entry in displayedEntries"
            :key="entry.path"
            :data-state="selected.has(entry.path) ? 'selected' : undefined"
          >
            <TableCell class="px-1">
              <Checkbox
                :model-value="selected.has(entry.path)"
                :disabled="blocked"
                :aria-label="text('selectEntry', { name: entry.name })"
                @update:model-value="setSelected(entry.path, $event === true)"
              />
            </TableCell>
            <TableCell class="min-w-0 px-1 py-1.5">
              <Button
                v-if="entry.kind === 'directory'"
                variant="ghost"
                size="sm"
                class="h-8 w-full min-w-0 justify-start gap-1.5 px-0 text-xs"
                :title="entry.name"
                :disabled="blocked"
                @click="load(entry.path)"
              >
                <Folder class="size-4 shrink-0 text-muted-foreground" /><span
                  class="truncate"
                  >{{ entry.name }}</span
                >
              </Button>
              <span
                v-else
                class="flex min-w-0 items-center gap-1.5 text-xs"
                :title="entry.name"
              >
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
              <DropdownMenu>
                <DropdownMenuTrigger as-child>
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    :disabled="blocked"
                    :aria-label="text('entryActions', { name: entry.name })"
                    ><MoreHorizontal class="size-4"
                  /></Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end">
                  <DropdownMenuItem
                    v-if="entry.kind === 'file'"
                    @select="downloadFile(entry)"
                    >{{ text("download") }}</DropdownMenuItem
                  >
                  <DropdownMenuItem @select="setClipboard('copy', [entry])">{{
                    text("copy")
                  }}</DropdownMenuItem>
                  <DropdownMenuItem @select="setClipboard('move', [entry])">{{
                    text("cut")
                  }}</DropdownMenuItem>
                  <DropdownMenuItem
                    @select="beginDialog({ kind: 'rename', entry })"
                    >{{ text("rename") }}</DropdownMenuItem
                  >
                  <DropdownMenuSeparator />
                  <DropdownMenuItem
                    variant="destructive"
                    @select="beginDialog({ kind: 'delete', entries: [entry] })"
                    >{{ text("delete") }}</DropdownMenuItem
                  >
                </DropdownMenuContent>
              </DropdownMenu>
            </TableCell>
          </TableRow>
          <TableEmpty
            v-if="!displayedEntries.length && !listingError"
            :colspan="5"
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
