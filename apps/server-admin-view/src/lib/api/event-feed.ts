import type {
  SystemEventLevel,
  SystemEventSource,
  SystemEventType,
} from "../../types";
import type { operations as ApiContractOperations } from "@fn-knock/api-contract";
import { apiClient } from "./client";

type GetEventsOperation = ApiContractOperations["get_api_admin_events"];
type GetEventsQuery = NonNullable<GetEventsOperation["parameters"]["query"]>;
type GetEventsResponse =
  GetEventsOperation["responses"][200]["content"]["application/json"];

export const EventFeedAPI = {
  async getEvents(
    params: {
      page: number;
      limit: string;
      search: string;
      type?: SystemEventType | "all";
      level?: SystemEventLevel | "all";
      source?: SystemEventSource | "all";
      traceId?: string;
    },
    signal?: AbortSignal,
  ): Promise<GetEventsResponse> {
    const query = {
      page: params.page,
      limit: params.limit,
      search: params.search,
      type: params.type && params.type !== "all" ? params.type : undefined,
      level: params.level && params.level !== "all" ? params.level : undefined,
      source:
        params.source && params.source !== "all" ? params.source : undefined,
      trace_id: params.traceId?.trim() || undefined,
    } satisfies GetEventsQuery;
    const res = await apiClient.get("/events", {
      params: query,
      signal,
    });
    return res.data;
  },
};
