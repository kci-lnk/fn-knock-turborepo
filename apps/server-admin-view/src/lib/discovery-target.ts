import { isSupportedProxyTargetUrl } from "@admin-shared/utils/proxyTargetInput";
import type { DiscoveredServiceInfo } from "./api/scan";

export const resolveDiscoveredServiceHost = (
  service: Pick<DiscoveredServiceInfo, "host">,
  fallbackHost: string | null | undefined,
) => service.host?.trim() || fallbackHost?.trim() || "127.0.0.1";

const normalizeEndpointHost = (value: string): string => {
  const host = value.trim().toLowerCase();
  if (host === "localhost" || host === "localhost.") return "127.0.0.1";
  // URL serializes IPv4-mapped IPv6 literals as two hexadecimal words.
  // Native IPv6 (including ::1) and separate LAN interfaces stay distinct.
  const mapped = /^\[::ffff:([a-f0-9]{1,4}):([a-f0-9]{1,4})\]$/.exec(host);
  if (!mapped) return host;
  const high = Number.parseInt(mapped[1]!, 16);
  const low = Number.parseInt(mapped[2]!, 16);
  return [high >> 8, high & 255, low >> 8, low & 255].join(".");
};

export const buildDiscoveredServiceTargetKey = (
  service: Pick<DiscoveredServiceInfo, "host" | "port">,
  fallbackHost: string | null | undefined,
): string => {
  const host = normalizeEndpointHost(
    resolveDiscoveredServiceHost(service, fallbackHost),
  );
  return host && Number.isFinite(service.port) ? `${host}:${service.port}` : "";
};

export const buildMappingTargetKey = (
  target: string | null | undefined,
): string => {
  const raw = target?.trim();
  if (!raw) return "";
  const url = /^[a-z][a-z\d+.-]*:\/\//i.test(raw)
    ? raw
    : `http://${raw.replace(/^\/\//, "")}`;
  // Do not let URL repair malformed authorities, empty ports or non-root paths.
  if (!isSupportedProxyTargetUrl(url)) return "";
  const parsed = new URL(url);
  if (parsed.protocol !== "http:" || parsed.search) return "";
  const endpoint = url.slice("http://".length).split(/[?#]/, 1)[0]!;
  const authority = endpoint.replace(/\/$/, "");
  if (authority.includes("/")) return "";
  // WHATWG URL interprets short, octal and hexadecimal IPv4 forms. A proxy
  // may resolve the original text as a DNS name instead.
  if (/^\d+\.\d+\.\d+\.\d+$/.test(parsed.hostname)) {
    const literal = authority
      .slice(authority.lastIndexOf("@") + 1)
      .replace(/:\d+$/, "")
      .replace(/\.$/, "");
    if (literal !== parsed.hostname) return "";
  }
  const host = normalizeEndpointHost(parsed.hostname);
  return `${host}:${parsed.port || "80"}`;
};
