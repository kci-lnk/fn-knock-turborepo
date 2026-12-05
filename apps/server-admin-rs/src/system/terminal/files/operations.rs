use std::{collections::HashMap, io};

use axum::body::Body;
use http_body_util::BodyExt as _;
use tokio::io::AsyncWriteExt as _;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    EntryKind, FileAction, FileItemResult, FileSelection, MAX_UPLOAD_BYTES, TerminalError,
    TerminalErrorCode, TerminalFileCommand, TerminalFileCommandResult, TerminalResult,
    backend::Backend, cancelled, check_cancel, child_path, cleanup_stage, file_error,
    resolve_entry, split_entry, valid_name, validate_path,
};

const MAX_BATCH_ITEMS: usize = 100;
const MAX_TREE_STEPS: usize = 200_000;

pub(super) async fn run(
    backend: &Backend,
    cancel: &CancellationToken,
    command: TerminalFileCommand,
) -> TerminalResult<TerminalFileCommandResult> {
    let TerminalFileCommand {
        action,
        sources,
        directory,
        name,
        ..
    } = command;
    let source_count = sources.len();
    let valid_count = match action {
        FileAction::CreateDirectory => source_count == 0,
        FileAction::Rename => source_count == 1,
        _ => (1..=MAX_BATCH_ITEMS).contains(&source_count),
    };
    if !valid_count || name.as_deref().is_some_and(|name| !valid_name(name)) {
        return Err(TerminalError::invalid("invalid file operation"));
    }
    check_cancel(cancel)?;
    let directory = match action {
        FileAction::CreateDirectory | FileAction::Copy | FileAction::Move => {
            let path = directory
                .as_deref()
                .ok_or_else(|| TerminalError::invalid("a destination directory is required"))?;
            validate_path(path)?;
            Some(backend.directory(Some(path)).await.map_err(file_error)?)
        }
        FileAction::Rename | FileAction::Delete => None,
    };

    if matches!(action, FileAction::CreateDirectory) {
        let name = required_name(name.as_deref())?;
        let path = child_path(directory.as_deref().expect("create has a directory"), name);
        check_cancel(cancel)?;
        let result = backend.create_dir(&path).await;
        return Ok(TerminalFileCommandResult {
            items: vec![item(path, result.map_err(file_error))],
        });
    }
    let mut items = Vec::with_capacity(source_count);
    for source in sources {
        let result = apply(
            backend,
            cancel,
            action,
            &source,
            directory.as_deref(),
            name.as_deref().filter(|_| source_count == 1),
        )
        .await;
        items.push(item(source.path, result));
    }
    Ok(TerminalFileCommandResult { items })
}

fn required_name(name: Option<&str>) -> TerminalResult<&str> {
    name.ok_or_else(|| TerminalError::invalid("a file name is required"))
}

fn item(path: String, result: TerminalResult<()>) -> FileItemResult {
    FileItemResult {
        path,
        error_code: result.err().map(|error| error.code),
    }
}

