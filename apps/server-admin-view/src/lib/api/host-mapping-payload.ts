import type {
  GatewayVisibilitySelection,
  HostMapping,
  HostMappingBasicAuth,
} from "../../types";
import { normalizeHostMappingAvailability } from "../host-mapping-availability";
import {
  createDefaultStaticServe,
  isP2pMapping,
  normalizeHostMappingStaticServe,
  normalizeHostMappingTargetType,
} from "../host-mapping-target";

type HostMappingUpdatePayload = Pick<
  HostMapping,
  | "host"
  | "sync_id"
  | "group_id"
  | "target_type"
  | "target"
  | "static_serve"
  | "target_path_mode"
  | "waf_enabled"
  | "use_auth"
  | "access_mode"
  | "p2p_enabled"
  | "suppress_toolbar"
  | "preserve_host"
  | "is_default"
  | "disabled"
  | "availability"
  | "protocol_mode"
  | "basic_auth"
  | "locations"
  | "title_override"
  | "favicon_override"
> & {
  favicon?: string;
  previous_host?: string;
  title?: string;
  visibility: {
    mode: HostMapping["visibility"]["mode"];
    selections: Pick<
      GatewayVisibilitySelection,
      "province" | "query_city" | "operator"
    >[];
    custom_cidrs: string[];
  };
};

export const toHostMappingBasicAuthPayload = (
  basicAuth?: Partial<HostMappingBasicAuth> | null,
): HostMappingBasicAuth => {
  const username =
    typeof basicAuth?.username === "string" ? basicAuth.username.trim() : "";
  const password =
    typeof basicAuth?.password === "string" ? basicAuth.password : "";

  if (
    basicAuth?.enabled !== true ||
    !username ||
    !password ||
    username.includes(":")
  ) {
    return {
      enabled: false,
      username: "",
      password: "",
    };
  }

  return {
    enabled: true,
    username,
    password,
  };
};

export const toHostMappingUpdatePayload = (
  mapping: HostMapping,
  options: {
    includeFavicon?: boolean;
    includeTitle?: boolean;
    previousHost?: string;
  } = {},
): HostMappingUpdatePayload => {
  const targetType = normalizeHostMappingTargetType(mapping.target_type);
  const isProxy = targetType === "proxy";
  const staticServe = isProxy
    ? null
    : normalizeHostMappingStaticServe(
        targetType,
        mapping.static_serve ?? createDefaultStaticServe(targetType),
      );

  return {
    host: mapping.host,
    sync_id: mapping.sync_id,
    group_id: mapping.group_id || null,
    target_type: targetType,
    target: isProxy ? mapping.target.trim() : "",
    static_serve: staticServe,
    target_path_mode:
      isProxy && mapping.target_path_mode === "prefix" ? "prefix" : "entry",
    waf_enabled: mapping.waf_enabled !== false,
    use_auth: mapping.use_auth,
    access_mode: mapping.access_mode,
    p2p_enabled: isP2pMapping(mapping),
    suppress_toolbar: isProxy ? mapping.suppress_toolbar : true,
    preserve_host: isProxy && mapping.preserve_host,
    is_default: mapping.is_default === true,
    disabled: mapping.disabled === true,
    availability: normalizeHostMappingAvailability(mapping.availability),
    visibility: {
      mode:
        mapping.visibility?.mode === "custom" ||
        mapping.visibility?.mode === "disabled"
          ? mapping.visibility.mode
          : "inherit",
      selections: (mapping.visibility?.selections ?? []).map((selection) => ({
        province: selection.province,
        query_city: selection.query_city,
        ...(selection.operator ? { operator: selection.operator } : {}),
      })),
      custom_cidrs: [...(mapping.visibility?.custom_cidrs ?? [])],
    },
    protocol_mode:
      mapping.protocol_mode === "http1" || mapping.protocol_mode === "http2"
        ? mapping.protocol_mode
        : "auto",
    basic_auth: isProxy
      ? toHostMappingBasicAuthPayload(mapping.basic_auth)
      : { enabled: false, username: "", password: "" },
    locations: (isProxy ? (mapping.locations ?? []) : []).map((location) => ({
      path: location.path.trim(),
      match: location.match,
      action: location.action,
      target: location.target.trim(),
      strip_path: location.strip_path,
      rewrite_html: location.rewrite_html,
      auth_mode:
        location.auth_mode === "public" ||
        location.auth_mode === "require_login"
          ? location.auth_mode
          : "inherit",
      response: {
        status: location.response.status,
        content_type: location.response.content_type.trim(),
        headers: { ...location.response.headers },
        body: location.response.body,
      },
    })),
    title_override: mapping.title_override.trim(),
    favicon_override: mapping.favicon_override?.trim() || "",
    ...(options.includeFavicon ? { favicon: mapping.favicon.trim() } : {}),
    ...(options.previousHost?.trim() &&
    options.previousHost.trim() !== mapping.host.trim()
      ? { previous_host: options.previousHost.trim() }
      : {}),
    ...(options.includeTitle ? { title: mapping.title.trim() } : {}),
  };
};
