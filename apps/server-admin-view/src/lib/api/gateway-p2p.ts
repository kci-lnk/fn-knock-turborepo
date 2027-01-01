import { apiClient } from "./client";

import type { components } from "@fn-knock/api-contract";

export type GatewayP2pConfig = components["schemas"]["GatewayP2pUpdateData"];
export type GatewayP2pStatus = components["schemas"]["GatewayP2pData"];
export type GatewayP2pApplication =
  components["schemas"]["GatewayP2pApplicationData"];
export const gatewayP2pApi = {
  async activity(signal: AbortSignal): Promise<GatewayP2pApplication[]> {
    const response = await apiClient.get("/config/gateway/p2p/activity", {
      signal,
      timeout: 5000,
    });
    return response.data.data.applications;
  },
  async get(signal?: AbortSignal): Promise<GatewayP2pStatus> {
    return (
      await apiClient.get("/config/gateway/p2p", { signal, timeout: 5000 })
    ).data.data;
  },
  async set(config: GatewayP2pConfig): Promise<GatewayP2pStatus> {
    return (
      await apiClient.post("/config/gateway/p2p", config, { timeout: 45000 })
    ).data.data;
  },
};
