use std::{
    io::{self, ErrorKind},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use russh_sftp::{
    client::{SftpSession, error::Error as SftpError},
    protocol::{FileAttributes, FileType, OpenFlags, StatusCode},
};
use tokio::{
    fs,
    io::{AsyncRead, AsyncWrite},
    sync::OnceCell,
};

use super::{EntryKind, FileEntry, child_path, file_error, valid_name};
use crate::system::terminal::{
    domain::{TerminalError, TerminalErrorCode, TerminalResult},
    ssh::HostKeyHandler,
};

// Keep SSH file management available on platforms without an integrated PTY.
macro_rules! local_operation {
    ($method:ident($($argument:expr),* $(,)?)) => {{
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        { super::local::$method($($argument),*).await }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        { Err(io::Error::new(ErrorKind::Unsupported, "local file operations are unavailable")) }
    }};
}

pub(super) const MAX_DIRECTORY_ENTRIES: usize = 20_000;

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Debug)]
pub(super) struct DirectoryEntryReadError {
    pub(super) path: String,
    pub(super) cause: io::Error,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl std::fmt::Display for DirectoryEntryReadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.cause.fmt(formatter)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl std::error::Error for DirectoryEntryReadError {}

pub(super) type Reader = Box<dyn AsyncRead + Unpin + Send>;
pub(super) type Writer = Box<dyn AsyncWrite + Unpin + Send>;

#[derive(Clone)]
pub(in crate::system::terminal) enum FileSource {
    Local(PathBuf),
    Ssh(Arc<russh::client::Handle<HostKeyHandler>>),
}

pub(super) enum Backend {
    Local(PathBuf),
    Ssh {
        session: SftpSession,
        reverse_symlink_arguments: OnceCell<bool>,
    },
}

impl FileSource {
    pub(super) async fn connect(self) -> TerminalResult<Backend> {
        let connection = match self {
            Self::Local(directory) => return Ok(Backend::Local(directory)),
            Self::Ssh(connection) => connection,
        };
        let opened = tokio::time::timeout(Duration::from_secs(10), async {
            let mut channel = connection
                .channel_open_session()
                .await
                .map_err(io::Error::other)?;
            channel
                .request_subsystem(true, "sftp")
                .await
                .map_err(io::Error::other)?;
            loop {
                match channel.wait().await {
                    Some(russh::ChannelMsg::Success) => break,
                    Some(russh::ChannelMsg::Failure | russh::ChannelMsg::Close) | None => {
                        let _ = channel.close().await;
                        return Err(io::Error::new(
                            ErrorKind::Unsupported,
                            "the SSH server rejected SFTP",
                        ));
                    }
                    _ => {}
                }
            }
            let sftp = SftpSession::new(channel.into_stream())
                .await
                .map_err(sftp_error)?;
            sftp.set_timeout(15);
            Ok::<_, io::Error>(sftp)
        })
        .await;
        opened
            .ok()
            .and_then(Result::ok)
            .map(|session| Backend::Ssh {
                session,
                reverse_symlink_arguments: OnceCell::new(),
            })
            .ok_or_else(|| {
                TerminalError::new(
                    TerminalErrorCode::FileServiceUnavailable,
                    "could not open the terminal's SFTP subsystem",
                )
            })
    }
}

impl Backend {
    pub(super) async fn directory(&self, path: Option<&str>) -> io::Result<String> {
        let resolved = match self {
            Self::Local(start) => {
                let path = path.map(std::path::Path::new).unwrap_or(start);
                fs::canonicalize(path)
                    .await?
                    .into_os_string()
                    .into_string()
                    .map_err(|_| {
                        io::Error::new(ErrorKind::InvalidData, "directory path is not UTF-8")
                    })?
            }
            Self::Ssh { session: sftp, .. } => sftp
                .canonicalize(path.unwrap_or("."))
                .await
                .map_err(sftp_error)?,
        };
        if self.entry(&resolved).await?.kind != EntryKind::Directory {
            return Err(io::Error::new(
                ErrorKind::NotADirectory,
                "path is not a directory",
            ));
        }
        Ok(resolved)
    }

