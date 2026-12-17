import assert from "node:assert/strict";
import { test } from "node:test";
import { recoveryHint } from "../src/views/ddns-management/recovery-hint";
import { resolveRuntimeCapabilityRedirect } from "../src/router/runtime-access";
import type { LogEntry } from "../src/views/ddns-management/model";
const now = Date.parse("2026-12-16T19:47:55+08:00");
const ago = (minutes: number) => new Date(now - minutes * 60000).toISOString();
const target = {
  id: "one",
  isPrimary: true,
  enabled: true,
  updateScope: "dual_stack" as const,
  updatedAt: ago(1440),
  lastCheck: { outcome: "noop" as const, checked_at: ago(0), message: null },
};
const log = (minutes: number): LogEntry => ({
  targetId: "one",
  time: ago(minutes),
  level: "warn",
  message:
    "[主域] 定时检查: IPv4 获取失败，将继续使用 IPv6 (operation timed out; operation timed out)",
});
const logs = [log(20), log(10), log(0)];
const hint = (list: LogEntry[]) =>
  recoveryHint(true, false, list, [target], now, 10);
test("only standard FPK with recovery explicitly off can show a hint", () => {
  assert.equal(hint(logs), "dual");
  assert.equal(recoveryHint(false, false, logs, [target], now, 10), undefined);
  for (const enabled of [true, undefined])
    assert.equal(
      recoveryHint(true, enabled, logs, [target], now, 10),
      undefined,
    );
  assert.equal(
    recoveryHint(
      true,
      false,
      logs,
      [{ ...target, updateScope: "ipv4_only" }],
      now,
      10,
    ),
    undefined,
  );
  assert.equal(recoveryHint(true, false, logs, [], now, 10), undefined);
});
test("three consecutive rounds on one target, not three log entries", () => {
  for (const list of [
    [],
    logs.slice(0, 2),
    [log(0), log(0), log(0)],
    [log(0), log(10), log(30)],
    [log(0), log(10), { ...log(20), targetId: "two" }],
    logs.map((row) => ({ ...row, message: "DNSPod: operation timed out" })),
    logs.map((row) => ({
      ...row,
      message: "手动测试: IPv6 获取失败 (timeout)",
    })),
  ]) {
    assert.equal(hint(list), undefined);
  }
  assert.equal(
    hint(
      logs.map((row) => ({
        ...row,
        networkSignal: "ipv6",
        message: "IPv6 timeout",
      })),
    ),
    "ipv6",
  );
});
test("later healthy round, config change, stale records or manual success clear the alert", () => {
  assert.equal(
    hint([...logs, { ...log(4), level: "info", message: "DNS 更新成功" }]),
    undefined,
  );
  assert.equal(hint([log(121), log(131), log(141)]), undefined);
  assert.equal(hint([log(2), log(12), log(22)]), undefined);
  assert.equal(
    recoveryHint(
      true,
      false,
      logs,
      [{ ...target, updatedAt: ago(5) }],
      now,
      10,
    ),
    undefined,
  );
});
test("direct URL has the same deployment guard as the settings entry", () => {
  const access = {
    canUseSshSecurity: true,
    sshSecurityEnabled: true,
    canUseSmartConnect: true,
    canUseFnosCertificateSync: true,
    wolEnabled: true,
  };
  const path = "/system/fnos-ipv6-recovery";
  assert.deepEqual(resolveRuntimeCapabilityRedirect(path + "/", access), {
    path: "/system",
  });
  assert.deepEqual(resolveRuntimeCapabilityRedirect(path, access), {
    path: "/system",
  });
  assert.equal(
    resolveRuntimeCapabilityRedirect(path, {
      ...access,
      isFpkDeployment: true,
    }),
    null,
  );
});

test("all-address skip does not mask the IPv6 diagnostics from that round", () => {
  const down = logs.flatMap((row) => [
    { ...row, level: "error" as const, message: "无法获取公网 IP，已跳过" },
    { ...row, networkSignal: "ipv6" as const },
  ]);
  assert.equal(hint(down), "ipv6");
  assert.equal(
    hint([{ ...log(0), level: "info", networkSignal: "resolved" }, ...down]),
    undefined,
  );
});

test("a successful DNS write with only one address does not clear the incident", () => {
  const partial: LogEntry = {
    ...log(0),
    level: "info",
    message: "DNS 更新成功",
    networkSignal: "partial",
  };
  assert.equal(hint([partial, ...logs]), "dual");
  assert.equal(
    hint([{ ...partial, networkSignal: "resolved" }, ...logs]),
    undefined,
  );
  assert.equal(
    hint(logs.map((row) => ({ ...row, networkSignal: "partial" }))),
    undefined,
  );
});
test("the shortest supported interval cannot bridge a missing check", () => {
  assert.equal(
    recoveryHint(true, false, [log(0), log(2), log(6)], [target], now, 2),
    undefined,
  );
  assert.equal(
    recoveryHint(true, false, [log(0), log(2), log(4)], [target], now, 2),
    "dual",
  );
});
