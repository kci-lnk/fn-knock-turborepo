import { useTerminalAccessStore } from "@/store/terminal-access";
import NProgress from "nprogress";
import { createRouter, createWebHashHistory } from "vue-router";
import Layout from "../views/Layout.vue";
import { useConfigStore } from "../store/config";
import { useDockerAdminAuthStore } from "../store/dockerAdminAuth";
import { pinia } from "../store";
import { isRouteNavigating, pendingNavPath } from "./navigation-state";
import { toast } from "@admin-shared/utils/toast";
import { browserT } from "@fn-knock/i18n/vue/admin";
import {
  isAnySubdomainRoutingMode,
  isReverseProxySubdomainMode,
} from "../lib/reverse-proxy-submode";
import { isProtocolMappingVisible } from "../lib/protocol-mapping-visibility";
import { resolveRuntimeCapabilityRedirect } from "./runtime-access";
import {
  claimChunkReload,
  isDynamicImportFailure,
  replaceWithUpdatedApplication,
} from "../lib/update-reload";

NProgress.configure({
  barSelector: ".bar",
  showSpinner: false,
  minimum: 0.12,
  easing: "ease",
  speed: 420,
  template: '<div class="bar" aria-hidden="true"><div class="peg"></div></div>',
  trickleSpeed: 160,
});