async fn apply(
    backend: &Backend,
    cancel: &CancellationToken,
    action: FileAction,
    selection: &FileSelection,
    directory: Option<&str>,
    name: Option<&str>,
) -> TerminalResult<()> {
    check_cancel(cancel)?;
    let source = resolve_entry(backend, &selection.path).await?;
    let entry = backend.entry(&source).await.map_err(file_error)?;
    if entry.revision != selection.revision {
        return Err(changed());
    }
    if matches!(action, FileAction::Delete) {
        return remove_tree(backend, &source, cancel).await;
    }

    let (source_directory, source_name) = split_entry(&source)?;
    let target = match action {
        FileAction::Rename => child_path(source_directory, required_name(name)?),
        _ => child_path(
            directory.expect("paste has a directory"),
            name.unwrap_or(source_name),
        ),
    };
    if source == target
        || (entry.kind == EntryKind::Directory
            && target
                .strip_prefix(&source)
                .is_some_and(|suffix| suffix.starts_with('/')))
    {
        return Err(TerminalError::invalid(
            "cannot paste or rename an entry into itself",
        ));
    }
    ensure_absent(backend, &target).await?;
    check_cancel(cancel)?;
    if matches!(action, FileAction::Rename | FileAction::Move) {
        match backend.rename(&source, &target).await {
            Ok(()) => return Ok(()),
            Err(error)
                if matches!(action, FileAction::Move)
                    && (error.kind() == io::ErrorKind::CrossesDevices
                        || (matches!(backend, Backend::Ssh { .. })
                            && error.kind() == io::ErrorKind::Other)) =>
            {
                ensure_absent(backend, &target).await?;
            }
            Err(error) => return Err(file_error(error)),
        }
    }

    let (parent, _) = split_entry(&target)?;
    let stage = staging_directory(backend, parent).await?;
    let payload = child_path(&stage, "entry");
    let result = async {
        let mut snapshot = matches!(action, FileAction::Move).then(HashMap::new);
        copy_tree(backend, &source, &payload, cancel, snapshot.as_mut()).await?;
        if backend.entry(&source).await.map_err(file_error)?.revision != entry.revision {
            return Err(changed());
        }
        check_cancel(cancel)?;
        ensure_absent(backend, &target).await?;
        check_cancel(cancel)?;
        backend
            .rename(&payload, &target)
            .await
            .map_err(file_error)?;
        if let Some(snapshot) = snapshot {
            if let Err(error) = remove_tree_checked(backend, &source, cancel, Some(&snapshot)).await
            {
                let code = if error.code == TerminalErrorCode::FileOutcomeUnknown {
                    TerminalErrorCode::FileOutcomeUnknown
                } else {
                    TerminalErrorCode::FileSourceNotRemoved
                };
                return Err(TerminalError::new(
                    code,
                    "the destination was copied; verify the source before retrying",
                ));
            }
        }
        Ok(())
    }
    .await;
    cleanup_stage(backend, &stage).await;
    result
}

pub(super) async fn upload(
    backend: &Backend,
    cancel: &CancellationToken,
    directory: &str,
    name: &str,
    length: u64,
    mut body: Body,
) -> TerminalResult<()> {
    validate_path(directory)?;
    if !valid_name(name) {
        return Err(TerminalError::invalid("invalid upload file name"));
    }
    if length > MAX_UPLOAD_BYTES {
        return Err(file_too_large());
    }
    check_cancel(cancel)?;
    let directory = backend
        .directory(Some(directory))
        .await
        .map_err(file_error)?;
    let target = child_path(&directory, name);
    ensure_absent(backend, &target).await?;
    check_cancel(cancel)?;
    let stage = staging_directory(backend, &directory).await?;
    let payload = child_path(&stage, "entry");
    let result = async {
        let mut writer = backend.create_file(&payload).await.map_err(file_error)?;
        let mut total = 0;
        while let Some(frame) = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(cancelled()),
            frame = body.frame() => frame,
        } {
            let frame = frame.map_err(|_| cancelled())?;
            if let Ok(data) = frame.into_data() {
                total += data.len() as u64;
                if total > length || total > MAX_UPLOAD_BYTES {
                    return Err(file_too_large());
                }
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(cancelled()),
                    result = writer.write_all(&data) => result.map_err(file_error)?,
                }
            }
        }
        if total != length {
            return Err(TerminalError::invalid(
                "upload body length does not match the expected file size",
            ));
        }
        writer.shutdown().await.map_err(file_error)?;
        check_cancel(cancel)?;
        ensure_absent(backend, &target).await?;
        check_cancel(cancel)?;
        backend.rename(&payload, &target).await.map_err(file_error)
    }
    .await;
    cleanup_stage(backend, &stage).await;
    result
}

async fn staging_directory(backend: &Backend, parent: &str) -> TerminalResult<String> {
    let path = child_path(parent, &format!(".fn-knock-transfer-{}", Uuid::new_v4()));
    backend
        .create_private_dir(&path)
        .await
        .map_err(file_error)?;
    Ok(path)
}

