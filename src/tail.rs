//! Follow a log file another program writes and hand each new line to a callback.
use std::{path::Path, time::Duration};

use tokio::io::{AsyncReadExt, AsyncSeekExt};

const POLL: Duration = Duration::from_millis(500);
/// Most bytes read in one poll; a bigger jump (a file replaced by a long one) shows only its end.
const MAX_READ: u64 = 1 << 20;

/// Emit lines appended to `path` from now on, until dropped. A missing file is waited for;
/// a file that shrinks (rotated or rewritten) is read again from its start.
pub async fn follow(path: &Path, mut emit: impl FnMut(String)) {
    let mut pos = tokio::fs::metadata(path).await.ok().map(|m| m.len());
    let mut partial = Vec::new();
    loop {
        tokio::time::sleep(POLL).await;
        let Ok(mut file) = tokio::fs::File::open(path).await else {
            pos = None;
            continue;
        };
        let Ok(len) = file.metadata().await.map(|m| m.len()) else {
            continue;
        };
        let mut start = match pos {
            Some(p) if p <= len => p,
            _ => {
                partial.clear();
                0
            }
        };
        if len - start > MAX_READ {
            start = len - MAX_READ;
            partial.clear();
        }
        pos = Some(len);
        let mut buf = Vec::new();
        if start < len
            && file.seek(std::io::SeekFrom::Start(start)).await.is_ok()
            && file.take(len - start).read_to_end(&mut buf).await.is_ok()
        {
            partial.extend_from_slice(&buf);
            while let Some(i) = partial.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = partial.drain(..=i).collect();
                emit(String::from_utf8_lossy(&line).trim_end().to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[tokio::test]
    async fn follows_appends_and_rewrites() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.log");
        std::fs::write(&path, "old\n").unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let p = path.clone();
        let task = tokio::spawn(async move { follow(&p, |l| drop(tx.send(l))).await });
        let mut next = async || {
            tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap()
        };
        tokio::time::sleep(POLL / 5).await; // let the task note the file's size first
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(b"one\r\ntw").unwrap();
        tokio::time::sleep(POLL * 2).await;
        f.write_all(b"o\n").unwrap();
        assert_eq!(next().await, "one");
        assert_eq!(next().await, "two");
        drop(f);
        std::fs::write(&path, "new\n").unwrap(); // shorter than before: read from the start
        assert_eq!(next().await, "new");
        task.abort();
    }
}
