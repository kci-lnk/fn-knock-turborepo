import type { ThreatOverview } from "../../types";
import type { operations as ApiContractOperations } from "@fn-knock/api-contract";
import { apiClient } from "./client";

type SecurityOverviewQuery = NonNullable<
  ApiContractOperations["get_api_admin_security_overview"]["parameters"]["query"]
>;

export const SecurityAPI = {
  async getOverview(
    rangeSec: number,
    signal?: AbortSignal,
  ): Promise<ThreatOverview> {
    const params = { rangeSec } satisfies SecurityOverviewQuery;
    const res = await apiClient.get("/security/overview", {
      params,
      signal,
    });
    return res.data.data;
  },
};
