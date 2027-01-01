import { computed } from "vue";
import { useI18n } from "vue-i18n";
export function useP2pBytes() {
  const { locale } = useI18n();
  // Match the traffic display elsewhere in the mainland Chinese admin.
  const units = computed(() =>
    locale.value === "zh-CN"
      ? ["B", "KB", "MB", "GB", "TB", "PB"]
      : ["B", "KiB", "MiB", "GiB", "TiB", "PiB"],
  );
  return function bytes(value: number) {
    let i = 0;
    while (value >= 1024 && i < units.value.length - 1) {
      value /= 1024;
      i++;
    }
    const text = value.toFixed(i && value < 100 ? 1 : 0);
    return (
      (locale.value === "zh-CN" ? text.replace(/\.0$/, "") : text) +
      " " +
      units.value[i]
    );
  };
}
