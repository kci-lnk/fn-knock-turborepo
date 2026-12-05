import type { components } from "@fn-knock/api-contract";
import { adminApiBasePath, apiClient } from "./client";

type Schemas = components["schemas"];

export type TerminalFileEntry = Schemas["FileEntry"];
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

  downloadUrl(attachment: TerminalFileAttachment, path: string): string {
    const query = new URLSearchParams({
      generation: String(attachment.generation),
      path,
    });
    return `${adminApiBasePath}${route(attachment)}/download?${query}`;
  },
};
