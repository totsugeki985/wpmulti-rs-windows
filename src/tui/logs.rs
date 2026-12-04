//! In-memory ring-buffer log writer for the TUI Live Logs tab.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::Arc;

use parking_lot::Mutex;
use tracing_subscriber::fmt::MakeWriter;

/// Thread-safe bounded ring buffer capturing `tracing` log lines for TUI display.
#[derive(Clone, Debug)]
pub struct TuiLogBuffer {
    lines: Arc<Mutex<VecDeque<String>>>,
    max_lines: usize,
}

impl TuiLogBuffer {
    /// Create a new log buffer retaining at most `max_lines` entries.
    pub fn new(max_lines: usize) -> Self {
        Self {
            lines: Arc::new(Mutex::new(VecDeque::with_capacity(max_lines.min(1024)))),
            max_lines: max_lines.max(1),
        }
    }

    /// Push a single formatted log line into the ring buffer.
    pub fn push_line(&self, line: &str) {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            return;
        }
        let mut guard = self.lines.lock();
        if guard.len() >= self.max_lines {
            guard.pop_front();
        }
        guard.push_back(trimmed.to_string());
    }

    /// Push every line of a multi-line `text` (e.g. a panic backtrace) into
    /// the ring buffer, so the whole record is retrievable via `GET /logs`.
    pub fn push_multiline(&self, text: &str) {
        for line in text.lines() {
            self.push_line(line);
        }
    }

    /// Return a snapshot of captured log lines (oldest to newest).
    pub fn snapshot(&self) -> Vec<String> {
        self.lines.lock().iter().cloned().collect()
    }

    /// Clear all buffered log lines.
    pub fn clear(&self) {
        self.lines.lock().clear();
    }
}

/// Line-buffered writer passed to `tracing_subscriber` for each log event.
#[derive(Debug)]
pub struct TuiLogWriter {
    buffer: TuiLogBuffer,
    pending: Vec<u8>,
}

impl Write for TuiLogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(buf);
        while let Some(pos) = self.pending.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = self.pending.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes).into_owned();
            self.buffer.push_line(&line);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.pending.is_empty() {
            let line = String::from_utf8_lossy(&self.pending).into_owned();
            self.pending.clear();
            self.buffer.push_line(&line);
        }
        Ok(())
    }
}

impl Drop for TuiLogWriter {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

impl<'a> MakeWriter<'a> for TuiLogBuffer {
    type Writer = TuiLogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        TuiLogWriter {
            buffer: self.clone(),
            pending: Vec::with_capacity(128),
        }
    }
}

/// Infallible daemon log writer.
///
/// Forwards every complete line to the in-memory `TuiLogBuffer` (surfaced by
/// Admin `GET /logs`) **and** to the process `stderr`, but **swallows any
/// `stderr` I/O error** instead of propagating it.
///
/// This is the Windows broken-pipe fix. When the spawning agent process exits
/// it closes the stdout/stderr pipe the daemon was handed; the daemon's next
/// log write to that dead `stderr` fails with `ERROR_BROKEN_PIPE` (232). If
/// that error propagated out of the tracing writer, `tracing-subscriber`'s
/// `log_internal_errors` layer would `eprintln!` the error — which itself
/// panics on a broken pipe — and a panic while already unwinding another
/// panic makes Rust abort (`__fastfail`, exit `0xC0000409`). By absorbing the
/// error here, no daemon log write can ever fail fatally, so the daemon
/// outlives the agent that started it.
#[derive(Debug)]
pub struct DaemonLogWriter {
    buffer: TuiLogBuffer,
    pending: Vec<u8>,
}

impl DaemonLogWriter {
    /// Emit one complete line to the buffer and (best-effort) `stderr`.
    fn emit(&self, line: &str) {
        self.buffer.push_line(line);
        // Best-effort: a closed `stderr` pipe must never be fatal here.
        let mut err = io::stderr().lock();
        let _ = err.write_all(line.as_bytes());
    }

    /// Consume accumulated bytes, flushing each complete (newline-terminated)
    /// line. Mirrors `TuiLogWriter`'s line-splitting.
    fn drain_lines(&mut self) {
        while let Some(pos) = self.pending.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = self.pending.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            self.emit(&line);
        }
    }
}

impl Write for DaemonLogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(buf);
        self.drain_lines();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.pending.is_empty() {
            let line = String::from_utf8_lossy(&self.pending).into_owned();
            self.pending.clear();
            self.emit(&line);
        }
        Ok(())
    }
}

impl Drop for DaemonLogWriter {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

/// A [`MakeWriter`] yielding a fresh infallible `DaemonLogWriter` per event.
///
/// Pair with `TuiLogBuffer` so the same line reaches both the Admin log
/// buffer and the daemon's `stderr` without ever failing.
#[derive(Clone, Debug)]
pub struct DaemonLogWriterMaker {
    buffer: TuiLogBuffer,
}

impl DaemonLogWriterMaker {
    /// Wrap a `TuiLogBuffer` so every event also goes to `stderr`.
    pub const fn new(buffer: TuiLogBuffer) -> Self {
        Self { buffer }
    }
}

impl<'a> MakeWriter<'a> for DaemonLogWriterMaker {
    type Writer = DaemonLogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        DaemonLogWriter {
            buffer: self.buffer.clone(),
            pending: Vec::with_capacity(128),
        }
    }
}
