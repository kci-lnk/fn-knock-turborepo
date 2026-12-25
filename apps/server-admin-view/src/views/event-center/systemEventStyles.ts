import type { SystemEventLevel, SystemEventRecord } from "../../types";

export const systemEventTypeTextClass = (event: SystemEventRecord) =>
  event.level === "INFO"
    ? "text-foreground"
    : "text-red-700 dark:text-destructive";

export const systemEventLevelBadgeClass = (level: SystemEventLevel) => {
  switch (level) {
    case "INFO":
      return "border-emerald-500/25 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300";
    case "WARN":
      return "border-amber-500/25 bg-amber-500/10 text-amber-800 dark:text-amber-300";
    case "ERROR":
      return "border-rose-500/25 bg-rose-500/10 text-rose-700 dark:text-rose-300";
    case "CRITICAL":
      return "border-fuchsia-500/25 bg-fuchsia-500/10 text-fuchsia-700 dark:text-fuchsia-300";
    default:
      return "";
  }
};
