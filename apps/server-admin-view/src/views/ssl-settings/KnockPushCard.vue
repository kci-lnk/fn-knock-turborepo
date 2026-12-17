<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { Plus, RefreshCw, Send } from "lucide-vue-next";
import ConfigCollapsibleCard from "@admin-shared/components/ConfigCollapsibleCard.vue";
import ConfirmDangerPopover from "@admin-shared/components/common/ConfirmDangerPopover.vue";
import {
  extractErrorMessage,
  useAsyncAction,
} from "@admin-shared/composables/useAsyncAction";
import { toast } from "@admin-shared/utils/toast";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  knockPush,
  type KnockInput,
  type KnockTarget,
} from "@/lib/api/knock-push";
import type { SSLCertificateSummary } from "@/types";

const props = defineProps<{
  certificates: SSLCertificateSummary[];
  displayLabel: (certificate: SSLCertificateSummary) => string;
  formatDate: (value: string) => string;
}>();
const { t, te } = useI18n();
const text = (key: string) => t("admin.certConfig.knock." + key);
const targets = ref<KnockTarget[]>([]);
const ready = ref(false);
const failed = ref(false);
const draft = ref<KnockInput | null>(null);
const token = ref("");
const isLanIp = computed(() => {
  try {
    const raw = draft.value?.url.trim() ?? "";
    const literal = /^https:\/\/([0-9.]+)(?::[0-9]+)?(?:\/|$)/i.exec(raw)?.[1];
    if (!literal) return false;
    const url = new URL(raw);
    // Reject shorthand and octal addresses normalized to a different IP.
    if (url.hostname !== literal) return false;
    const octets = url.hostname.split(".").map(Number);
    if (octets.length !== 4 || !octets.every(Number.isInteger)) return false;
    const [a, b = -1] = octets;
    return (
      a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168)
    );
  } catch {
    return false;
  }
});
// Never carry an exception over to a newly entered endpoint.
watch(
  () => draft.value?.url,
  () => {
    if (draft.value && !draft.value.id) delete draft.value.skip_tls_verify;
  },
  { flush: "sync" },
);
const canConnect = computed(
  () => !!draft.value?.url.trim() && (!!draft.value.id || !!token.value.trim()),
);
const summary = computed(() =>
  failed.value
    ? text("failed")
    : targets.value.length
      ? t("admin.certConfig.knock.count", { count: targets.value.length })
      : text("hint"),
);
const success = new Set(["stored", "applied", "unchanged"]);
const { isPending, run } = useAsyncAction({
  onError(error) {
    const code = extractErrorMessage(error);
    toast.error(
      te("admin.certConfig.knock." + code) ? text(code) : text("failed"),
    );
  },
});

let timer: ReturnType<typeof setTimeout> | undefined;
let revision = 0;
async function refresh() {
  const request = ++revision;
  clearTimeout(timer);
  try {
    const items = await knockPush.list();
    if (request !== revision) return;
    targets.value = items;
    failed.value = false;
    if (
      items.some((item) =>
        item.subscriptions.some(
          (sub) => sub.result === "pending" || sub.retry_at > 0,
        ),
      )
    ) {
      timer = setTimeout(
        refresh,
        items.some((item) =>
          item.subscriptions.some((s) => s.result === "pending"),
        )
          ? 2500
          : 30000,
      );
    }
  } catch {
    if (request === revision) failed.value = true;
  } finally {
    ready.value = true;
  }
}
onMounted(refresh);
onUnmounted(() => {
  revision++;
  clearTimeout(timer);
});
function edit(target?: KnockTarget) {
  token.value = "";
  draft.value = {
    id: target?.id,
    name: target?.name ?? "",
    url: target?.url ?? "",
    skip_tls_verify: target?.skip_tls_verify,
    certificate_ids:
      target?.subscriptions
        .map((s) => s.source_id)
        .filter((id) => props.certificates.some((c) => c.id === id)) ?? [],
  };
}
function close() {
  draft.value = null;
  token.value = "";
}
function submit(test: boolean) {
  if (!draft.value) return;
  const input = { ...draft.value, token: token.value.trim() || undefined };
  void run(async () => {
    if (test) {
      await knockPush.test(input);
      toast.success(text("connected"));
    } else {
      await knockPush.save(input);
      close();
      toast.success(text("queued"));
      await refresh();
    }
  });
}
async function remove(id: string) {
  await run(async () => {
    await knockPush.remove(id);
    await refresh();
  });
}
function push(id: string, stream: string) {
  void run(async () => {
    await knockPush.push(id, stream);
    toast.success(text("queued"));
    await refresh();
  });
}
function label(id: string) {
  const cert = props.certificates.find((c) => c.id === id);
  return cert ? props.displayLabel(cert) : id;
}
</script>