const router = createRouter({
  history: createWebHashHistory(),
  routes: [
    {
      path: "/",
      component: Layout,
      children: [
        {
          path: "",
          name: "Dashboard",
          component: () => import("../views/Dashboard.vue"),
        },
        {
          path: "dashboard",
          redirect: "/",
        },
        {
          path: "whitelist",
          redirect: (to) => ({
            path: "/sessions",
            query: { ...to.query, tab: "ip-whitelist" },
          }),
        },
        {
          path: "proxy",
          name: "ReverseProxy",
          component: () => import("../views/ReverseProxy.vue"),
        },
        {
          path: "mappings",
          name: "MappingManagement",
          component: () => import("../views/MappingManagement.vue"),
        },
        {
          path: "subdomains",
          redirect: (to) => ({
            path: "/mappings",
            query: { ...to.query, tab: "subdomain" },
          }),
        },
        {
          path: "subdomains/panel-sync",
          name: "PanelSync",
          component: () => import("../views/PanelSync.vue"),
        },
        {
          path: "subdomains/:host/advanced-auth",
          name: "SubdomainAdvancedAuth",
          component: () =>
            import("../views/subdomain-proxy/SubdomainAdvancedAuth.vue"),
        },
        {
          path: "subdomains/:host/deep-monitor",
          name: "DeepMonitor",
          component: () => import("../views/DeepMonitor.vue"),
        },
        {
          path: "subdomains/:host/paths",
          name: "SubdomainPaths",
          component: () =>
            import("../views/system-settings/GatewayLocationsSettings.vue"),
        },
        {
          path: "streams",
          redirect: (to) => ({
            path: "/mappings",
            query: { ...to.query, tab: "protocol" },
          }),
        },
        {
          path: "streams/:protocol/:port/bypass-policy",
          name: "StreamBypassPolicy",
          component: () =>
            import("../views/stream-mappings/StreamBypassPolicy.vue"),
        },
        {
          path: "ssl",
          name: "SSLSettings",
          component: () => import("../views/SSLSettings.vue"),
        },
        {
          path: "mode",
          name: "RunMode",
          component: () =>
            import("../views/system-settings/RunModeSettings.vue"),
        },
        {
          path: "auth",
          name: "AuthSettings",
          component: () => import("../views/AuthSettings.vue"),
        },
        {
          path: "auth/passkeys/:totpId",
          name: "PasskeySettings",
          component: () => import("../views/PasskeySettings.vue"),
        },
        {
          path: "auth/external-providers",
          name: "ExternalProviderSettings",
          component: () => import("../views/OIDCProviderSettings.vue"),
        },
        {
          path: "auth/oidc-providers",
          redirect: "/auth/external-providers",
        },
        {
          path: "events",
          name: "EventCenter",
          component: () => import("../views/EventCenter.vue"),
        },
        {
          path: "ssh-security",
          name: "SSHSecurity",
          component: () => import("../views/SSHSecurity.vue"),
        },
        {
          path: "logs",
          redirect: "/events",
        },
        {
          path: "request-analysis",
          name: "RequestAnalysis",
          component: () => import("../views/RequestAnalysis.vue"),
        },
        {
          path: "traces/:trace_id",
          name: "TraceDetails",
          component: () => import("../views/TraceDetails.vue"),
        },
        {
          path: "request-logs",
          redirect: (to) => ({
            path: "/request-analysis",
            query: { ...to.query, tab: "logs" },
          }),
        },
        {
          path: "deep-monitor",
          redirect: (to) => {
            const host =
              typeof to.query.host === "string" ? to.query.host.trim() : "";
            return host
              ? `/subdomains/${encodeURIComponent(host)}/deep-monitor`
              : "/mappings?tab=subdomain";
          },
        },
        {
          path: "waf-logs",
          redirect: (to) => ({
            path: "/request-analysis",
            query: { ...to.query, tab: "waf" },
          }),
        },
        {
          path: "system",
          name: "SystemSettings",
          component: () => import("../views/SystemSettings.vue"),
        },
        {
          path: "system/session-expiration",
          name: "SessionExpirationSettings",
          component: () =>
            import("../views/system-settings/SessionExpirationPage.vue"),
        },
        {
          path: "system/backup-email",
          name: "BackupEmailSettings",
          component: () => import("../views/system-settings/BackupEmailPage.vue"),
        },
        {
          path: "system/scanner-path-whitelist",
          name: "ScannerPathWhitelistSettings",
          component: () =>
            import("../views/system-settings/ScannerPathWhitelistSettings.vue"),
        },
        {
          path: "system/gateway-visibility",
          name: "GatewayVisibilitySettings",
          component: () =>
            import("../views/system-settings/GatewayVisibilitySettings.vue"),
        },
        {
          path: "system/gateway-portal",
          name: "GatewayPortalSettings",
          component: () =>
            import("../views/system-settings/GatewayPortalSettings.vue"),
        },
        {
          path: "system/gateway-proxy-headers",
          name: "GatewayProxyHeadersSettings",
          component: () =>
            import("../views/system-settings/GatewayProxyHeadersSettings.vue"),
        },
        {
          path: "system/gateway-http3",
          name: "GatewayHttp3Settings",
          component: () =>
            import("../views/system-settings/GatewayHttp3Settings.vue"),
        },
        {
          path: "system/gateway-proxy-protocol",
          name: "GatewayProxyProtocolSettings",
          component: () =>
            import("../views/system-settings/GatewayProxyProtocolSettings.vue"),
        },
        {
          path: "system/gateway-host-response",
          name: "GatewayHostResponseSettings",
          component: () =>
            import("../views/system-settings/GatewayHostResponseSettings.vue"),
        },
        {
          path: "system/web-terminal",
          name: "WebTerminalSettings",
          component: () =>
            import("../views/system-settings/WebTerminalSettings.vue"),
        },
        {
          path: "system/smart-connect",
          name: "SmartConnectSettings",
          component: () =>
            import("../views/system-settings/SmartConnectSettings.vue"),
        },
        {
          path: "system/sidebar-menu-order",
          name: "SidebarMenuOrderSettings",
          component: () =>
            import("../views/system-settings/SidebarMenuOrderSettings.vue"),
        },
        {
          path: "system/fnos-ipv6-recovery",
          name: "FnosIpv6Recovery",
          component: () =>
            import("../views/system-settings/FnosIpv6Recovery.vue"),
        },
        {
          path: "system/fnos-certificate-sync",
          name: "FnosCertificateSyncSettings",
          component: () =>
            import("../views/system-settings/FnosCertificateSyncSettings.vue"),
        },
        {
          path: "sessions",
          name: "SessionManagement",
          component: () => import("../views/SessionManagement.vue"),
        },
        {
          path: "sessions/mobility/:id",
          name: "SessionMobility",
          component: () =>
            import("../views/session-management/mobility/SessionMobilityPage.vue"),
        },
        {
          path: "terminal",
          name: "WebTerminal",
          component: () => import("../views/WebTerminal.vue"),
        },
        {
          path: "tunnel",
          name: "IntranetTunnel",
          component: () => import("../views/Tunnel.vue"),
        },
        {
          path: "tunnel/frp/instances/new",
          name: "FrpcInstanceCreate",
          component: () => import("../views/tunnel/frp/FrpcInstancePage.vue"),
        },
        {
          path: "tunnel/frp/instances/:id",
          name: "FrpcInstanceDetail",
          component: () => import("../views/tunnel/frp/FrpcInstancePage.vue"),
        },
        {
          path: "ddns",
          name: "DDNSManagement",
          component: () => import("../views/DDNSManagement.vue"),
        },
        {
          path: "wol",
          name: "WOLManagement",
          component: () => import("../views/WOLManagement.vue"),
        },
      ],
    },
  ],
});

