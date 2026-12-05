//! Use directory handles for local file operations. A directory replaced by a
//! symbolic link during a recursive operation must not redirect the operation.

use std::{
    io,
    os::fd::OwnedFd,
    path::{Component, Path},
};

use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, RenameFlags, Stat};

use super::backend::{DirectoryEntryReadError, Reader, Writer};
use super::{EntryKind, FileEntry, child_path};

pub(super) async fn entry(path: &str) -> io::Result<FileEntry> {
    let path = path.to_string();
    blocking(move || {
        if path == "/" {
            let metadata = fs::fstat(open_directory("/")?)?;
            return Ok(file_entry(&path, "", metadata));
        }
        let (parent, name) = open_parent(&path)?;
        let metadata = fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(file_entry(&path, name, metadata))
    })
    .await
}

pub(super) async fn entries(
    path: &str,
    limit: usize,
    allow_missing: bool,
) -> io::Result<Vec<FileEntry>> {
    let path = path.to_string();
    blocking(move || {
        let directory = open_directory(&path)?;
        // On Linux the traversal handle is opened with O_PATH. Open the same
        // directory for reading before passing it to the directory iterator.
        let reader = fs::openat(
            &directory,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )?;
        let mut entries = Vec::new();
        for item in Dir::new(reader)? {
            let item = item?;
            let name = item.file_name().to_str().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "directory contains a non-UTF-8 name",
                )
            })?;
            if name == "." || name == ".." {
                continue;
            }
            match fs::statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(metadata) => entries.push(file_entry(&child_path(&path, name), name, metadata)),
                Err(rustix::io::Errno::NOENT) if allow_missing => continue,
                Err(error) => {
                    let cause = io::Error::from(error);
                    return Err(io::Error::new(
                        cause.kind(),
                        DirectoryEntryReadError {
                            path: child_path(&path, name),
                            cause,
                        },
                    ));
                }
            }
            if entries.len() > limit {
                return Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    "too many directory entries",
                ));
            }
        }
        Ok(entries)
    })
    .await
}

pub(super) async fn open_read(path: &str) -> io::Result<Reader> {
    let path = path.to_string();
    let file = blocking(move || {
        let (parent, name) = open_parent(&path)?;
        let options = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let file = fs::openat(parent, name, options, Mode::empty())?;
        if FileType::from_raw_mode(fs::fstat(&file)?.st_mode) != FileType::RegularFile {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a regular file is required",
            ));
        }
        Ok(file)
    })
    .await?;
    Ok(Box::new(tokio::fs::File::from_std(file.into())))
}

pub(super) async fn create_file(path: &str) -> io::Result<Writer> {
    let path = path.to_string();
    let file = blocking(move || {
        let (parent, name) = open_parent(&path)?;
        let options =
            OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::CREATE | OFlags::EXCL;
        Ok(fs::openat(parent, name, options, Mode::RUSR | Mode::WUSR)?)
    })
    .await?;
    Ok(Box::new(tokio::fs::File::from_std(file.into())))
}

pub(super) async fn create_dir(path: &str, mode: u32) -> io::Result<()> {
    let path = path.to_string();
    blocking(move || {
        let (parent, name) = open_parent(&path)?;
        Ok(fs::mkdirat(parent, name, Mode::from_raw_mode(mode as _))?)
    })
    .await
}

pub(super) async fn set_mode(path: &str, mode: u32) -> io::Result<()> {
    let path = path.to_string();
    blocking(move || {
        let (parent, name) = open_parent(&path)?;
        let options = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let file = fs::openat(parent, name, options, Mode::empty())?;
        Ok(fs::fchmod(file, Mode::from_raw_mode(mode as _))?)
    })
    .await
}

pub(super) async fn copy_link(from: &str, to: &str) -> io::Result<()> {
    let (from, to) = (from.to_string(), to.to_string());
    blocking(move || {
        let (source_directory, source_name) = open_parent(&from)?;
        let (target_directory, target_name) = open_parent(&to)?;
        let target = fs::readlinkat(source_directory, source_name, Vec::new())?;
        Ok(fs::symlinkat(&target, target_directory, target_name)?)
    })
    .await
}

pub(super) async fn rename(from: &str, to: &str) -> io::Result<()> {
    let (from, to) = (from.to_string(), to.to_string());
    blocking(move || {
        let (source_directory, source_name) = open_parent(&from)?;
        let (target_directory, target_name) = open_parent(&to)?;
        Ok(fs::renameat_with(
            source_directory,
            source_name,
            target_directory,
            target_name,
            RenameFlags::NOREPLACE,
        )?)
    })
    .await
}

pub(super) async fn remove(path: &str, directory: bool) -> io::Result<()> {
    let path = path.to_string();
    blocking(move || {
        let (parent, name) = open_parent(&path)?;
        let flags = if directory {
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        Ok(fs::unlinkat(parent, name, flags)?)
    })
    .await
}

fn open_parent(path: &str) -> io::Result<(OwnedFd, &str)> {
    let (parent, name) = super::split_entry(path)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.message))?;
    Ok((open_directory(parent)?, name))
}

fn open_directory(path: &str) -> io::Result<OwnedFd> {
    let flags = OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    #[cfg(target_os = "linux")]
    let flags = flags | OFlags::PATH;
    #[cfg(target_os = "macos")]
    let flags = flags | OFlags::RDONLY;
    let mut directory = fs::openat(fs::CWD, "/", flags, Mode::empty())?;
    for part in Path::new(path).components() {
        match part {
            Component::Normal(name) => {
                directory = fs::openat(&directory, name, flags, Mode::empty())?;
            }
            Component::RootDir => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "uncanonicalized directory",
                ));
            }
        }
    }
    Ok(directory)
}

fn file_entry(path: &str, name: &str, metadata: Stat) -> FileEntry {
    let mode = Mode::from_raw_mode(metadata.st_mode).as_raw_mode();
    // These Unix targets expose a 16-bit mode_t; the API uses u32.
    #[cfg(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "dragonfly"
    ))]
    let mode = u32::from(mode);
    let kind = match FileType::from_raw_mode(metadata.st_mode) {
        FileType::RegularFile => EntryKind::File,
        FileType::Directory => EntryKind::Directory,
        FileType::Symlink => EntryKind::Link,
        _ => EntryKind::Other,
    };
    FileEntry {
        path: path.into(),
        name: name.into(),
        kind,
        size: (kind == EntryKind::File)
            .then(|| u64::try_from(metadata.st_size).ok())
            .flatten(),
        modified: u64::try_from(metadata.st_mtime).ok(),
        revision: format!(
            "{}:{}:{}:{}:{}:{}:{}",
            metadata.st_dev,
            metadata.st_ino,
            metadata.st_size,
            metadata.st_mtime,
            metadata.st_mtime_nsec,
            metadata.st_ctime,
            metadata.st_ctime_nsec
        ),
        mode: Some(mode),
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}
