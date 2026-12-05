use axum::{
    body::Body,
    extract::State,
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use serde::Deserialize;
use tokio::{
    io::{AsyncRead, AsyncReadExt as _},
    sync::mpsc,
};
use tokio_stream::wrappers::ReceiverStream;
use utoipa::IntoParams;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::system::terminal::{
    access::TerminalAccess,
    http::{TerminalErrorEnvelope, TerminalId, TerminalJson, TerminalQuery, terminal_error},
};
use crate::{response, state::AppState};

use super::{
    EntryKind, FileAccess, MAX_UPLOAD_BYTES, TerminalError, TerminalFileArchive,
    TerminalFileCommand, TerminalFileCommandResult, TerminalFileListing, TerminalResult, archive,
    cancelled, check_cancel, file_error, operations, resolve_entry, validate_path,
};

pub(in crate::system::terminal) fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list))
        .routes(routes!(command))
        .routes(routes!(upload))
        .routes(routes!(download))
        .routes(routes!(download_archive))
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct BrowseQuery {
    generation: u64,
    path: Option<String>,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct UploadQuery {
    generation: u64,
    directory: String,
    name: String,
    length: u64,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct DownloadQuery {
    generation: u64,
    path: String,
}

#[utoipa::path(
    get, path = "/api/admin/terminal/attachments/{id}/files", tag = "terminal",
    params(("id" = String, Path), BrowseQuery),
    responses((status = 200, body = TerminalFileListing), (status = 409, body = TerminalErrorEnvelope), (status = 502, body = TerminalErrorEnvelope))
)]
async fn list(
    access: TerminalAccess,
    State(state): State<AppState>,
    TerminalId(id): TerminalId,
    TerminalQuery(query): TerminalQuery<BrowseQuery>,
) -> Response {
    let result = async {
        let files = authorize(access, &state, &id, query.generation).await?;
        let backend = files.connect().await?;
        if let Some(path) = query.path.as_deref() {
            validate_path(path)?;
        }
        let result = tokio::select! {
            biased;
            _ = files.cancel.cancelled() => return Err(cancelled()),
            result = async {
                let path = backend.directory(query.path.as_deref()).await?;
                let mut entries = backend.entries(&path).await?;
                entries.sort_by(|left, right| {
                    (right.kind == EntryKind::Directory).cmp(&(left.kind == EntryKind::Directory))
                        .then_with(|| left.name.cmp(&right.name))
                });
                let parent = path.rsplit_once('/').filter(|(_, name)| !name.is_empty())
                    .map(|(parent, _)| if parent.is_empty() { "/".into() } else { parent.into() });
                Ok(TerminalFileListing { path, parent, entries, max_upload_bytes: MAX_UPLOAD_BYTES })
            } => result,
        };
        result.map_err(file_error)
    }.await;
    json(result)
}

#[utoipa::path(
    post, path = "/api/admin/terminal/attachments/{id}/files/commands", tag = "terminal",
    params(("id" = String, Path)), request_body = TerminalFileCommand,
    responses((status = 200, body = TerminalFileCommandResult), (status = 409, body = TerminalErrorEnvelope), (status = 502, body = TerminalErrorEnvelope))
)]
async fn command(
    access: TerminalAccess,
    State(state): State<AppState>,
    TerminalId(id): TerminalId,
    TerminalJson(command): TerminalJson<TerminalFileCommand>,
) -> Response {
    let result = async {
        let files = authorize(access, &state, &id, command.generation).await?;
        let _cancel_on_disconnect = files.cancel.clone().drop_guard();
        tokio::spawn(async move {
            let backend = files.connect().await?;
            operations::run(&backend, &files.cancel, command).await
        })
        .await
        .map_err(|_| cancelled())?
    }
    .await;
    json(result)
}

#[utoipa::path(
    post, path = "/api/admin/terminal/attachments/{id}/files/upload", tag = "terminal",
    params(("id" = String, Path), UploadQuery),
    request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses((status = 200), (status = 409, body = TerminalErrorEnvelope), (status = 413, body = TerminalErrorEnvelope))
)]
async fn upload(
    access: TerminalAccess,
    State(state): State<AppState>,
    TerminalId(id): TerminalId,
    TerminalQuery(query): TerminalQuery<UploadQuery>,
    body: Body,
) -> Response {
    let result = async {
        let files = authorize(access, &state, &id, query.generation).await?;
        if query.length > MAX_UPLOAD_BYTES {
            return Err(operations::file_too_large());
        }
        let _cancel_on_disconnect = files.cancel.clone().drop_guard();
        tokio::spawn(async move {
            let backend = files.connect().await?;
            operations::upload(
                &backend,
                &files.cancel,
                &query.directory,
                &query.name,
                query.length,
                body,
            )
            .await
        })
        .await
        .map_err(|_| cancelled())?
    }
    .await;
    match result {
        Ok(()) => response::success_empty().into_response(),
        Err(error) => terminal_error(error),
    }
}

