//! Cancel-safe, size-bounded reading of newline-delimited frames (feature `tokio`).
//!
//! Every Trellis IPC peer (supervisor, shell, MCP client, helpers' stderr) reads untrusted
//! newline-delimited input. This is the one implementation they share, so the frame cap and
//! cancel safety are enforced in a single, tested place.

use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

use crate::ProtoError;

/// Cancel-safe, size-bounded reader of newline-delimited frames.
///
/// Callers race reads against other events in `tokio::select!` (the supervisor's connection
/// loop) or wrap them in timeouts (the MCP client). A naive "read a line into a local buffer" future
/// loses every byte it already consumed when another branch wins, corrupting large
/// requests that arrive in several socket reads. `BoundedLineReader` keeps the partially
/// accumulated frame in `self`, so dropping a pending [`BoundedLineReader::read_line`]
/// future never loses data: the next call resumes where the previous one stopped.
///
/// The `max_bytes` cap (excluding the trailing `\n`) is enforced *while reading* so an
/// adversarial peer cannot exhaust memory by omitting `\n`.
#[derive(Debug)]
pub struct BoundedLineReader<R> {
    reader: BufReader<R>,
    partial: Vec<u8>,
    max_bytes: usize,
}

impl<R: AsyncRead + Unpin> BoundedLineReader<R> {
    /// Wraps `reader`, rejecting frames longer than `max_bytes` (excluding `\n`).
    pub fn new(reader: R, max_bytes: usize) -> Self {
        Self {
            reader: BufReader::new(reader),
            partial: Vec::new(),
            max_bytes,
        }
    }

    /// The frame cap this reader enforces (excluding the trailing `\n`).
    #[must_use]
    pub const fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// Number of bytes of an incomplete frame currently buffered.
    #[must_use]
    pub const fn pending_len(&self) -> usize {
        self.partial.len()
    }

    /// Reads the next complete line (including its trailing `\n`).
    ///
    /// Returns `Ok(None)` on clean EOF with no buffered partial frame. A trailing
    /// unterminated frame at EOF is returned as a final line.
    ///
    /// # Cancel safety
    /// This method is cancel-safe: bytes are moved from the `BufReader` into the internal
    /// partial buffer without an intervening `.await`, so cancelling the future between
    /// polls never drops consumed input.
    ///
    /// # Errors
    /// Returns [`std::io::ErrorKind::InvalidData`] wrapping [`ProtoError::FrameTooLarge`] if
    /// the frame exceeds the cap (the partial buffer is discarded), or wrapping a UTF-8
    /// error for non-UTF-8 frames, and propagates underlying I/O errors.
    pub async fn read_line(&mut self) -> Result<Option<String>, std::io::Error> {
        loop {
            let available = self.reader.fill_buf().await?;
            if available.is_empty() {
                if self.partial.is_empty() {
                    return Ok(None);
                }
                return self.take_line().map(Some);
            }
            let (chunk_len, complete) = available
                .iter()
                .position(|&b| b == b'\n')
                .map_or((available.len(), false), |pos| {
                    (pos.saturating_add(1), true)
                });
            let payload_len = self
                .partial
                .len()
                .saturating_add(chunk_len)
                .saturating_sub(usize::from(complete));
            if payload_len > self.max_bytes {
                self.reader.consume(chunk_len);
                self.partial.clear();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    ProtoError::FrameTooLarge {
                        size: payload_len,
                        max: self.max_bytes,
                    },
                ));
            }
            if let Some(slice) = available.get(..chunk_len) {
                self.partial.extend_from_slice(slice);
            }
            self.reader.consume(chunk_len);
            if complete {
                return self.take_line().map(Some);
            }
        }
    }

    fn take_line(&mut self) -> Result<String, std::io::Error> {
        let bytes = std::mem::take(&mut self.partial);
        String::from_utf8(bytes)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
    }

    /// Reads the next line like [`Self::read_line`], without its trailing `\n` (or `\r\n`).
    ///
    /// # Errors
    /// As [`Self::read_line`].
    pub async fn read_trimmed_line(&mut self) -> Result<Option<String>, std::io::Error> {
        Ok(self.read_line().await?.map(|mut line| {
            if line.ends_with('\n') {
                line.pop();
                if line.ends_with('\r') {
                    line.pop();
                }
            }
            line
        }))
    }
}