    pub(super) async fn entry(&self, path: &str) -> io::Result<FileEntry> {
        match self {
            Self::Local(_) => local_operation!(entry(path)),
            Self::Ssh { session: sftp, .. } => Ok(remote_entry(
                path,
                path.rsplit('/').next().unwrap_or_default(),
                sftp.symlink_metadata(path).await.map_err(sftp_error)?,
            )),
        }
    }

    pub(super) async fn entries(&self, directory: &str) -> io::Result<Vec<FileEntry>> {
        self.list_entries(directory, true).await
    }

    pub(super) async fn archive_entries(&self, directory: &str) -> TerminalResult<Vec<FileEntry>> {
        self.list_entries(directory, false).await.map_err(|error| {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            let path = error
                .get_ref()
                .and_then(|cause| cause.downcast_ref::<DirectoryEntryReadError>())
                .map(|failure| failure.path.as_str())
                .unwrap_or(directory);
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            let path = directory;

            let path = path.to_owned();
            file_error(error).with_file_path(path)
        })
    }

    async fn list_entries(
        &self,
        directory: &str,
        allow_missing: bool,
    ) -> io::Result<Vec<FileEntry>> {
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let _ = allow_missing;
        let mut entries = Vec::new();
        match self {
            Self::Local(_) => {
                return local_operation!(entries(directory, MAX_DIRECTORY_ENTRIES, allow_missing));
            }
            Self::Ssh { session: sftp, .. } => {
                let directory_entries = sftp.read_dir(directory).await.map_err(sftp_error)?;
                for entry in directory_entries {
                    let name = entry.file_name();
                    if !valid_name(&name) {
                        return Err(io::Error::new(
                            ErrorKind::InvalidData,
                            "invalid SFTP filename",
                        ));
                    }
                    let path = child_path(directory, &name);
                    entries.push(remote_entry(&path, &name, entry.metadata()));
                    if entries.len() > MAX_DIRECTORY_ENTRIES {
                        return Err(io::Error::new(
                            ErrorKind::FileTooLarge,
                            "too many directory entries",
                        ));
                    }
                }
            }
        }
        Ok(entries)
    }

    pub(super) async fn open_read(&self, path: &str) -> io::Result<Reader> {
        match self {
            Self::Local(_) => local_operation!(open_read(path)),
            Self::Ssh { session: sftp, .. } => {
                if self.entry(path).await?.kind != EntryKind::File {
                    return Err(io::Error::new(
                        ErrorKind::InvalidInput,
                        "a regular file is required",
                    ));
                }
                Ok(Box::new(sftp.open(path).await.map_err(sftp_error)?))
            }
        }
    }

    pub(super) async fn create_file(&self, path: &str) -> io::Result<Writer> {
        match self {
            Self::Local(_) => local_operation!(create_file(path)),
            Self::Ssh { session: sftp, .. } => Ok(Box::new(
                sftp.open_with_flags(
                    path,
                    OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                )
                .await
                .map_err(sftp_error)?,
            )),
        }
    }

    pub(super) async fn create_private_dir(&self, path: &str) -> io::Result<()> {
        match self {
            Self::Local(_) => local_operation!(create_dir(path, 0o700)),
            Self::Ssh { .. } => {
                self.create_dir(path).await?;
                if let Err(error) = self.set_mode(path, Some(0o700)).await {
                    let _ = self.remove_dir(path).await;
                    return Err(error);
                }
                Ok(())
            }
        }
    }

    pub(super) async fn set_mode(&self, path: &str, mode: Option<u32>) -> io::Result<()> {
        let Some(mode) = mode.map(|mode| mode & 0o777) else {
            return Ok(());
        };
        match self {
            Self::Local(_) => local_operation!(set_mode(path, mode)),
            Self::Ssh { session: sftp, .. } => {
                let mut attributes = FileAttributes::empty();
                attributes.permissions = Some(mode);
                sftp.set_metadata(path, attributes)
                    .await
                    .map_err(sftp_error)
            }
        }
    }

    pub(super) async fn create_dir(&self, path: &str) -> io::Result<()> {
        match self {
            Self::Local(_) => local_operation!(create_dir(path, 0o777)),
            Self::Ssh { session: sftp, .. } => sftp.create_dir(path).await.map_err(sftp_error),
        }
    }

