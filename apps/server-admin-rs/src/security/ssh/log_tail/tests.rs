use std::{fs, io::Write};

use flate2::{Compression, write::GzEncoder};

use super::*;

fn write_gzip(path: &Path, input: impl AsRef<[u8]>) {
    let mut writer = GzEncoder::new(File::create(path).unwrap(), Compression::fast());
    writer.write_all(input.as_ref()).unwrap();
    writer.finish().unwrap();
}

#[test]
fn retries_when_the_plain_log_was_truncated_after_stat() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("auth.log");
    fs::write(&path, "old log line\n".repeat(TAIL_LINES)).unwrap();
    let mut file = File::open(&path).unwrap();
    let previous_length = file.metadata().unwrap().len();
    fs::write(path, "new log line\n").unwrap();

    assert_eq!(
        read_plain_log(&mut file, previous_length).unwrap(),
        ["new log line"]
    );
}

#[test]
fn malformed_lines_count_toward_the_window_without_hiding_later_records() {
    let directory = tempfile::tempdir().unwrap();
    let plain = directory.path().join("auth.log");
    let archive = directory.path().join("auth.log.1.gz");
    let mut input = b"out of window\n".to_vec();
    input.extend(b"ordinary\n".repeat(TAIL_LINES - 2));
    input.extend_from_slice(b"invalid \xff\nvalid SSH line\n");
    fs::write(&plain, &input).unwrap();
    write_gzip(&archive, &input);

    let mut reader = LogTailReader::new();
    let lines = reader.read(&plain).unwrap();
    assert_eq!(lines.len(), TAIL_LINES - 1);
    assert_eq!(&lines[0], "ordinary");
    assert_eq!(&lines[lines.len() - 1], "valid SSH line");
    let compressed = reader.read(&archive).unwrap();
    assert_eq!(compressed, lines);
    assert!(Arc::ptr_eq(&compressed, &reader.read(&archive).unwrap()));
}

#[cfg(unix)]
#[test]
fn rejects_a_named_pipe_without_waiting_for_a_writer() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("auth.log");
    let status = std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());

    let (send, receive) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        send.send(LogTailReader::new().read(&path)).unwrap();
    });
    let error = receive
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    worker.join().unwrap();
}

#[test]
fn file_tails_match_the_legacy_line_window() {
    let directory = tempfile::tempdir().unwrap();
    let plain = directory.path().join("auth.log");
    let archive = directory.path().join("auth.log.1.gz");
    let older = "ignored\n".repeat(19);
    let tail = format!(
        "\n{}{}\r\nlast line\r",
        "城市\r\n".repeat(TAIL_LINES - 3),
        "x".repeat(READ_BLOCK_BYTES as usize * 2)
    );
    for input in [
        String::new(),
        "\n\n".to_owned(),
        "one line with no newline".to_owned(),
        format!("{older}{tail}"),
        format!("{older}{tail}\n"),
    ] {
        fs::write(&plain, &input).unwrap();
        write_gzip(&archive, &input);
        let expected: Vec<_> = input.as_bytes().lines().map(Result::unwrap).collect();
        let expected = &expected[expected.len().saturating_sub(TAIL_LINES)..];
        let mut reader = LogTailReader::new();
        assert_eq!(&*reader.read(&plain).unwrap(), expected);
        assert_eq!(&*reader.read(&archive).unwrap(), expected);
    }
}

#[test]
fn archive_tail_is_reused_until_the_file_is_replaced_or_rewritten() {
    let directory = tempfile::tempdir().unwrap();
    let archive = directory.path().join("auth.log.1.gz");
    write_gzip(&archive, "first\n");
    let mut reader = LogTailReader::new();
    let first = reader.read(&archive).unwrap();
    assert!(Arc::ptr_eq(&first, &reader.read(&archive).unwrap()));

    let replacement = directory.path().join("new.gz");
    write_gzip(&replacement, "other\n");
    fs::rename(&replacement, &archive).unwrap();
    let second = reader.read(&archive).unwrap();
    assert_eq!(&*second, &["other"]);
    assert!(Arc::ptr_eq(&second, &reader.read(&archive).unwrap()));

    write_gzip(&archive, "rewritten in place\n");
    let third = reader.read(&archive).unwrap();
    assert_eq!(&*third, &["rewritten in place"]);
    assert!(Arc::ptr_eq(&third, &reader.read(&archive).unwrap()));
}

#[test]
fn a_failed_archive_read_keeps_complete_lines_and_can_be_retried() {
    let directory = tempfile::tempdir().unwrap();
    let archive = directory.path().join("auth.log.1.gz");
    let input = "recoverable line\n".repeat(2_000);
    write_gzip(&archive, &input);
    let file = fs::OpenOptions::new().write(true).open(&archive).unwrap();
    // Leave the payload intact and remove the gzip checksum and size.
    file.set_len(file.metadata().unwrap().len() - 8).unwrap();

    let mut reader = LogTailReader::new();
    let lines = reader.read(&archive).unwrap();
    assert_eq!(lines.len(), 2_000);
    assert!(reader.archive.is_none());

    write_gzip(&archive, &input);
    let recovered = reader.read(&archive).unwrap();
    assert_eq!(recovered, lines);
    assert!(Arc::ptr_eq(&recovered, &reader.read(&archive).unwrap()));
}
