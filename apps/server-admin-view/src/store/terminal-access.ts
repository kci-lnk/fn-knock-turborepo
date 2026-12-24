import { defineStore } from "pinia";
import { ref } from "vue";
import {
  TerminalAccessAPI,
  isTerminalLanDenied,
  type WebTerminalSettings,
} from "@/lib/api/terminal-access";

export const useTerminalAccessStore = defineStore("terminal-access", () => {
  const status = ref<WebTerminalSettings | null>(null);
  const isCurrent = ref(false);
  const restricted = ref(false);
  let generation = 0;
  function invalidate() {
    generation++;
    isCurrent.value = false;
  }
  function applySettings(settings: WebTerminalSettings) {
    generation++;
    status.value = settings;
    restricted.value = false;
    isCurrent.value = true;
  }
  // A successful PATCH describes its original network. A later check or a
  // network transition must win, even if the PATCH response arrives last.
  function beginSave() {
    const started = generation;
    return (next: WebTerminalSettings) => {
      if (generation !== started || !isCurrent.value) return false;
      applySettings(next);
      return true;
    };
  }
  async function refresh() {
    const request = ++generation;
    try {
      const next = await TerminalAccessAPI.settings();
      if (request === generation) {
        status.value = next;
        restricted.value = false;
        isCurrent.value = true;
      }
      return next;
    } catch (error) {
      // A failed newer check must not leave an older enabled state usable.
      if (request === generation) {
        invalidate();
        if (isTerminalLanDenied(error)) {
          status.value = null;
          restricted.value = true;
        }
      }
      throw error;
    }
  }
  return {
    status,
    isCurrent,
    restricted,
    invalidate,
    applySettings,
    beginSave,
    refresh,
  };
});
