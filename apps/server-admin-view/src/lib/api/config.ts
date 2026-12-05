import type {
  components as ApiContractComponents,
  operations as ApiContractOperations,
} from "@fn-knock/api-contract";
import { apiClient } from "./client";
import { configCoreApi } from "./config-core-api";
import { configHostMappingStaticApi } from "./config-host-mapping-static-api";
import { configProxyApi } from "./config-proxy-api";
import {
  configStreamApi,
  STREAM_MAPPING_LEGACY_REPAIR_REQUIRED_CODE,
} from "./config-stream-api";

export const ConfigAPI = {
  ...configCoreApi,
  ...configHostMappingStaticApi,
  ...configProxyApi,
  ...configStreamApi,
};

export { STREAM_MAPPING_LEGACY_REPAIR_REQUIRED_CODE };
export type {
  AdvancedAuthDetails,
  HostMappingBasicAuthProbeResult,
} from "./config-proxy-api";
export type {
  StreamBypassPolicy,
  StreamProbeResult,
  StreamServiceCatalog,
  StreamServiceDescriptor,
  StreamServiceProfile,
} from "./config-stream-api";
export type {
  StaticPathBrowseEntry,
  StaticPathBrowseResult,
  StaticPathProbeErrorCode,
  StaticPathProbeResult,
  StaticPathProbeTargetType,
} from "./config-host-mapping-static-api";
export type {
  RevisionedConfig,
  RevisionedHostMappingCatalog,
  RevisionedHostMappings,
} from "./config-revisions";

export type {
  AppConfig,
  AppearanceConfig,
  AuthAccount,
  AuthCredentialSettings,
  AuthLoginMode,
  AuthLoginModePreview,
  AuthLoginModeStatus,
  AutoHttpsConfig,
  AutoHttpsDetails,
  BackupDirectoryFilesPayload,
  DashboardDisplayConfig,
  DnsmasqInstallState,
  DnsmasqStatus,
  DockerAdminBootstrapState,
  FnKnockBackupExportToDirectoryResult,
  FnKnockBackupImportArchiveRequest,
  FnKnockBackupImportResult,
  FnosNetworkTuningStatus,
  FnosNetworkTuningUpdatePayload,
  FnosConnectWafDetails,
  FnosPortIconHijackConfig,
  FnosShareBypassConfig,
  GatewayHostResponseDetails,
  GatewayLoggingConfig,
  GatewayPortalConfig,
  GatewayProxyHeadersDetails,
  GatewayProxyProtocolConfig,
  GatewaySettings,
  GatewayVisibilityDetails,
  HostMapping,
  HostMappingBasicAuth,
  HostMappingGroup,
  HostMappingRefreshSummary,
  LocaleConfig,
  LdapBinding,
  LdapProviderCatalogItem,
  LdapProviderView,
  OIDCBinding,
  OIDCProviderCatalogItem,
  OIDCProviderView,
  PasskeyCredential,
  ProtocolMappingFeatureConfig,
  ProxyMapping,
  ProxyProtocolForce,
  ReverseProxySubmode,
  RuntimeCapabilities,
  RuntimeProfile,
  SharedDataFileEntry,
  SmartConnectConfig,
  SmartConnectDetails,
  SSLConfig,
  SSLSharedFilesPayload,
  SSLStatus,
  StreamMapping,
  SubdomainModeConfig,
  TOTPCredential,
  TOTPCredentialImportSummary,
  TOTPSubdomainAccess,
  TOTPAccessScope,
  UrlMetadataPreview,
} from "../../types";

export {
  SystemAPI,
  type AccessEntryInfo,
  type RunModePromptPreferences,
  type SystemClockIssue,
  type SystemClockIssueCode,
  type SystemClockStatus,
} from "./system";

export type UpdateStatusPayload =
  ApiContractComponents["schemas"]["UpdateStatusData"];
export type UpdateDownloadStatus = UpdateStatusPayload["download"]["status"];
export type UpdateLatestPayload =
  ApiContractComponents["schemas"]["UpdateLatestData"];
export type UpdateConfirmPayload =
  ApiContractComponents["schemas"]["UpdateConfirmData"];

type UpdateStatusResponse =
  ApiContractOperations["get_api_admin_update_status"]["responses"][200]["content"]["application/json"];
type UpdateCheckResponse =
  ApiContractOperations["post_api_admin_update_check"]["responses"][200]["content"]["application/json"];
type UpdateCheckAndDownloadResponse =
  ApiContractOperations["post_api_admin_update_check_and_download"]["responses"][200]["content"]["application/json"];
type UpdateDownloadResponse =
  ApiContractOperations["post_api_admin_update_download"]["responses"][200]["content"]["application/json"];
type UpdateInstallResponse =
  ApiContractOperations["post_api_admin_update_install"]["responses"][200]["content"]["application/json"];
type UpdateConfirmResponse =
  ApiContractOperations["get_api_admin_update_confirm"]["responses"][200]["content"]["application/json"];

export const UpdateAPI = {
  async getStatus(cacheBust = false): Promise<UpdateStatusPayload> {
    const res = await apiClient.get("/update/status", {
      params: cacheBust ? { _fn_knock_update_probe: Date.now() } : undefined,
    });
    const payload = res.data as UpdateStatusResponse;
    return payload.data;
  },
  async checkNow(): Promise<UpdateStatusPayload> {
    const res = await apiClient.post("/update/check");
    const payload = res.data as UpdateCheckResponse;
    return payload.data;
  },
  async checkAndDownload(): Promise<UpdateCheckAndDownloadResponse> {
    const res = await apiClient.post("/update/check-and-download");
    return res.data;
  },
  async startDownload(): Promise<UpdateDownloadResponse> {
    const res = await apiClient.post("/update/download");
    return res.data;
  },
  async startInstall(): Promise<UpdateInstallResponse> {
    const res = await apiClient.post("/update/install");
    return res.data;
  },
  async consumeConfirm(): Promise<UpdateConfirmPayload | null> {
    const res = await apiClient.get("/update/confirm");
    const payload = res.data as UpdateConfirmResponse;
    return payload.data;
  },
};