async fn ensure_absent(backend: &Backend, path: &str) -> TerminalResult<()> {
    match backend.entry(path).await {
        Ok(_) => Err(conflict("the destination already exists")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(file_error(error)),
    }
}

pub(super) fn changed() -> TerminalError {
    TerminalError::new(
        TerminalErrorCode::FileEntryChanged,
        "the source entry changed; refresh the directory",
    )
}

fn conflict(message: &'static str) -> TerminalError {
    TerminalError::new(TerminalErrorCode::Conflict, message)
}

pub(super) fn file_too_large() -> TerminalError {
    TerminalError::new(
        TerminalErrorCode::FileTooLarge,
        "the file operation exceeds its size limit",
    )
}

async fn copy_tree(
    backend: &Backend,
    source: &str,
    target: &str,
    cancel: &CancellationToken,
    mut snapshot: Option<&mut HashMap<String, String>>,
) -> TerminalResult<()> {
    enum Step {
        Copy(String, String),
        FinishDirectory(String, Option<u32>),
    }
    let mut pending = vec![Step::Copy(source.into(), target.into())];
    for _ in 0..MAX_TREE_STEPS {
        check_cancel(cancel)?;
        let Some(step) = pending.pop() else {
            return Ok(());
        };
        let (source, target) = match step {
            Step::Copy(source, target) => (source, target),
            Step::FinishDirectory(path, mode) => {
                backend.set_mode(&path, mode).await.map_err(file_error)?;
                continue;
            }
        };
        let entry = backend.entry(&source).await.map_err(file_error)?;
        check_cancel(cancel)?;
        if let Some(snapshot) = snapshot.as_deref_mut() {
            snapshot.insert(source.clone(), entry.revision.clone());
        }
        match entry.kind {
            EntryKind::Directory => {
                backend
                    .create_private_dir(&target)
                    .await
                    .map_err(file_error)?;
                pending.push(Step::FinishDirectory(target.clone(), entry.mode));
                for child in backend.entries(&source).await.map_err(file_error)? {
                    pending.push(Step::Copy(child.path, child_path(&target, &child.name)));
                }
            }
            EntryKind::File => {
                let mut reader = backend.open_read(&source).await.map_err(file_error)?;
                let mut writer = backend.create_file(&target).await.map_err(file_error)?;
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(cancelled()),
                    result = tokio::io::copy(&mut reader, &mut writer) => {
                        result.map_err(file_error)?;
                    }
                }
                writer.shutdown().await.map_err(file_error)?;
                if backend.entry(&source).await.map_err(file_error)?.revision != entry.revision {
                    return Err(changed());
                }
                backend
                    .set_mode(&target, entry.mode)
                    .await
                    .map_err(file_error)?;
            }
            EntryKind::Link => backend
                .copy_link(&source, &target)
                .await
                .map_err(file_error)?,
            EntryKind::Other => {
                return Err(TerminalError::invalid("this entry type cannot be copied"));
            }
        }
    }
    Err(file_too_large())
}

pub(super) async fn remove_tree(
    backend: &Backend,
    path: &str,
    cancel: &CancellationToken,
) -> TerminalResult<()> {
    remove_tree_checked(backend, path, cancel, None).await
}

async fn remove_tree_checked(
    backend: &Backend,
    path: &str,
    cancel: &CancellationToken,
    expected: Option<&HashMap<String, String>>,
) -> TerminalResult<()> {
    let mut removed_any = false;
    let result = async {
        let mut pending = vec![(path.to_string(), false)];
        for _ in 0..MAX_TREE_STEPS {
            check_cancel(cancel)?;
            let Some((path, visited)) = pending.pop() else {
                return Ok(());
            };
            if visited {
                backend.remove_dir(&path).await.map_err(file_error)?;
                removed_any = true;
                continue;
            }
            let entry = backend.entry(&path).await.map_err(file_error)?;
            if expected.is_some_and(|expected| expected.get(&path) != Some(&entry.revision)) {
                return Err(changed());
            }
            check_cancel(cancel)?;
            if entry.kind == EntryKind::Directory {
                let children = backend.entries(&path).await.map_err(file_error)?;
                pending.push((path, true));
                pending.extend(children.into_iter().map(|entry| (entry.path, false)));
            } else {
                backend.unlink(&path).await.map_err(file_error)?;
                removed_any = true;
            }
        }
        Err(file_too_large())
    }
    .await;
    result.map_err(|error| {
        if removed_any && error.code != TerminalErrorCode::FileOutcomeUnknown {
            TerminalError::new(
                TerminalErrorCode::FilePartialDelete,
                "some items were removed; refresh the directory",
            )
        } else {
            error
        }
    })
}
