//! One HTTP/1.1 exchange over a connection that is already there.
//!
//! Small on purpose: one request, `Connection: close`, no redirects, no compression, no
//! cookies. The printer's answer is not trusted: the head and every body have a limit, and only
//! a length, chunks or the end of the connection can end a body.
//!
//! ## Research notes (AGENTS.md Rule #5)
//! * **RFC 9112** (*HTTP/1.1*): message body length (§6.3), chunked coding (§7.1).
//! * **`httparse`** (MIT/Apache-2.0) parses the head and chunk sizes.

use std::fmt::Write as _;
use std::io::{self, BufRead, BufReader, Read};

use zeroize::Zeroizing;

/// Longest head, in bytes.
const MAX_HEAD: u64 = 32 * 1024;

/// Most headers.
const MAX_HEADERS: usize = 64;

fn garbled(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_owned())
}

/// A request.
#[derive(Clone, Copy)]
#[expect(missing_debug_implementations, reason = "it has the key")]
pub struct Head<'a> {
    /// `GET` or `POST`.
    pub method: &'a str,
    /// Path and query, already encoded ([`encode`]).
    pub target: &'a str,
    /// The `Host` header.
    pub host: &'a str,
    /// The `X-Api-Key` header.
    pub key: Option<&'a str>,
    /// The `Content-Type` header.
    pub kind: Option<&'a str>,
    /// The length of the body.
    pub length: u64,
}

