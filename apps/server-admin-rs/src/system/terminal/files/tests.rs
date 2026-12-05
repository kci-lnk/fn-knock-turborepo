use axum::body::Body;
use tokio::{fs, io::AsyncReadExt as _};
use tokio_util::sync::CancellationToken;

use super::{
    FileAction, FileSelection, TerminalErrorCode, TerminalFileCommand, TerminalFileCommandResult,
    backend::Backend, child_path, operations,
};

async fn selection(backend: &Backend, path: &str) -> FileSelection {
    FileSelection {
        path: path.into(),
        revision: backend.entry(path).await.unwrap().revision,
    }
}

async fn command(
    backend: &Backend,
    action: FileAction,
    paths: &[&str],
    directory: Option<&str>,
    name: Option<&str>,
) -> TerminalFileCommandResult {
    let mut sources = Vec::new();
    for path in paths {
        sources.push(selection(backend, path).await);
    }
    operations::run(
        backend,
        &CancellationToken::new(),
        TerminalFileCommand {
            generation: 1,
            action,
            sources,
            directory: directory.map(String::from),
            name: name.map(String::from),
        },
    )
    .await
    .unwrap()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn local_listing_reads_a_directory_below_a_search_only_parent() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let parent = directory.path().join("parent");
    let leaf = parent.join("leaf");
    fs::create_dir_all(&leaf).await.unwrap();
    fs::write(leaf.join("entry.txt"), b"abc").await.unwrap();

    fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o111))
        .await
        .unwrap();
    let backend = Backend::Local(leaf);
    let listing = async {
        let path = backend.directory(None).await?;
        backend.entries(&path).await
    }
    .await;
    fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700))
        .await
        .unwrap();

    let entries = listing.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "entry.txt");
    assert_eq!(entries[0].size, Some(3));
}

#[tokio::test]
async fn binary_upload_preserves_existing_files_and_cleans_staging() {
    let directory = tempfile::tempdir().unwrap();
    let backend = Backend::Local(directory.path().into());
    let root = backend.directory(None).await.unwrap();
    let payload = vec![0, 1, 127, 255];
    let cancel = CancellationToken::new();
    operations::upload(
        &backend,
        &cancel,
        &root,
        "中文 binary.bin",
        4,
        Body::from(payload.clone()),
    )
    .await
    .unwrap();

    let path = child_path(&root, "中文 binary.bin");
    let mut downloaded = Vec::new();
    backend
        .open_read(&path)
        .await
        .unwrap()
        .read_to_end(&mut downloaded)
        .await
        .unwrap();
    assert_eq!(downloaded, payload);

    let conflict = operations::upload(
        &backend,
        &cancel,
        &root,
        "中文 binary.bin",
        1,
        Body::from(vec![42]),
    )
    .await
    .unwrap_err();
    assert_eq!(conflict.code, TerminalErrorCode::Conflict);
    assert_eq!(fs::read(&path).await.unwrap(), payload);

    let short = operations::upload(&backend, &cancel, &root, "short", 2, Body::from(vec![42]))
        .await
        .unwrap_err();
    assert_eq!(short.code, TerminalErrorCode::InvalidRequest);
    assert_eq!(backend.entries(&root).await.unwrap().len(), 1);
}

#[tokio::test]
async fn batch_operations_copy_move_and_delete_tree_without_following_links() {
    let directory = tempfile::tempdir().unwrap();
    let backend = Backend::Local(directory.path().into());
    let root = backend.directory(None).await.unwrap();
    let source = child_path(&root, "source");
    let destination = child_path(&root, "dest");
    let moved = child_path(&root, "moved");
    let outside = child_path(&root, "outside");
    for path in [&destination, &moved, &outside] {
        fs::create_dir(path).await.unwrap();
    }
    fs::create_dir_all(child_path(&source, "empty/subdir"))
        .await
        .unwrap();
    fs::write(child_path(&source, "file"), b"original")
        .await
        .unwrap();
    fs::write(child_path(&outside, "sentinel"), b"preserve")
        .await
        .unwrap();
    fs::symlink(&outside, child_path(&source, "outside-link"))
        .await
        .unwrap();
    let second = child_path(&root, "second");
    fs::write(&second, b"another").await.unwrap();
    fs::write(child_path(&destination, "second"), b"existing")
        .await
        .unwrap();

    let copy = command(
        &backend,
        FileAction::Copy,
        &[&source, &second],
        Some(&destination),
        None,
    )
    .await;
    assert_eq!(copy.items[0].error_code, None);
    assert_eq!(copy.items[1].error_code, Some(TerminalErrorCode::Conflict));

    let copied = child_path(&destination, "source");
    assert_eq!(
        fs::read(child_path(&copied, "file")).await.unwrap(),
        b"original"
    );
    assert!(
        fs::metadata(child_path(&copied, "empty/subdir"))
            .await
            .unwrap()
            .is_dir()
    );
    assert_eq!(
        fs::read_link(child_path(&copied, "outside-link"))
            .await
            .unwrap()
            .to_str(),
        Some(outside.as_str())
    );

    let child = child_path(&source, "empty");
    let rejected = command(&backend, FileAction::Copy, &[&source], Some(&child), None).await;
    assert_eq!(
        rejected.items[0].error_code,
        Some(TerminalErrorCode::InvalidRequest)
    );

    let results = command(
        &backend,
        FileAction::Move,
        &[&copied, &second],
        Some(&moved),
        None,
    )
    .await;
    assert!(results.items.iter().all(|item| item.error_code.is_none()));
    assert!(!fs::try_exists(&copied).await.unwrap());
    assert!(!fs::try_exists(&second).await.unwrap());

    let results = command(
        &backend,
        FileAction::Delete,
        &[&child_path(&moved, "source"), &child_path(&moved, "second")],
        None,
        None,
    )
    .await;
    assert!(results.items.iter().all(|item| item.error_code.is_none()));
    assert!(backend.entries(&moved).await.unwrap().is_empty());
    assert_eq!(
        fs::read(child_path(&outside, "sentinel")).await.unwrap(),
        b"preserve"
    );
}

