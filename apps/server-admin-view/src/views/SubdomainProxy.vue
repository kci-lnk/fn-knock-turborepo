<script setup lang="ts">
import P2pApplicationDialog from "./subdomain-proxy/P2pApplicationDialog.vue";
import SubdomainProxyDialogs from "./subdomain-proxy/SubdomainProxyDialogs.vue";
import SubdomainBatchActionDialogs from "./subdomain-proxy/SubdomainBatchActionDialogs.vue";
import SubdomainProxyOverview from "./subdomain-proxy/SubdomainProxyOverview.vue";
import { useSubdomainProxyPage } from "./subdomain-proxy/useSubdomainProxyPage";

const controller = useSubdomainProxyPage();
</script>

<template>
  <div class="space-y-6">
    <SubdomainProxyOverview :controller="controller.overview" />
    <P2pApplicationDialog />
    <SubdomainProxyDialogs :controller="controller.dialogs" />
    <SubdomainBatchActionDialogs :controller="controller.dialogs" />
  </div>
</template>