/// `text` for a path or a query. Slashes stay.
#[must_use]
pub fn encode(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// `head` as it is sent. `None` if something in it would end a line.
#[must_use]
pub fn written(head: &Head<'_>) -> Option<Zeroizing<String>> {
    let given = [Some(head.target), Some(head.host), head.key, head.kind];
    let breaks = |text: &str| !text.bytes().all(|b| matches!(b, b' '..=b'~'));
    if given.into_iter().flatten().any(breaks) || head.target.contains(' ') {
        return None;
    }
    // Room for all of it, so that the buffer never moves and leaves the key behind.
    let long: usize = given.into_iter().flatten().map(str::len).sum();
    let mut text = Zeroizing::new(String::with_capacity(long.saturating_add(512)));
    let _ = write!(
        text,
        "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept-Encoding: identity\r\n",
        head.method, head.target, head.host
    );
    for (name, value) in [("X-Api-Key", head.key), ("Content-Type", head.kind)] {
        if let Some(value) = value {
            let _ = write!(text, "{name}: {value}\r\n");
        }
    }
    if head.method != "GET" {
        let _ = write!(text, "Content-Length: {}\r\n", head.length);
    }
    text.push_str("\r\n");
    Some(text)
}

/// How the end of a body is known.
#[derive(Debug)]
enum End {
    Length(u64),
    /// How much of the chunk is left, or `None` before a chunk's size.
    Chunks(Option<u64>),
    Close,
    Reached,
}

/// The body of an answer.
#[derive(Debug)]
pub struct Body<R> {
    from: BufReader<R>,
    end: End,
}

/// The status and the body of the answer on `from`.
///
/// # Errors
/// If it is no HTTP answer, or its end cannot be known for sure.
pub fn receive<R: Read>(from: R) -> io::Result<(u16, Body<R>)> {
    let mut from = BufReader::new(from);
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") && !head.ends_with(b"\n\n") {
        let left = MAX_HEAD.saturating_sub(u64::try_from(head.len()).unwrap_or(MAX_HEAD));
        if (&mut from).take(left).read_until(b'\n', &mut head)? == 0 {
            return Err(if head.is_empty() {
                io::ErrorKind::UnexpectedEof.into()
            } else {
                garbled("no end of the head")
            });
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut answer = httparse::Response::new(&mut headers);
    match answer.parse(&head) {
        Ok(httparse::Status::Complete(_)) => {}
        _ => return Err(garbled("not HTTP")),
    }
    let status = answer.code.ok_or_else(|| garbled("no status"))?;
    let all = |name: &str| {
        let values = answer.headers.iter();
        let values = values.filter(|header| header.name.eq_ignore_ascii_case(name));
        let values = values.map(|header| header.value.trim_ascii());
        values.collect::<Vec<_>>()
    };
    let end = match (
        all("Transfer-Encoding").as_slice(),
        all("Content-Length").as_slice(),
    ) {
        _ if status == 204 => End::Reached,
        ([], []) => End::Close,
        ([], [length]) => End::Length(
            std::str::from_utf8(length)
                .ok()
                .filter(|text| text.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|text| text.parse().ok())
                .ok_or_else(|| garbled("bad length"))?,
        ),
        ([coding], []) if coding.eq_ignore_ascii_case(b"chunked") => End::Chunks(None),
        _ => return Err(garbled("unclear length")),
    };
    Ok((status, Body { from, end }))
}

impl<R: Read> Body<R> {
    /// All of it, up to `most` bytes.
    ///
    /// # Errors
    /// If it is longer, or ends too early.
    pub fn all(self, most: u64) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.take(most.saturating_add(1)).read_to_end(&mut bytes)?;
        if u64::try_from(bytes.len()).is_ok_and(|length| length <= most) {
            Ok(bytes)
        } else {
            Err(garbled("too long"))
        }
    }

    /// The size of the next chunk.
    fn chunk(&mut self) -> io::Result<u64> {
        let mut line = Vec::new();
        (&mut self.from).take(1024).read_until(b'\n', &mut line)?;
        match httparse::parse_chunk_size(&line) {
            Ok(httparse::Status::Complete((_, size))) => Ok(size),
            _ => Err(garbled("bad chunk")),
        }
    }

    /// Up to `left` bytes into `to`; the end of the connection comes too early.
    fn some(&mut self, to: &mut [u8], left: u64) -> io::Result<usize> {
        let most = usize::try_from(left).unwrap_or(usize::MAX).min(to.len());
        let got = self.from.read(to.get_mut(..most).unwrap_or_default())?;
        if got == 0 && most > 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(got)
    }
}

impl<R: Read> Read for Body<R> {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        if to.is_empty() {
            return Ok(0);
        }
        let count = |got: usize| u64::try_from(got).unwrap_or(u64::MAX);
        loop {
            match self.end {
                End::Reached | End::Length(0) => return Ok(0),
                End::Close => return self.from.read(to),
                End::Length(left) => {
                    let got = self.some(to, left)?;
                    self.end = End::Length(left.saturating_sub(count(got)));
                    return Ok(got);
                }
                End::Chunks(None) => match self.chunk()? {
                    // What may follow is of no interest, and the connection is not used again.
                    0 => self.end = End::Reached,
                    size => self.end = End::Chunks(Some(size)),
                },
                End::Chunks(Some(0)) => {
                    let mut line = [0_u8; 2];
                    self.from.read_exact(&mut line)?;
                    if line != *b"\r\n" {
                        return Err(garbled("bad chunk"));
                    }
                    self.end = End::Chunks(None);
                }
                End::Chunks(Some(left)) => {
                    let got = self.some(to, left)?;
                    self.end = End::Chunks(Some(left.saturating_sub(count(got))));
                    return Ok(got);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(text: &str) -> io::Result<(u16, String)> {
        let (status, body) = receive(text.as_bytes())?;
        let body = String::from_utf8_lossy(&body.all(20)?).into_owned();
        Ok((status, body))
    }

    #[test]
    fn a_body_ends_where_it_says() {
        for (text, body) in [
            ("Content-Length: 5\r\n\r\nhellomore", "hello"),
            ("\r\nhello", "hello"),
            (
                "Transfer-Encoding: chunked\r\n\r\n3\r\nhel\r\n2;x=y\r\nlo\r\n0\r\n\r\nmore",
                "hello",
            ),
            ("Content-Length: 0\r\n\r\n", ""),
        ] {
            let got = answer(&format!("HTTP/1.1 200 OK\r\n{text}"));
            assert!(
                matches!(&got, Ok((200, got)) if got == body),
                "{text:?}: {got:?}"
            );
        }
    }

    #[test]
    fn unclear_long_and_cut_off_answers_are_errors() {
        for text in [
            "",
            "hello",
            "HTTP/1.1 200 OK\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhell",
            "HTTP/1.1 200 OK\r\nContent-Length: +5\r\n\r\nhello",
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 4\r\n\r\nhello",
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\nhello",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\nhello",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nhel",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nhelXX0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nz\r\n",
            "HTTP/1.1 200 OK\r\n\r\nmore than twenty bytes",
            &format!("HTTP/1.1 200 OK\r\nX: {}\r\n\r\n", "x".repeat(40_000)),
        ] {
            let short: String = text.chars().take(80).collect();
            assert!(answer(text).is_err(), "{short:?}");
        }
    }

    #[test]
    fn nothing_in_a_request_can_add_a_line() -> Result<(), &'static str> {
        assert_eq!(
            encode("a b/\u{fc}?&#%\r\n"),
            "a%20b/%C3%BC%3F%26%23%25%0D%0A"
        );
        let head = Head {
            method: "POST",
            target: "/x",
            host: "h",
            key: Some("k"),
            kind: None,
            length: 3,
        };
        let sent = written(&head).ok_or("refused")?;
        assert!(sent.starts_with("POST /x HTTP/1.1\r\nHost: h\r\n"));
        assert!(sent.ends_with("X-Api-Key: k\r\nContent-Length: 3\r\n\r\n"));
        for bad in ["a\r\nX: y", "a\n", "a\r", "\u{fc}"] {
            for head in [
                Head {
                    target: bad,
                    ..head
                },
                Head { host: bad, ..head },
                Head {
                    key: Some(bad),
                    ..head
                },
            ] {
                assert!(written(&head).is_none(), "{bad:?}");
            }
        }
        Ok(())
    }
}