router.beforeEach(async (to, from) => {
  const isPageNavigation = to.fullPath !== from.fullPath;

  if (isPageNavigation) {
    isRouteNavigating.value = true;
    NProgress.start();
  }

  const dockerAdminAuthStore = useDockerAdminAuthStore(pinia);
  if (!dockerAdminAuthStore.isBootstrapped) {
    try {
      await dockerAdminAuthStore.bootstrap();
    } catch (error) {
      console.error("Failed to bootstrap docker admin auth in router", error);
      return true;
    }
  }

  if (dockerAdminAuthStore.isEnabled && !dockerAdminAuthStore.isAuthenticated) {
    return true;
  }

  if (to.name === "WebTerminal" || to.name === "WebTerminalSettings") {
    const access = useTerminalAccessStore(pinia);
    try {
      await access.refresh();
    } catch {
      // The page stays locked and offers retry when the status cannot be loaded.
    }
    if (
      access.restricted ||
      (to.name === "WebTerminal" && access.isCurrent && !access.status?.enabled)
    )
      return { path: "/system", query: { tab: "features" } };
  }

  if (
    to.path !== "/" &&
    to.path !== "/dashboard" &&
    to.path !== "/mappings" &&
    to.path !== "/streams" &&
    !to.path.startsWith("/streams/") &&
    to.path !== "/proxy" &&
    to.path !== "/subdomains" &&
    !to.path.startsWith("/subdomains/") &&
    to.path !== "/terminal" &&
    to.path !== "/wol" &&
    to.path !== "/ssh-security" &&
    to.path !== "/tunnel" &&
    !to.path.startsWith("/tunnel/") &&
    to.path !== "/system/smart-connect" &&
    to.name !== "FnosIpv6Recovery" &&
    to.path !== "/system/fnos-certificate-sync"
  ) {
    return true;
  }

  const configStore = useConfigStore(pinia);
  if (!configStore.config) {
    await configStore.loadConfig();
  }

  if (configStore.config?.run_type === 0 && to.name !== "FnosIpv6Recovery") {
    if (to.path === "/terminal") {
      return true;
    }
    if (to.path !== "/wol") {
      return "/sessions?tab=ip-whitelist";
    }
  }

  const isSubdomainRoutingMode = isAnySubdomainRoutingMode(configStore.config);

  if (to.path === "/proxy" && configStore.config?.run_type === 1) {
    if (isReverseProxySubdomainMode(configStore.config)) {
      return "/mappings?tab=subdomain";
    }
    return true;
  }

  if (to.path === "/proxy") {
    return isSubdomainRoutingMode
      ? "/mappings?tab=subdomain"
      : "/sessions?tab=ip-whitelist";
  }

  if (to.path === "/mappings" && !isSubdomainRoutingMode) {
    return configStore.config?.run_type === 1
      ? "/proxy"
      : "/sessions?tab=ip-whitelist";
  }

  if (
    (to.path === "/subdomains" || to.path.startsWith("/subdomains/")) &&
    !isSubdomainRoutingMode
  ) {
    return configStore.config?.run_type === 1
      ? "/proxy"
      : "/sessions?tab=ip-whitelist";
  }

  if (to.path.startsWith("/streams/") && !isSubdomainRoutingMode) {
    return configStore.config?.run_type === 1
      ? "/proxy"
      : "/sessions?tab=ip-whitelist";
  }

  if (
    to.path.startsWith("/streams/") &&
    !isProtocolMappingVisible(configStore.config)
  ) {
    return "/mappings?tab=subdomain";
  }

  if (
    (to.path === "/tunnel" || to.path.startsWith("/tunnel/")) &&
    (configStore.config?.run_type !== 1 ||
      (!configStore.canUseFrpc && !configStore.canUseCloudflared))
  ) {
    return "/system";
  }

  const runtimeCapabilityRedirect = resolveRuntimeCapabilityRedirect(to.path, {
    canUseSshSecurity: configStore.canUseSshSecurity,
    sshSecurityEnabled: configStore.config?.ssh_security?.enabled === true,
    canUseSmartConnect: configStore.canUseSmartConnect,
    isFpkDeployment: configStore.isFpkDeployment,
    canUseFnosCertificateSync: configStore.canUseFnosCertificateSync,
    wolEnabled: configStore.config?.wol_feature?.enabled === true,
  });
  if (runtimeCapabilityRedirect) {
    return runtimeCapabilityRedirect;
  }

  return true;
});

router.afterEach(() => {
  isRouteNavigating.value = false;
  pendingNavPath.value = null;
  NProgress.done();
});

router.onError((error) => {
  isRouteNavigating.value = false;
  pendingNavPath.value = null;
  NProgress.done();

  let reloadStorage: Storage | null = null;
  try {
    reloadStorage = window.sessionStorage;
  } catch {
    // The cache-busting query parameter still guards against reload loops.
  }
  if (!isDynamicImportFailure(error)) return;
  if (!claimChunkReload(window.location.href, reloadStorage)) {
    toast.error(browserT("admin.route.loadFailedRetry"));
    return;
  }
  toast.info(browserT("admin.route.cacheExpired"));
  window.setTimeout(() => {
    replaceWithUpdatedApplication("chunk");
  }, 120);
});

export default router;
