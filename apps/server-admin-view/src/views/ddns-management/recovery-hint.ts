import type { DDNSTargetSummaryPayload } from "@/lib/api/ddns";
import type { LogEntry } from "./model";

export type RecoveryHint = "dual" | "ipv6";
type Target = Pick<
  DDNSTargetSummaryPayload,
  "id" | "enabled" | "isPrimary" | "updateScope" | "updatedAt" | "lastCheck"
>;

// Older FPK versions only logged translated messages. Restrict legacy matches
// to known scheduled address errors, never arbitrary DNS provider responses.
function signal(entry: LogEntry): RecoveryHint | undefined {
  if (entry.level !== "warn") return;
  if (entry.networkSignal === "ipv6" || entry.networkSignal === "dual")
    return entry.networkSignal;
  if (entry.networkSignal || !entry.message.includes("定时检查: ")) return;
  if (
    /定时检查: IPv4 获取失败，将继续使用 IPv6 \(.*(?:timed? out|timeout|超时)/i.test(
      entry.message,
    )
  )
    return "dual";
  if (
    /定时检查: IPv6 获取失败.*(?:timed? out|timeout|unreachable|no route|超时)/i.test(
      entry.message,
    )
  )
    return "ipv6";
}

export function recoveryHint(
  isFpk: boolean,
  recoveryEnabled: boolean | undefined,
  logs: LogEntry[],
  targets: Target[],
  now: number,
  intervalMinutes: number,
): RecoveryHint | undefined {
  if (!isFpk || recoveryEnabled !== false) return;
  const window = 2 * 60 * 60 * 1000;
  const gap = Math.min(window, (intervalMinutes * 1.5 + 0.5) * 60000);
  const recent = logs
    .filter((row) => {
      const age = now - Date.parse(row.time);
      return age >= 0 && age < window;
    })
    .sort((a, b) => Date.parse(b.time) - Date.parse(a.time));
  for (const target of targets) {
    if (
      (!target.enabled && !target.isPrimary) ||
      target.updateScope === "ipv4_only"
    )
      continue;
    let count = 0;
    let kind: RecoveryHint | undefined;
    let newer = now;
    for (const row of recent) {
      if (row.targetId !== target.id) continue;
      const at = Date.parse(row.time);
      if (at < Date.parse(target.updatedAt) || newer - at > gap) break;
      const issue = signal(row);
      if (!issue) {
        if (
          row.networkSignal === "resolved" ||
          (!row.networkSignal &&
            row.level === "info" &&
            /当前目标 IP|DNS 更新成功/.test(row.message))
        )
          break;
        continue;
      }
      if (issue === "dual" && target.updateScope !== "dual_stack") break;
      // A successful later noop has no log entry. A noop within the same
      // round is normal when the surviving address hasn't changed.
      if (!count && Date.parse(target.lastCheck.checked_at || "") > at + 60_000)
        break;
      if (kind && issue !== kind) break;
      if (count && newer - at < 60_000) continue;
      kind = issue;
      newer = at;
      if (++count === 3) return kind;
    }
  }
}