<template>
  <ConfigCollapsibleCard
    :title="text('title')"
    :ready="ready"
    :configured="targets.length > 0"
    :edit-label="t('admin.certConfig.externalManage')"
    card-class="dynamic-white-cert-card"
    expanded-content-class="p-4 sm:p-5"
  >
    <template #summary>{{ summary }}</template>
    <template #default="{ collapse }">
      <div class="grid min-w-0 gap-4">
        <div class="flex flex-wrap items-center justify-between gap-3">
          <div class="grid gap-1">
            <h3 class="font-semibold text-sm">{{ text("title") }}</h3>
            <p class="text-xs text-muted-foreground">{{ text("hint") }}</p>
          </div>
          <div class="flex items-center gap-2">
            <Button
              size="sm"
              variant="outline"
              :disabled="isPending"
              :aria-label="text('refresh')"
              @click="refresh"
              ><RefreshCw class="size-4"
            /></Button>
            <Button
              v-if="!draft"
              size="sm"
              :disabled="isPending"
              @click="edit()"
              ><Plus class="size-4" />{{ text("add") }}</Button
            >
            <Button
              size="sm"
              variant="ghost"
              :disabled="isPending"
              @click="
                close();
                collapse();
              "
              >{{ t("admin.certConfig.externalLanClose") }}</Button
            >
          </div>
        </div>
        <p v-if="failed" role="alert" class="text-sm text-destructive">
          {{ text("failed") }}
        </p>
        <form
          v-if="draft"
          class="grid gap-4 rounded-lg border p-4"
          @submit.prevent="submit(false)"
        >
          <div class="grid gap-3 sm:grid-cols-[minmax(130px,1fr)_2fr]">
            <div class="grid gap-2">
              <Label for="knock-name">{{ text("name") }}</Label>
              <Input
                id="knock-name"
                v-model="draft.name"
                required
                maxlength="80"
                :disabled="isPending"
              />
            </div>
            <div class="grid gap-2">
              <Label for="knock-url">{{
                t("admin.certConfig.externalUrlLabel")
              }}</Label>
              <Input
                id="knock-url"
                v-model="draft.url"
                type="url"
                placeholder="https://knock.example.com/__certificates__/…"
                required
                :disabled="isPending || !!draft.id"
              />
            </div>
          </div>
          <div class="grid gap-2">
            <Label for="knock-token">Token</Label>
            <Input
              id="knock-token"
              v-model="token"
              type="password"
              autocomplete="new-password"
              :placeholder="draft.id ? text('keep') : 'fnk_cert_…'"
              :required="!draft.id"
              :disabled="isPending"
            />
          </div>
          <div v-if="isLanIp" class="grid gap-1.5 rounded-md border p-3">
            <label class="flex items-center gap-2 text-sm font-medium">
              <input
                id="knock-skip-tls"
                v-model="draft.skip_tls_verify"
                type="checkbox"
                class="size-4 shrink-0 accent-primary"
                :disabled="isPending"
                aria-describedby="knock-skip-tls-note"
              />
              {{ text("skipTls") }}
            </label>
            <p
              id="knock-skip-tls-note"
              class="pl-6 text-xs leading-5"
              :class="
                draft.skip_tls_verify
                  ? 'text-amber-700 dark:text-amber-400'
                  : 'text-muted-foreground'
              "
            >
              {{ text("skipTlsNote") }}
            </p>
          </div>
          <fieldset class="grid gap-2" :disabled="isPending">
            <legend class="mb-2 text-sm font-medium">
              {{ text("choose") }}
            </legend>
            <p
              v-if="!certificates.length"
              class="text-sm text-muted-foreground"
            >
              {{ text("empty") }}
            </p>
            <div
              v-else
              class="max-h-56 divide-y overflow-y-auto rounded-md border"
            >
              <label
                v-for="cert in certificates"
                :key="cert.id"
                class="flex cursor-pointer items-center gap-3 p-3 text-sm hover:bg-muted/50"
              >
                <input
                  v-model="draft.certificate_ids"
                  type="checkbox"
                  :value="cert.id"
                  class="size-4 shrink-0 accent-primary"
                />
                <span class="break-all">{{ displayLabel(cert) }}</span>
                <span
                  v-if="cert.primary_domain"
                  class="ml-auto text-xs text-muted-foreground break-all"
                  >{{ cert.primary_domain }}</span
                >
              </label>
            </div>
          </fieldset>
          <p class="text-xs leading-5 text-muted-foreground">
            {{ text("notice") }}
          </p>
          <div class="flex flex-wrap justify-end gap-2">
            <Button
              type="button"
              variant="ghost"
              :disabled="isPending"
              @click="close"
              >{{ t("common.cancel") }}</Button
            >
            <Button
              type="button"
              variant="outline"
              :disabled="isPending || !canConnect"
              @click="submit(true)"
              >{{ text("test") }}</Button
            >
            <Button
              type="submit"
              :disabled="
                isPending ||
                !canConnect ||
                !draft.name.trim() ||
                !draft.certificate_ids.length
              "
              ><Send class="size-4" />{{ text("save") }}</Button
            >
          </div>
        </form>
        <article
          v-for="item in targets"
          :key="item.id"
          class="min-w-0 rounded-lg border"
        >
          <header
            class="flex flex-wrap items-center justify-between gap-3 border-b bg-muted/20 p-3"
          >
            <div class="min-w-0">
              <h4 class="break-words text-sm font-semibold">{{ item.name }}</h4>
              <p class="break-all text-xs text-muted-foreground">
                {{ item.url }}
              </p>
              <p
                v-if="item.skip_tls_verify"
                class="mt-1 text-xs text-amber-700 dark:text-amber-400"
              >
                {{ text("tlsSkipped") }}
              </p>
            </div>
            <div class="flex items-center gap-1">
              <Button
                size="sm"
                variant="outline"
                :disabled="!!draft || isPending"
                @click="edit(item)"
                >{{ t("admin.certConfig.externalLanEdit") }}</Button
              >
              <ConfirmDangerPopover
                :title="text('remove')"
                :description="text('retain')"
                :confirm-text="text('remove')"
                :on-confirm="() => remove(item.id)"
                :loading="isPending"
              >
                <template #trigger
                  ><Button
                    size="sm"
                    variant="ghost"
                    class="text-destructive"
                    :disabled="!!draft || isPending"
                    >{{ text("remove") }}</Button
                  ></template
                >
              </ConfirmDangerPopover>
            </div>
          </header>
          <div class="divide-y">
            <div
              v-for="sub in item.subscriptions"
              :key="sub.stream"
              class="flex flex-wrap items-center gap-3 p-3"
            >
              <div class="min-w-0 flex-1 text-sm">
                <div class="break-all">{{ label(sub.source_id) }}</div>
                <div
                  class="text-xs leading-5"
                  :class="
                    success.has(sub.result)
                      ? 'text-emerald-700 dark:text-emerald-400'
                      : sub.result === 'pending'
                        ? 'text-muted-foreground'
                        : 'text-destructive'
                  "
                >
                  {{ text(sub.result) }}
                </div>
                <p v-if="sub.updated_at" class="text-xs text-muted-foreground">
                  {{ formatDate(sub.updated_at) }}
                  <span v-if="sub.retry_at"
                    >{{ text("retry") }}
                    {{
                      formatDate(new Date(sub.retry_at * 1000).toISOString())
                    }}</span
                  >
                </p>
              </div>
              <Button
                variant="outline"
                size="sm"
                :disabled="
                  isPending ||
                  sub.result === 'pending' ||
                  sub.result === 'missing'
                "
                @click="push(item.id, sub.stream)"
                >{{ text("push") }}</Button
              >
            </div>
          </div>
        </article>
      </div>
    </template>
  </ConfigCollapsibleCard>
</template>