    pub(super) async fn copy_link(&self, from: &str, to: &str) -> io::Result<()> {
        match self {
            Self::Local(_) => local_operation!(copy_link(from, to)),
            Self::Ssh {
                session,
                reverse_symlink_arguments,
            } => {
                let target = session.read_link(from).await.map_err(sftp_error)?;
                let reverse = reverse_symlink_arguments
                    .get_or_try_init(|| detect_symlink_order(session, to))
                    .await?;
                if *reverse {
                    session.symlink(target, to).await.map_err(sftp_error)
                } else {
                    session.symlink(to, target).await.map_err(sftp_error)
                }
            }
        }
    }

    pub(super) async fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        match self {
            Self::Local(_) => local_operation!(rename(from, to)),
            Self::Ssh { session: sftp, .. } => sftp.rename(from, to).await.map_err(sftp_error),
        }
    }

    pub(super) async fn unlink(&self, path: &str) -> io::Result<()> {
        match self {
            Self::Local(_) => local_operation!(remove(path, false)),
            Self::Ssh { session: sftp, .. } => sftp.remove_file(path).await.map_err(sftp_error),
        }
    }

    pub(super) async fn remove_dir(&self, path: &str) -> io::Result<()> {
        match self {
            Self::Local(_) => local_operation!(remove(path, true)),
            Self::Ssh { session: sftp, .. } => sftp.remove_dir(path).await.map_err(sftp_error),
        }
    }
}

// OpenSSH reverses the SFTP v3 symlink arguments. Probe with two unused
// names inside the private staging tree so either order stays in that tree.
async fn detect_symlink_order(sftp: &SftpSession, destination: &str) -> io::Result<bool> {
    let (directory, _) = super::split_entry(destination).map_err(io::Error::other)?;
    let probe = uuid::Uuid::new_v4();
    let first = child_path(directory, &format!(".fn-knock-link-{probe}-a"));
    let second = child_path(directory, &format!(".fn-knock-link-{probe}-b"));
    sftp.symlink(&first, &second).await.map_err(sftp_error)?;
    for (link, target, reverse) in [(&first, &second, false), (&second, &first, true)] {
        match sftp.read_link(link).await {
            Ok(actual) if actual == *target => {
                sftp.remove_file(link).await.map_err(sftp_error)?;
                return Ok(reverse);
            }
            Err(error) if sftp_error(error.clone()).kind() == ErrorKind::NotFound => {}
            Ok(_) => {}
            Err(error) => return Err(sftp_error(error)),
        }
    }
    Err(io::Error::new(
        ErrorKind::InvalidData,
        "the SFTP server returned an unknown symbolic link format",
    ))
}

fn remote_entry(path: &str, name: &str, metadata: FileAttributes) -> FileEntry {
    let kind = match metadata.file_type() {
        FileType::Dir => EntryKind::Directory,
        FileType::File => EntryKind::File,
        FileType::Symlink => EntryKind::Link,
        _ => EntryKind::Other,
    };
    FileEntry {
        path: path.into(),
        name: name.into(),
        kind,
        size: metadata.size.filter(|_| kind == EntryKind::File),
        modified: metadata.mtime.map(u64::from),
        revision: format!(
            "{kind:?}:{:?}:{:?}:{:?}",
            metadata.size, metadata.mtime, metadata.permissions
        ),
        mode: metadata.permissions,
    }
}

fn sftp_error(error: SftpError) -> io::Error {
    let kind = match &error {
        SftpError::Status(status) => match status.status_code {
            StatusCode::NoSuchFile => ErrorKind::NotFound,
            StatusCode::PermissionDenied => ErrorKind::PermissionDenied,
            StatusCode::OpUnsupported => ErrorKind::Unsupported,
            StatusCode::NoConnection | StatusCode::ConnectionLost => ErrorKind::NotConnected,
            _ => ErrorKind::Other,
        },
        SftpError::Timeout => ErrorKind::TimedOut,
        SftpError::Limited(_) => ErrorKind::FileTooLarge,
        SftpError::IO(_) | SftpError::UnexpectedBehavior(_) => ErrorKind::ConnectionAborted,
        _ => ErrorKind::Other,
    };
    io::Error::new(kind, error)
}
