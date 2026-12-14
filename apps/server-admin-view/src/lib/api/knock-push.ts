import type { components } from "@fn-knock/api-contract";
import { apiClient } from "./client";

export type KnockTarget = components["schemas"]["KnockTarget"];
export type KnockInput = components["schemas"]["KnockInput"];

const base = "/ssl/knock-targets";
export const knockPush = {
  async list(): Promise<KnockTarget[]> {
    return (await apiClient.get(base)).data.data;
  },
  async save(input: KnockInput) {
    await apiClient.post(base, input, { timeout: 20000 });
  },
  async test(input: KnockInput) {
    await apiClient.post(base + "/test", input, { timeout: 20000 });
  },
  async remove(id: string) {
    await apiClient.delete(base + "/" + encodeURIComponent(id));
  },
  async push(id: string, stream: string) {
    await apiClient.post(
      [base, encodeURIComponent(id), "push", encodeURIComponent(stream)].join(
        "/",
      ),
    );
  },
};
