//! In-memory ring buffer of tracing output, mirrored to mcpserve.log, for the settings page's Logs panel.
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Write},
    path::Path,
    sync::{Arc, Mutex},
};

use serde::Serialize;

const MAX_LINES: usize = 2000;

#[derive(Clone, Default)]
pub struct Logs(Arc<Mutex<Inner>>);

#[derive(Default)]
struct Inner {
    /// Whole lines, oldest first; line i has index next - lines.len() + i.
    lines: VecDeque<String>,
    next: u64,
    partial: Vec<u8>,
    file: Option<File>,
    /// Also copy output to stderr, for headless runs read with e.g. docker logs.
    stderr: bool,
}

#[derive(Serialize)]
pub struct Page {
    /// Index of the first returned line; greater than the requested since means older lines were dropped.
    first: u64,
    next: u64,
    lines: Vec<String>,
}

impl Logs {
    /// Capture tracing output here and in file (truncated now). A file that can't be opened is skipped.
    pub fn init(&self, file: &Path, stderr: bool) {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut inner = self.0.lock().unwrap();
        inner.file = File::create(file).ok();
        inner.stderr = stderr;
        let logs = self.clone();
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "info".into()),
            )
            .with_ansi(false)
            .with_writer(move || logs.clone())
            .init();
    }

    pub fn since(&self, since: u64) -> Page {
        let inner = self.0.lock().unwrap();
        let oldest = inner.next - inner.lines.len() as u64;
        let first = since.clamp(oldest, inner.next);
        Page {
            first,
            next: inner.next,
            lines: inner
                .lines
                .iter()
                .skip((first - oldest) as usize)
                .cloned()
                .collect(),
        }
    }
}

impl Write for Logs {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut inner = self.0.lock().unwrap();
        if let Some(file) = inner.file.as_mut() {
            let _ = file.write_all(buf);
        }
        if inner.stderr {
            let _ = io::stderr().write_all(buf);
        }
        inner.partial.extend_from_slice(buf);
        while let Some(i) = inner.partial.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = inner.partial.drain(..=i).collect();
            let line = String::from_utf8_lossy(&line).trim_end().to_string();
            if inner.lines.len() == MAX_LINES {
                inner.lines.pop_front();
            }
            inner.lines.push_back(line);
            inner.next += 1;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_since() {
        let mut logs = Logs::default();
        logs.write_all(b"a\nb").unwrap();
        logs.write_all(b"\nc\n").unwrap();
        let p = logs.since(1);
        assert_eq!(
            (p.first, p.next, p.lines),
            (1, 3, vec!["b".into(), "c".into()])
        );
        for _ in 0..MAX_LINES {
            logs.write_all(b"x\n").unwrap();
        }
        let p = logs.since(0);
        assert_eq!(p.first, 3);
        assert_eq!(p.lines.len(), MAX_LINES);
    }
}
