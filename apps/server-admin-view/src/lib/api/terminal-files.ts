import { isAxiosError } from "axios";
import type { components } from "@fn-knock/api-contract";
import { adminApiBasePath, apiClient } from "./client";

type Schemas = components["schemas"];

export type TerminalFileEntry = Schemas["FileEntry"];
type TerminalFileArchive = Schemas["TerminalFileArchive"];
export type TerminalFileCommand = Schemas["TerminalFileCommand"];
export type TerminalFileResult = Schemas["TerminalFileCommandResult"];
export type TerminalFileListing = Schemas["TerminalFileListing"];

export interface TerminalFileAttachment {
  id: string;
  generation: number;
  targetId: string;
}

const route = ({ id }: TerminalFileAttachment) =>
  `/terminal/attachments/${encodeURIComponent(id)}/files`;

export const TerminalFilesAPI = {
  async list(
    attachment: TerminalFileAttachment,
    path: string | undefined,
    signal: AbortSignal,
  ): Promise<TerminalFileListing> {
    const { data } = await apiClient.get(route(attachment), {
      params: { generation: attachment.generation, path },
      signal,
    });
    return data.data;
  },

  async command(
    attachment: TerminalFileAttachment,
    command: Omit<TerminalFileCommand, "generation">,
    signal: AbortSignal,
  ): Promise<TerminalFileResult> {
    const { data } = await apiClient.post(
      `${route(attachment)}/commands`,
      { ...command, generation: attachment.generation },
      { signal },
    );
    return data.data;
  },

  async upload(
    attachment: TerminalFileAttachment,
    directory: string,
    file: File,
    name: string,
    signal: AbortSignal,
    progress: (loaded: number) => void,
  ): Promise<void> {
    await apiClient.post(`${route(attachment)}/upload`, file, {
      params: {
        generation: attachment.generation,
        directory,
        name,
        length: file.size,
      },
      headers: { "Content-Type": "application/octet-stream" },
      signal,
      onUploadProgress: ({ loaded }) => progress(loaded),
    });
  },

  async archive(
    attachment: TerminalFileAttachment,
    request: Omit<TerminalFileArchive, "generation">,
    signal: AbortSignal,
  ): Promise<Blob> {
    try {
      const { data } = await apiClient.post<Blob>(
        route(attachment) + "/archive",
        { ...request, generation: attachment.generation },
        { responseType: "blob", signal },
      );
      return data;
    } catch (error) {
      if (isAxiosError(error) && error.response?.data instanceof Blob) {
        const decoded = await error.response.data
          .text()
          .then((body) => JSON.parse(body) as unknown)
          .catch(() => null);
        if (decoded && typeof decoded === "object") {
          error.response.data = decoded;
        }
      }
      throw error;
    }
  },

  downloadUrl(attachment: TerminalFileAttachment, path: string): string {
    const query = new URLSearchParams({
      generation: String(attachment.generation),
      path,
    });
    return `${adminApiBasePath}${route(attachment)}/download?${query}`;
  },
};
