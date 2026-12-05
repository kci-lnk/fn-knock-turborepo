import type {
  components as ApiContractComponents,
  operations as ApiContractOperations,
} from "@fn-knock/api-contract";
import { apiClient } from "./client";

type CaptchaSettings = ApiContractComponents["schemas"]["CaptchaSettingsData"];
type CaptchaSettingsUpdate =
  ApiContractComponents["schemas"]["CaptchaSettingsUpdateData"];
export const CaptchaAPI = {
  async getSettings(): Promise<CaptchaSettings> {
    const res = await apiClient.get("/config/captcha");
    return res.data.data;
  },
  async updateSettings(
    payload: CaptchaSettingsUpdate,
  ): Promise<CaptchaSettings> {
    const res = await apiClient.post("/config/captcha", payload);
    return res.data.data;
  },
};

export type IpLocationApiConfig =
  ApiContractComponents["schemas"]["IpLocationApiConfigData"];
export type IpLocationApiMode = IpLocationApiConfig["ip_lookup_mode"];
type IpLocationTestUrlBody =
  ApiContractComponents["schemas"]["IpLocationTestUrlBodyData"];
type IpLocationTestResponse =
  ApiContractOperations["post_api_admin_config_ip_location_api_test_ip_lookup"]["responses"][200]["content"]["application/json"];
type CidrTestResponse =
  ApiContractOperations["post_api_admin_config_ip_location_api_test_cidr"]["responses"][200]["content"]["application/json"];

export const IpLocationSettingsAPI = {
  async getSettings(): Promise<IpLocationApiConfig> {
    const res = await apiClient.get("/config/ip_location_api");
    return res.data.data;
  },
  async updateSettings(
    payload: IpLocationApiConfig,
  ): Promise<IpLocationApiConfig> {
    const res = await apiClient.post("/config/ip_location_api", payload);
    return res.data.data;
  },
  async testIpLookup(url: string): Promise<IpLocationTestResponse> {
    const body = { url } satisfies IpLocationTestUrlBody;
    const res = await apiClient.post(
      "/config/ip_location_api/test-ip-lookup",
      body,
    );
    return res.data;
  },
  async testCidr(url: string): Promise<CidrTestResponse> {
    const body = { url } satisfies IpLocationTestUrlBody;
    const res = await apiClient.post("/config/ip_location_api/test-cidr", body);
    return res.data;
  },
};
