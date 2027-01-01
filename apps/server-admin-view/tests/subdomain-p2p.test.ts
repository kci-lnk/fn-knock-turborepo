import { test } from "node:test";
import assert from "node:assert/strict";
import {
  createDefaultMapping,
  normalizeMappingForm,
} from "../src/views/subdomain-proxy/model";
import { toHostMappingUpdatePayload } from "../src/lib/api/host-mapping-payload";

test("WebRTC is opt-in and limited to protected HTTP application mappings", () => {
  const mapping = createDefaultMapping();
  assert.equal(mapping.p2p_enabled, false);
  mapping.target = "https://example.com";
  mapping.p2p_enabled = true;
  for (const kind of ["app", "public", "auth", "ws", "file"]) {
    const normalized = normalizeMappingForm(
      {
        ...mapping,
        use_auth: kind !== "public",
        target_type: kind === "file" ? "file" : "proxy",
      },
      {
        hasFreshFaviconMetadata: false,
        hasFreshTitleMetadata: false,
        host: "app.example.com",
        isAuthServiceTarget: () => kind === "auth",
        isWebSocketTarget: () => kind === "ws",
      },
    );
    assert.equal(
      toHostMappingUpdatePayload(normalized).p2p_enabled,
      kind === "app",
      kind,
    );
  }
});

test("batch updates cannot carry P2P over to non-HTTP or auth targets", () => {
  const mapping = { ...createDefaultMapping(), p2p_enabled: true };
  for (const target of ["wss://example.com", "ws://example.com", ""]) {
    assert.equal(
      toHostMappingUpdatePayload({ ...mapping, target }).p2p_enabled,
      false,
    );
  }
  assert.equal(
    toHostMappingUpdatePayload({
      ...mapping,
      target: "https://example.com",
      service_role: "auth",
    }).p2p_enabled,
    false,
  );
});
