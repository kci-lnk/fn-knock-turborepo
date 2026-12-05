use std::{
    collections::HashSet,
    fs::File,
    io::{self, Seek as _, Write as _},
};

use tokio::{
    io::AsyncReadExt as _,
    runtime::Handle,
    sync::{Semaphore, SemaphorePermit},
};
use tokio_util::sync::CancellationToken;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::{
    Backend, EntryKind, FileSelection, MAX_UPLOAD_BYTES, TerminalError, TerminalErrorCode,
    TerminalResult,
    backend::MAX_DIRECTORY_ENTRIES,
    cancelled, check_cancel, file_error,
    operations::{changed, file_too_large},
    split_entry, validate_path,
};

static ARCHIVE_SLOTS: Semaphore = Semaphore::const_new(2);

pub(super) async fn prepare(
    backend: Backend,
    cancel: CancellationToken,
    directory: String,
    sources: Vec<FileSelection>,
) -> TerminalResult<(File, SemaphorePermit<'static>)> {
    let slot = ARCHIVE_SLOTS.try_acquire().map_err(|_| {
        TerminalError::new(
            TerminalErrorCode::ResourceBusy,
            "too many active ZIP downloads",
        )
    })?;
    // Keep the slot through encoding and download, including worker cleanup
    // when the request disconnects before encoding finishes.
    let runtime = Handle::current();
    tokio::task::spawn_blocking(move || {
        let file = runtime.block_on(async {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(cancelled()),
                result = write_archive(&backend, &cancel, &directory, sources) => result,
            }
        })?;
        Ok((file, slot))
    })
    .await
    .map_err(|_| cancelled())?
}

async fn write_archive(
    backend: &Backend,
    cancel: &CancellationToken,
    directory: &str,
    sources: Vec<FileSelection>,
) -> TerminalResult<File> {
    validate_path(directory)?;
    if sources.is_empty() {
        return Err(TerminalError::invalid("select entries to download"));
    }
    if sources.len() > MAX_DIRECTORY_ENTRIES {
        return Err(file_too_large());
    }

    let canonical = backend
        .directory(Some(directory))
        .await
        .map_err(|error| file_error(error).with_file_path(directory))?;
    let mut seen = HashSet::new();
    let mut pending = Vec::new();
    for source in sources.into_iter().rev() {
        let (parent, name) = split_entry(&source.path)?;
        if parent != canonical || !seen.insert(source.path.clone()) {
            return Err(
                TerminalError::invalid("select distinct entries in the current directory")
                    .with_file_path(source.path),
            );
        }
        let name = name.to_owned();
        pending.push((source, name));
    }

    let mut zip = ZipWriter::new(tempfile::tempfile().map_err(file_error)?);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(1));
    let mut total = 0;
    let mut remaining_entries = MAX_DIRECTORY_ENTRIES;
    let mut buffer = vec![0; 64 * 1024];

    while let Some((source, name)) = pending.pop() {
        let path = source.path;
        let at_path = |error: io::Error| file_error(error).with_file_path(&path);
        check_cancel(cancel)?;
        validate_path(&path).map_err(|error| error.with_file_path(&path))?;
        remaining_entries -= 1;
        // Backslashes and drive prefixes are interpreted as paths by some
        // extractors. Archive names must be portable relative paths.
        let leaf = name.rsplit('/').next().unwrap_or_default();
        if leaf.contains(['\\', ':']) {
            return Err(TerminalError::new(
                TerminalErrorCode::FileUnsupportedType,
                "the entry name cannot be used in a portable ZIP archive",
            )
            .with_file_path(path));
        }
        let entry = backend.entry(&path).await.map_err(at_path)?;
        if entry.revision != source.revision {
            return Err(changed().with_file_path(path));
        }
        match entry.kind {
            EntryKind::Directory => {
                let resolved = backend.directory(Some(&path)).await.map_err(at_path)?;
                if resolved != path {
                    return Err(changed().with_file_path(path));
                }
                let children = backend.archive_entries(&path).await?;
                if children.len() + pending.len() > remaining_entries {
                    return Err(file_too_large().with_file_path(path));
                }
                zip.add_directory(format!("{name}/"), SimpleFileOptions::default())
                    .map_err(|error| at_path(error.into()))?;
                for child in children.into_iter().rev() {
                    pending.push((
                        FileSelection {
                            path: child.path,
                            revision: child.revision,
                        },
                        format!("{name}/{}", child.name),
                    ));
                }
            }
            EntryKind::File => {
                let remaining_bytes = MAX_UPLOAD_BYTES - total;
                if entry.size.is_some_and(|size| size > remaining_bytes) {
                    return Err(file_too_large().with_file_path(path));
                }
                let mut reader = backend.open_read(&path).await.map_err(at_path)?;
                zip.start_file(name, options)
                    .map_err(|error| at_path(error.into()))?;
                let mut bytes = 0;
                loop {
                    check_cancel(cancel)?;
                    let read = reader.read(&mut buffer).await.map_err(at_path)?;
                    if read == 0 {
                        break;
                    }
                    bytes += read as u64;
                    if bytes > remaining_bytes {
                        return Err(file_too_large().with_file_path(path));
                    }
                    zip.write_all(&buffer[..read]).map_err(at_path)?;
                }
                if entry.size.is_some_and(|size| size != bytes)
                    || backend.entry(&path).await.map_err(at_path)?.revision != entry.revision
                {
                    return Err(changed().with_file_path(path));
                }
                total += bytes;
            }
            EntryKind::Link | EntryKind::Other => {
                return Err(TerminalError::new(
                    TerminalErrorCode::FileUnsupportedType,
                    "only regular files and directories can be added to a ZIP archive",
                )
                .with_file_path(path));
            }
        }
    }

    check_cancel(cancel)?;
    let mut file = zip.finish().map_err(|error| file_error(error.into()))?;
    file.rewind().map_err(file_error)?;
    Ok(file)
}
