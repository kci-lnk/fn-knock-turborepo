//! Separate, owner-only channel for fnOS CGI. A TCP loopback caller cannot
//! create the extension, regardless of which HTTP headers it supplies.
use super::lan::TrustedCgi;
use crate::{runtime_profile, state::AppState};
use axum::serve::Listener;
use std::{
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tokio::net::UnixListener;

struct CgiListener {
    socket: UnixListener,
    path: PathBuf,
    identity: std::fs::Metadata,
}

impl Listener for CgiListener {
    type Io = tokio::net::UnixStream;
    type Addr = tokio::net::unix::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (stream, addr) = Listener::accept(&mut self.socket).await;
            // Even if socket permissions drift, only a process with the app's
            // effective user ID can supply a CGI address.
            if stream
                .peer_cred()
                .is_ok_and(|cred| cred.uid() == self.identity.uid())
            {
                return (stream, addr);
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.socket.local_addr()
    }
}

impl Drop for CgiListener {
    fn drop(&mut self) {
        if let Ok(meta) = std::fs::symlink_metadata(&self.path)
            && (meta.dev(), meta.ino()) == (self.identity.dev(), self.identity.ino())
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn bind(dir: &Path) -> std::io::Result<CgiListener> {
    use std::{fs, io::ErrorKind};
    let parent = fs::metadata(dir)?;
    let private = dir.join("terminal-cgi");
    match fs::DirBuilder::new().mode(0o700).create(&private) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let meta = fs::symlink_metadata(&private)?;
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    if !meta.is_dir()
        || meta.uid() != uid
        || meta.uid() != parent.uid()
        || meta.permissions().mode() & 0o077 != 0
        || parent.permissions().mode() & 0o002 != 0
    {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let path = private.join("peer.sock");
    if let Ok(metadata) = fs::symlink_metadata(&path) {
        if !metadata.file_type().is_socket() || metadata.uid() != meta.uid() {
            return Err(ErrorKind::PermissionDenied.into());
        }
        match std::os::unix::net::UnixStream::connect(&path) {
            Err(error) if error.kind() == ErrorKind::ConnectionRefused => fs::remove_file(&path)?,
            _ => return Err(ErrorKind::AddrInUse.into()),
        }
    }
    let socket = UnixListener::bind(&path)?;
    let identity = fs::symlink_metadata(&path)?;
    let listener = CgiListener {
        socket,
        path,
        identity,
    };
    fs::set_permissions(&listener.path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

pub(super) fn start(state: &AppState) {
    if !matches!(
        runtime_profile::deployment_target(state).as_str(),
        "fpk" | "fpk-lite"
    ) {
        return;
    }
    let listener = match bind(&state.settings.data_dir) {
        Ok(listener) => listener,
        Err(error) => {
            tracing::warn!(%error,"terminal CGI source channel unavailable");
            return;
        }
    };
    let app = super::terminal_routes()
        .layer(axum::Extension(TrustedCgi))
        .layer(axum::middleware::map_response(
            |mut response: axum::response::Response| async move {
                crate::http_utils::apply_no_store_headers(response.headers_mut());
                response
            },
        ))
        .with_state(state.clone());
    let shutdown = state.shutdown.clone();
    state.spawn_background("terminal-cgi", async move {
        if let Err(error) = axum::serve(listener, app)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
        {
            tracing::warn!(%error,"terminal CGI source channel stopped");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn listener_cleans_its_socket_without_removing_a_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("terminal-cgi/peer.sock");
        let first = bind(dir.path()).unwrap();
        assert!(bind(dir.path()).is_err());
        drop(first);
        assert!(!path.exists());
        let old = bind(dir.path()).unwrap();
        std::fs::remove_file(&path).unwrap();
        let replacement = bind(dir.path()).unwrap();
        drop(old);
        assert!(path.exists());
        drop(replacement);
        assert!(!path.exists());
    }
}