#[tokio::test]
async fn a_replaced_source_is_reported_instead_of_deleted() {
    let directory = tempfile::tempdir().unwrap();
    let backend = Backend::Local(directory.path().into());
    let root = backend.directory(None).await.unwrap();
    let path = child_path(&root, "source");
    fs::write(&path, b"source").await.unwrap();
    let stale = selection(&backend, &path).await;
    fs::write(child_path(&root, "replacement"), b"replacement")
        .await
        .unwrap();
    fs::rename(child_path(&root, "replacement"), &path)
        .await
        .unwrap();

    let result = operations::run(
        &backend,
        &CancellationToken::new(),
        TerminalFileCommand {
            generation: 1,
            action: FileAction::Delete,
            sources: vec![stale],
            directory: None,
            name: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        result.items[0].error_code,
        Some(TerminalErrorCode::FileEntryChanged)
    );
    assert_eq!(fs::read(&path).await.unwrap(), b"replacement");
}

#[tokio::test]
async fn archive_keeps_mixed_selection_and_empty_directories() {
    use std::io::Read as _;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir_all(root.join("logs/empty")).await.unwrap();
    fs::write(root.join("logs/latest.txt"), b"log")
        .await
        .unwrap();
    fs::write(root.join("report.bin"), [0, 1, 255])
        .await
        .unwrap();

    let directory = root.to_str().unwrap().to_owned();
    let backend = Backend::Local(root);
    let sources = vec![
        selection(&backend, &child_path(&directory, "report.bin")).await,
        selection(&backend, &child_path(&directory, "logs")).await,
    ];
    let (file, _slot) =
        super::archive::prepare(backend, CancellationToken::new(), directory, sources)
            .await
            .unwrap();
    let mut zip = zip::ZipArchive::new(file).unwrap();
    assert_eq!(zip.len(), 4);
    assert!(zip.by_name("logs/empty/").unwrap().is_dir());
    let mut report = Vec::new();
    zip.by_name("report.bin")
        .unwrap()
        .read_to_end(&mut report)
        .unwrap();
    assert_eq!(report, [0, 1, 255]);
    let mut log = String::new();
    zip.by_name("logs/latest.txt")
        .unwrap()
        .read_to_string(&mut log)
        .unwrap();
    assert_eq!(log, "log");
}

#[tokio::test]
async fn archive_stops_and_identifies_a_missing_or_unsupported_entry() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let directory = root.to_str().unwrap();
    let path = child_path(directory, "report.bin");
    fs::write(&path, b"report").await.unwrap();
    let backend = Backend::Local(root.clone());
    let missing = selection(&backend, &path).await;
    fs::remove_file(&path).await.unwrap();

    let error = super::archive::prepare(
        backend,
        CancellationToken::new(),
        directory.into(),
        vec![missing],
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, TerminalErrorCode::FileNotFound);
    assert_eq!(error.file_path.as_deref(), Some(path.as_str()));

    let nested = root.join("logs");
    fs::create_dir(&nested).await.unwrap();
    let link = nested.join("link");
    std::os::unix::fs::symlink("../report.bin", &link).unwrap();
    let backend = Backend::Local(root.clone());
    let sources = vec![selection(&backend, nested.to_str().unwrap()).await];
    let error =
        super::archive::prepare(backend, CancellationToken::new(), directory.into(), sources)
            .await
            .unwrap_err();
    assert_eq!(error.code, TerminalErrorCode::FileUnsupportedType);
    assert_eq!(error.file_path.as_deref(), link.to_str());
}
