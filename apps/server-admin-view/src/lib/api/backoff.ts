import type {
  components as ApiContractComponents,
  operations as ApiContractOperations,
} from "@fn-knock/api-contract";
import { apiClient } from "./client";

export type BackoffItem = ApiContractComponents["schemas"]["LoginBackoffData"];

type BackoffListResponse =
  ApiContractOperations["get_api_admin_backoff_list"]["responses"][200]["content"]["application/json"];
type BackoffStatusOperation =
  ApiContractOperations["get_api_admin_backoff_status"];
type BackoffStatusQuery = BackoffStatusOperation["parameters"]["query"];
type BackoffStatusResponse =
  BackoffStatusOperation["responses"][200]["content"]["application/json"];
type BackoffResetOperation =
  ApiContractOperations["post_api_admin_backoff_reset"];
type BackoffResetBody =
  BackoffResetOperation["requestBody"]["content"]["application/json"];

export const BackoffAPI = {
  async list(): Promise<BackoffItem[]> {
    const res = await apiClient.get("/backoff/list");
    const payload = res.data as BackoffListResponse;
    return payload.data;
  },
  async status(ip: string): Promise<BackoffItem> {
    const params = { ip } satisfies BackoffStatusQuery;
    const res = await apiClient.get("/backoff/status", { params });
    const payload = res.data as BackoffStatusResponse;
    return payload.data;
  },
  async reset(ip: string): Promise<void> {
    const body = { ip } satisfies BackoffResetBody;
    await apiClient.post("/backoff/reset", body);
  },
};