/// Whether `err` is the frame-cap rejection from [`BoundedLineReader`], and if so the
/// offending size.
#[must_use]
pub fn frame_too_large(err: &std::io::Error) -> Option<usize> {
    err.get_ref()
        .and_then(|inner| inner.downcast_ref::<ProtoError>())
        .and_then(|proto| match proto {
            ProtoError::FrameTooLarge { size, .. } => Some(*size),
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::AsyncWriteExt;

    use super::*;
    use crate::ipc::MAX_IPC_FRAME_BYTES;

    #[tokio::test]
    async fn cancelled_read_keeps_partial_frame() -> Result<(), Box<dyn std::error::Error>> {
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let mut reader = BoundedLineReader::new(server, MAX_IPC_FRAME_BYTES);
        let first = "a".repeat(10_000);
        client.write_all(first.as_bytes()).await?;

        // Another `select!` branch wins while the read is mid-frame.
        tokio::select! {
            res = reader.read_line() => {
                return Err(format!("read must not complete without newline: {res:?}").into());
            }
            () = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
        assert_eq!(reader.pending_len(), 10_000);

        client.write_all(b"bcd\n").await?;
        let line = reader.read_line().await?;
        assert_eq!(line, Some(format!("{first}bcd\n")));
        assert_eq!(reader.pending_len(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn frame_cap_is_exact_and_eof_semantics_hold() -> Result<(), Box<dyn std::error::Error>> {
        let (mut client, server) = tokio::io::duplex(1024);
        let mut reader = BoundedLineReader::new(server, 8);
        // Exactly 8 payload bytes + newline is accepted.
        client.write_all(b"12345678\n").await?;
        assert_eq!(reader.read_line().await?, Some("12345678\n".to_owned()));
        // 9 payload bytes are rejected even though split across writes.
        client.write_all(b"12345").await?;
        tokio::select! {
            res = reader.read_line() => {
                return Err(format!("unexpected completion: {res:?}").into());
            }
            () = tokio::time::sleep(Duration::from_millis(20)) => {}
        }
        client.write_all(b"6789\n").await?;
        let err = reader
            .read_line()
            .await
            .err()
            .ok_or("expected FrameTooLarge")?;
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(reader.pending_len(), 0);
        // Trailing unterminated data is returned at EOF, then clean EOF.
        client.write_all(b"tail").await?;
        drop(client);
        assert_eq!(reader.read_line().await?, Some("tail".to_owned()));
        assert_eq!(reader.read_line().await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn trimmed_lines_and_oversize_detection() -> Result<(), Box<dyn std::error::Error>> {
        let (mut client, server) = tokio::io::duplex(1024);
        let mut reader = BoundedLineReader::new(server, 4);
        client.write_all(b"ab\r\n\ncd\nabcdefg\n").await?;
        assert_eq!(reader.read_trimmed_line().await?.as_deref(), Some("ab"));
        assert_eq!(reader.read_trimmed_line().await?.as_deref(), Some(""));
        assert_eq!(reader.read_trimmed_line().await?.as_deref(), Some("cd"));
        let err = reader
            .read_trimmed_line()
            .await
            .err()
            .ok_or("expected oversize")?;
        assert_eq!(frame_too_large(&err), Some(7));
        assert_eq!(frame_too_large(&std::io::Error::other("x")), None);
        drop(client);
        assert_eq!(reader.read_trimmed_line().await?, None);
        Ok(())
    }
}
