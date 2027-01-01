<script setup lang="ts">
import { Dialog, DialogContent } from "@/components/ui/dialog";
import P2pMonitor from "./P2pMonitor.vue";
import { useP2pActivity } from "./useP2pActivity";

const activity = useP2pActivity();
</script>

<template>
  <Dialog v-if="activity" v-model:open="activity.open.value">
    <DialogContent
      @close-auto-focus="activity.restoreFocus"
      class="max-h-[90dvh] gap-4 overflow-y-auto p-4 sm:max-w-5xl sm:p-6"
    >
      <P2pMonitor v-if="activity.selected.value" />
    </DialogContent>
  </Dialog>
</template>
