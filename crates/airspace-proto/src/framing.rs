use std::io::{self, BufRead, ErrorKind, Read, Write};

use crate::Message;

pub const MAX_LINE_BYTES: usize = 1024 * 1024;

/// A clean EOF yields `None`; the newline counts toward the byte limit.
pub fn read_line(reader: &mut impl BufRead) -> io::Result<Option<Message>> {
    let mut line = Vec::new();
    reader
        .take(MAX_LINE_BYTES as u64 + 1)
        .read_until(b'\n', &mut line)?;
    if line.is_empty() {
        return Ok(None);
    }
    if line.len() > MAX_LINE_BYTES {
        return Err(line_too_long());
    }
    if line.last() != Some(&b'\n') {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "unterminated message",
        ));
    }
    serde_json::from_slice(&line)
        .map(Some)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))
}

/// Buffers one frame so a rejected message leaves the stream untouched.
pub fn write_line(writer: &mut impl Write, message: &Message) -> io::Result<()> {
    let mut line = BoundedLine(Vec::new());
    serde_json::to_writer(&mut line, message)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    line.0.push(b'\n');
    writer.write_all(&line.0)
}

struct BoundedLine(Vec<u8>);

impl Write for BoundedLine {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() >= MAX_LINE_BYTES - self.0.len() {
            return Err(line_too_long());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn line_too_long() -> io::Error {
    io::Error::new(
        ErrorKind::InvalidData,
        "message exceeds the 1 MiB line limit",
    )
}