#[utoipa::path(
    get, path = "/api/admin/terminal/attachments/{id}/files/download", tag = "terminal",
    params(("id" = String, Path), DownloadQuery),
    responses((status = 200, body = Vec<u8>, content_type = "application/octet-stream"), (status = 404, body = TerminalErrorEnvelope), (status = 409, body = TerminalErrorEnvelope))
)]
async fn download(
    access: TerminalAccess,
    State(state): State<AppState>,
    TerminalId(id): TerminalId,
    TerminalQuery(query): TerminalQuery<DownloadQuery>,
) -> Response {
    let result = async {
        let files = authorize(access, &state, &id, query.generation).await?;
        let backend = files.connect().await?;
        let path = resolve_entry(&backend, &query.path).await?;
        let entry = backend.entry(&path).await.map_err(file_error)?;
        if entry.kind != EntryKind::File {
            return Err(TerminalError::invalid(
                "only regular files can be downloaded",
            ));
        }
        check_cancel(&files.cancel)?;
        let reader = backend.open_read(&path).await.map_err(file_error)?;
        check_cancel(&files.cancel)?;
        download_response(
            reader,
            files,
            backend,
            &entry.name,
            entry.size,
            "application/octet-stream",
        )
    }
    .await;
    result.unwrap_or_else(terminal_error)
}

#[utoipa::path(
    post, path = "/api/admin/terminal/attachments/{id}/files/archive", tag = "terminal",
    params(("id" = String, Path)), request_body = TerminalFileArchive,
    responses((status = 200, body = Vec<u8>, content_type = "application/zip"),
        (status = 400, body = TerminalErrorEnvelope), (status = 403, body = TerminalErrorEnvelope),
        (status = 404, body = TerminalErrorEnvelope), (status = 409, body = TerminalErrorEnvelope),
        (status = 413, body = TerminalErrorEnvelope), (status = 503, body = TerminalErrorEnvelope))
)]
async fn download_archive(
    access: TerminalAccess,
    State(state): State<AppState>,
    TerminalId(id): TerminalId,
    TerminalJson(request): TerminalJson<TerminalFileArchive>,
) -> Response {
    let result = async {
        let files = authorize(access, &state, &id, request.generation).await?;
        let cancel_on_disconnect = files.cancel.clone().drop_guard();
        let backend = files.connect().await?;
        let (archive, slot) = archive::prepare(
            backend,
            files.cancel.clone(),
            request.directory,
            request.sources,
        )
        .await?;
        let length = archive.metadata().map_err(file_error)?.len();
        check_cancel(&files.cancel)?;
        cancel_on_disconnect.disarm();
        download_response(
            tokio::fs::File::from_std(archive),
            files,
            slot,
            "files.zip",
            Some(length),
            "application/zip",
        )
    }
    .await;
    result.unwrap_or_else(terminal_error)
}

fn download_response(
    reader: impl AsyncRead + Unpin + Send + 'static,
    files: FileAccess,
    keep_alive: impl Send + 'static,
    filename: &str,
    length: Option<u64>,
    content_type: &'static str,
) -> TerminalResult<Response> {
    let filename: String = url::form_urlencoded::byte_serialize(filename.as_bytes()).collect();
    let disposition = format!(
        "attachment; filename=\"download\"; filename*=UTF-8''{}",
        filename.replace('+', "%20")
    );
    let disposition = HeaderValue::from_str(&disposition)
        .map_err(|_| TerminalError::invalid("invalid download name"))?;
    let (sender, receiver) = mpsc::channel(2);
    tokio::spawn(async move {
        let _keep_alive = keep_alive;
        let mut reader = reader.take(length.unwrap_or(u64::MAX));
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let read = tokio::select! {
                biased;
                _ = sender.closed() => return,
                _ = files.cancel.cancelled() => {
                    let _ = sender.try_send(Err(std::io::Error::other("terminal file access expired")));
                    return;
                }
                result = reader.read(&mut buffer) => result,
            };
            let chunk = match read {
                Ok(0) => return,
                Ok(size) => Ok(Bytes::copy_from_slice(&buffer[..size])),
                Err(error) => Err(error),
            };
            let failed = chunk.is_err();
            tokio::select! {
                biased;
                _ = files.cancel.cancelled() => return,
                result = sender.send(chunk) => if result.is_err() { return; },
            }
            if failed {
                return;
            }
        }
    });

    let mut response = Body::from_stream(ReceiverStream::new(receiver)).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CONTENT_DISPOSITION, disposition);
    if let Some(length) = length {
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    }
    Ok(response)
}

// Authorize while holding the feature gate. Transfer I/O runs after it has
// been released and is revoked through the attachment's cancellation token.
async fn authorize(
    access: TerminalAccess,
    state: &AppState,
    attachment_id: &str,
    generation: u64,
) -> TerminalResult<FileAccess> {
    let files = state
        .terminal
        .attachment_files(attachment_id, generation)
        .await;
    drop(access);
    files
}

fn json<T: serde::Serialize>(result: TerminalResult<T>) -> Response {
    match result {
        Ok(value) => response::ok(value).into_response(),
        Err(error) => terminal_error(error),
    }
}
