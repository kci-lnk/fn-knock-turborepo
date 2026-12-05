mod archive;
mod backend;
mod http;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod local;
mod operations;

use std::{io, time::Duration};

use serde::{Deserialize, Serialize};
use tokio::sync::OwnedSemaphorePermit;
use tokio_util::sync::CancellationToken;
use utoipa::ToSchema;

use super::domain::{TerminalError, TerminalErrorCode, TerminalResult};
use backend::Backend;
pub(super) use backend::FileSource;
pub(super) use http::routes;

const MAX_UPLOAD_BYTES: u64 = 512 * 1024 * 1024;

pub(super) struct FileAccess {
    source: FileSource,
    cancel: CancellationToken,
    _permit: OwnedSemaphorePermit,
}

impl FileAccess {
    pub(super) fn new(
        source: FileSource,
        cancel: CancellationToken,
        permit: OwnedSemaphorePermit,
    ) -> Self {
        Self {
            source,
            cancel,
            _permit: permit,
        }
    }

    async fn connect(&self) -> TerminalResult<Backend> {
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err(cancelled()),
            result = self.source.clone().connect() => result,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum EntryKind {
    File,
    Directory,
    Link,
    Other,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct FileEntry {
    path: String,
    name: String,
    kind: EntryKind,
    size: Option<u64>,
    modified: Option<u64>,
    revision: String,
    #[serde(skip)]
    mode: Option<u32>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct TerminalFileListing {
    path: String,
    parent: Option<String>,
    entries: Vec<FileEntry>,
    max_upload_bytes: u64,
}

#[derive(Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
enum FileAction {
    CreateDirectory,
    Rename,
    Copy,
    Move,
    Delete,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct FileSelection {
    path: String,
    revision: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct TerminalFileArchive {
    generation: u64,
    directory: String,
    sources: Vec<FileSelection>,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct TerminalFileCommand {
    generation: u64,
    action: FileAction,
    #[serde(default)]
    sources: Vec<FileSelection>,
    directory: Option<String>,
    name: Option<String>,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct FileItemResult {
    path: String,
    error_code: Option<TerminalErrorCode>,
}

#[derive(Serialize, ToSchema)]
struct TerminalFileCommandResult {
    items: Vec<FileItemResult>,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\0'])
        && name.len() <= 255
}

fn validate_path(path: &str) -> TerminalResult<()> {
    if !path.starts_with('/') || path.len() > 4096 || path.contains('\0') {
        return Err(TerminalError::invalid("an absolute file path is required"));
    }
    Ok(())
}

fn child_path(directory: &str, name: &str) -> String {
    format!("{}/{name}", directory.trim_end_matches('/'))
}

fn split_entry(path: &str) -> TerminalResult<(&str, &str)> {
    validate_path(path)?;
    let (parent, name) = path.rsplit_once('/').expect("absolute path contains slash");
    if !valid_name(name) {
        return Err(TerminalError::invalid("invalid file name"));
    }
    Ok((if parent.is_empty() { "/" } else { parent }, name))
}

async fn resolve_entry(backend: &Backend, path: &str) -> TerminalResult<String> {
    let (parent, name) = split_entry(path)?;
    let parent = backend.directory(Some(parent)).await.map_err(file_error)?;
    Ok(child_path(&parent, name))
}

fn file_error(error: io::Error) -> TerminalError {
    use io::ErrorKind;
    let code = match error.kind() {
        ErrorKind::NotFound => TerminalErrorCode::FileNotFound,
        ErrorKind::PermissionDenied => TerminalErrorCode::FilePermissionDenied,
        ErrorKind::AlreadyExists | ErrorKind::DirectoryNotEmpty => TerminalErrorCode::Conflict,
        ErrorKind::FileTooLarge => TerminalErrorCode::FileTooLarge,
        ErrorKind::InvalidInput | ErrorKind::NotADirectory | ErrorKind::InvalidData => {
            TerminalErrorCode::InvalidRequest
        }
        ErrorKind::ConnectionAborted
        | ErrorKind::ConnectionReset
        | ErrorKind::NotConnected
        | ErrorKind::BrokenPipe
        | ErrorKind::TimedOut => TerminalErrorCode::FileOutcomeUnknown,
        _ => TerminalErrorCode::UpstreamUnavailable,
    };
    TerminalError::new(code, error.to_string())
}

fn cancelled() -> TerminalError {
    TerminalError::new(
        TerminalErrorCode::FileOutcomeUnknown,
        "the file operation was interrupted; refresh the affected directory",
    )
}

fn check_cancel(cancel: &CancellationToken) -> TerminalResult<()> {
    if cancel.is_cancelled() {
        Err(cancelled())
    } else {
        Ok(())
    }
}

async fn cleanup_stage(backend: &Backend, path: &str) {
    // Cleanup remains best-effort when the SSH transport itself is gone.
    let cancel = CancellationToken::new();
    let cleanup = operations::remove_tree(backend, path, &cancel);
    if let Err(error) = tokio::time::timeout(Duration::from_secs(5), cleanup)
        .await
        .map_err(|_| cancelled())
        .and_then(|result| result)
    {
        tracing::warn!(code = %error.code, "terminal file staging cleanup did not complete");
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;
