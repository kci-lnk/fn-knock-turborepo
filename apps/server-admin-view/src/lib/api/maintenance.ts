import type { components as ApiContractComponents } from "@fn-knock/api-contract";
import type {
  AutomaticBackupDetails,
  AutomaticBackupFilesPayload,
  BackupDirectoryFilesPayload,
  FnKnockBackupExportToDirectoryResult,
  FnKnockBackupImportArchiveRequest,
  FnKnockBackupImportResult,
} from "../../types";
import { apiClient } from "./client";

type MaintenanceClearBody =
  ApiContractComponents["schemas"]["MaintenanceClearBodyData"];
type MaintenanceClearResult =
  ApiContractComponents["schemas"]["MaintenanceClearData"];

export const MaintenanceAPI = {
  async getAutomaticBackupDetails(): Promise<AutomaticBackupDetails> {
    const res = await apiClient.get("/maintenance/backup/automatic");
    return res.data.data;
  },
  async updateAutomaticBackupConfig(
    payload: ApiContractComponents["schemas"]["UpdateAutomaticBackupBody"],
  ): Promise<AutomaticBackupDetails> {
    const res = await apiClient.put("/maintenance/backup/automatic", payload);
    return res.data.data;
  },
  async testBackupEmail(
    payload: import("../backup-email").BackupEmailForm,
  ): Promise<void> {
    const { backupEmailPayload } = await import("../backup-email");
    await apiClient.post(
      "/maintenance/backup/automatic/email/test",
      backupEmailPayload(payload),
    );
  },
  async getAutomaticBackupFiles(): Promise<AutomaticBackupFilesPayload> {
    const res = await apiClient.get("/maintenance/backup/automatic/files");
    return res.data.data;
  },
  async downloadBackup(): Promise<Blob> {
    const res = await apiClient.get("/maintenance/backup/export", {
      responseType: "blob",
    });
    return res.data;
  },
  async getBackupDirectoryFiles(): Promise<BackupDirectoryFilesPayload> {
    const res = await apiClient.get("/maintenance/backup/files");
    return res.data.data;
  },
  async exportBackupToFnos(): Promise<FnKnockBackupExportToDirectoryResult> {
    const res = await apiClient.post("/maintenance/backup/export/fnos");
    return res.data.data;
  },
  async importBackup(
    payload: FnKnockBackupImportArchiveRequest,
  ): Promise<FnKnockBackupImportResult> {
    const res = await apiClient.post("/maintenance/backup/import", payload);
    return res.data.data;
  },
  async importBackupFromFnos(path: string): Promise<FnKnockBackupImportResult> {
    const res = await apiClient.post("/maintenance/backup/import/fnos", {
      path,
    });
    return res.data.data;
  },
  async importBackupFromAutomatic(
    path: string,
  ): Promise<FnKnockBackupImportResult> {
    const res = await apiClient.post("/maintenance/backup/import/automatic", {
      path,
    });
    return res.data.data;
  },
  async clearAllData(confirmation: string): Promise<MaintenanceClearResult> {
    const body = {
      confirmation,
    } satisfies MaintenanceClearBody;
    const res = await apiClient.post("/maintenance/data/clear", body);
    return res.data.data;
  },
};
