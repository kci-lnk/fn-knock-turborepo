import {
  isValidIPv4Address,
  isValidIPv6Address,
} from "@admin-shared/utils/cidr";
import type { SystemEventRecord } from "@/types";

type Fields = Record<string, unknown>;
const object = (value: unknown): Fields =>
  value && typeof value === "object" && !Array.isArray(value)
    ? (value as Fields)
    : {};
const first = (...values: unknown[]) =>
  values
    .find((v): v is string => typeof v === "string" && Boolean(v.trim()))
    ?.trim() ?? "";
const idPattern =
  /^(?:trc|waf)_[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
function request(data: Fields, time: string, ...primary: unknown[]) {
  const summary = object(data.request_summary);
  const id =
    [...primary, data.trace_id, data.waf_trace_id]
      .map((v) => first(v))
      .find((v) => idPattern.test(v)) ?? "";
  return {
    id,
    time: first(summary.time, data.created_at, time),
    method: first(
      summary.method,
      data.request_method,
      /^(GET|HEAD|POST|PUT|PATCH|DELETE|OPTIONS|CONNECT|TRACE)$/.test(
        first(data.method),
      )
        ? data.method
        : "",
    ),
    host: first(summary.host, data.host),
    path: first(summary.path, data.path, data.request_path).split(/[?#]/)[0],
    status:
      typeof summary.status === "number"
        ? summary.status
        : typeof data.status === "number"
          ? data.status
          : null,
  };
}
export function eventRequests(event: SystemEventRecord) {
  const data = object(event.payload);
  const revoked =
    event.type === "FN_EVENT_AUTH_LOGOUT" &&
    data.logout_source === "admin_session_delete";
  const trigger = request(
    data,
    event.happened_at,
    event.trace_id,
    object(event).waf_trace_id,
  );
  const hits =
    event.type === "FN_EVENT_SECURITY_SCANNER_BLOCKED" &&
    Array.isArray(data.hits)
      ? data.hits.map((hit) => request(object(hit), ""))
      : [];
  const ip = revoked
    ? ""
    : first(
        object(data.request_summary).client_ip,
        data.to_ip,
        data.ip,
        data.client_ip,
      );
  return {
    trigger,
    hits,
    ip: isValidIPv4Address(ip) || isValidIPv6Address(ip) ? ip : "",
  };
}
export function contextRange(stamp: string, minutes: number) {
  const time = Date.parse(stamp);
  if (!Number.isFinite(time)) return null;
  return {
    start_at: new Date(time - minutes * 60000).toISOString(),
    end_at: new Date(time + minutes * 60000).toISOString(),
  };
}
