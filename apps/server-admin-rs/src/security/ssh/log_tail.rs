use std::{
    collections::VecDeque,
    fs::{File, Metadata, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
    sync::Arc,
    time::SystemTime,
};

#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

use flate2::read::GzDecoder;

const TAIL_LINES: usize = 5_000;
const READ_BLOCK_BYTES: u64 = 8 * 1024;

pub(super) struct LogTailReader {
    // The configured log sources include one compressed archive.
    archive: Option<(ArchiveVersion, Arc<[String]>)>,
}

impl LogTailReader {
    pub(super) const fn new() -> Self {
        Self { archive: None }
    }

    pub(super) fn read(&mut self, path: &Path) -> io::Result<Arc<[String]>> {
        let mut options = OpenOptions::new();
        options.read(true);
        // A FIFO at a log path has to open without waiting before it can be
        // rejected by the type check on the opened descriptor.
        #[cfg(unix)]
        options.custom_flags(libc::O_NONBLOCK);
        let mut file = options.open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "SSH auth log is not a regular file",
            ));
        }
        if path.extension().is_none_or(|extension| extension != "gz") {
            return read_plain_log(&mut file, metadata.len()).map(Arc::from);
        }

        let version = ArchiveVersion::from_metadata(&metadata).ok();
        if let Some((cached_version, lines)) = &self.archive
            && version.as_ref() == Some(cached_version)
        {
            return Ok(Arc::clone(lines));
        }

        self.archive = None;
        let (lines, complete) = read_gzip_tail(&file);
        let lines: Arc<[_]> = lines.into();
        // An incomplete read can supply valid lines, but it must be retried.
        if complete
            && let Some(version) = version
            && file
                .metadata()
                .and_then(|metadata| ArchiveVersion::from_metadata(&metadata))
                .is_ok_and(|current| current == version)
        {
            self.archive = Some((version, Arc::clone(&lines)));
        }
        Ok(lines)
    }
}

#[derive(PartialEq, Eq)]
struct ArchiveVersion {
    length: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64),
    #[cfg(unix)]
    changed: (i64, i64),
    #[cfg(not(unix))]
    created: SystemTime,
}

impl ArchiveVersion {
    fn from_metadata(metadata: &Metadata) -> io::Result<Self> {
        Ok(Self {
            length: metadata.len(),
            modified: metadata.modified()?,
            #[cfg(unix)]
            identity: (metadata.dev(), metadata.ino()),
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            #[cfg(not(unix))]
            created: metadata.created()?,
        })
    }
}

fn read_plain_log(file: &mut File, length: u64) -> io::Result<Vec<String>> {
    match read_plain_tail(file, length) {
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
            // logrotate can truncate an open file between stat and read.
            read_plain_tail(file, file.metadata()?.len())
        }
        result => result,
    }
}

fn read_plain_tail(file: &mut File, mut offset: u64) -> io::Result<Vec<String>> {
    let mut blocks = Vec::new();
    let mut line_breaks = TAIL_LINES;
    while offset > 0 {
        let length = offset.min(READ_BLOCK_BYTES);
        offset -= length;
        let mut block = vec![0; length as usize];
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(&mut block)?;

        // The final newline terminates the last line without adding an empty one.
        let searchable = if blocks.is_empty() {
            block.strip_suffix(b"\n").unwrap_or(&block)
        } else {
            &block
        };
        let boundary = searchable.iter().rposition(|&byte| {
            if byte != b'\n' {
                return false;
            }
            line_breaks -= 1;
            line_breaks == 0
        });
        if let Some(boundary) = boundary {
            blocks.push(block.split_off(boundary + 1));
            break;
        }
        blocks.push(block);
    }
    let bytes: Vec<_> = blocks.into_iter().rev().flatten().collect();
    // A malformed line should not hide the valid SSH records that follow it.
    Ok(bytes
        .split_inclusive(|&byte| byte == b'\n')
        .filter_map(|line| std::str::from_utf8(without_line_ending(line)).ok())
        .map(str::to_owned)
        .collect())
}

fn read_gzip_tail(file: &File) -> (Vec<String>, bool) {
    let mut reader = BufReader::new(GzDecoder::new(file));
    let mut lines = VecDeque::with_capacity(TAIL_LINES);
    let mut line = Vec::new();
    let complete = loop {
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => break true,
            Ok(_) => {}
            Err(_) => break false,
        }
        line.truncate(without_line_ending(&line).len());
        let mut recycled = if lines.len() == TAIL_LINES {
            lines.pop_front().unwrap_or_default()
        } else {
            Vec::new()
        };
        recycled.clear();
        lines.push_back(std::mem::replace(&mut line, recycled));
    };
    (
        lines
            .into_iter()
            .filter_map(|line| String::from_utf8(line).ok())
            .collect(),
        complete,
    )
}

fn without_line_ending(line: &[u8]) -> &[u8] {
    if let Some(line) = line.strip_suffix(b"\n") {
        line.strip_suffix(b"\r").unwrap_or(line)
    } else {
        line
    }
}

#[cfg(test)]
mod tests;
