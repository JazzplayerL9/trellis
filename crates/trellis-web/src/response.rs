//! The head of an HTTP response, as `curl --include` prints it.
//!
//! # Research
//! - **RFC 9110** (status codes, `Content-Type`, `Location`), **RFC 9112 §2** (message format;
//!   a lone LF is accepted as the end of a line).

/// Longest head that is read, in bytes.
const MAX_HEAD_BYTES: usize = 64 * 1024;

/// A response, taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response<'a> {
    /// The status code.
    pub status: u16,
    /// The media type in lower case, without parameters; empty if there is none.
    pub media_type: String,
    /// The character set, in lower case; empty if there is none.
    pub charset: String,
    /// Whether the body is packed in some way, which was not asked for.
    pub encoded: bool,
    /// Where a redirect leads.
    pub location: Option<String>,
    /// What follows the head.
    pub body: &'a [u8],
}

impl<'a> Response<'a> {
    /// Reads `bytes`. Interim responses (1xx) are skipped. `None` if it is not HTTP.
    #[must_use]
    pub fn parse(bytes: &'a [u8]) -> Option<Self> {
        let mut rest = bytes;
        loop {
            let response = Self::parse_one(rest)?;
            if !(100..200).contains(&response.status) {
                return Some(response);
            }
            rest = response.body;
        }
    }

    fn parse_one(bytes: &'a [u8]) -> Option<Self> {
        let mut response = Self {
            status: 0,
            media_type: String::new(),
            charset: String::new(),
            encoded: false,
            location: None,
            body: &[],
        };
        let mut at = 0;
        loop {
            let rest = bytes.get(at..)?;
            let end = rest.iter().take(MAX_HEAD_BYTES).position(|b| *b == b'\n')?;
            let line = String::from_utf8_lossy(rest.get(..end)?);
            let line = line.trim_end_matches('\r');
            let first = at == 0;
            at += end + 1;
            if at > MAX_HEAD_BYTES {
                return None;
            }
            if first {
                let code = line.strip_prefix("HTTP/")?.split(' ').nth(1)?;
                response.status = code.parse().ok()?;
            } else if line.is_empty() {
                response.body = bytes.get(at..)?;
                return Some(response);
            } else if let Some((name, value)) = line.split_once(':') {
                response.field(name, value.trim());
            }
        }
    }

    fn field(&mut self, name: &str, value: &str) {
        if name.eq_ignore_ascii_case("content-type") {
            let mut parts = value
                .split(';')
                .map(|part| part.trim().to_ascii_lowercase());
            self.media_type = parts.next().unwrap_or_default();
            self.charset = parts
                .find_map(|part| Some(part.strip_prefix("charset=")?.trim_matches('"').to_owned()))
                .unwrap_or_default();
        } else if name.eq_ignore_ascii_case("content-encoding") {
            self.encoded |= !value.eq_ignore_ascii_case("identity");
        } else if name.eq_ignore_ascii_case("location") && self.location.is_none() {
            self.location = Some(value.to_owned());
        }
    }

    /// Whether it sends one elsewhere.
    #[must_use]
    pub const fn is_redirect(&self) -> bool {
        matches!(self.status, 301 | 302 | 303 | 307 | 308) && self.location.is_some()
    }

    /// Whether it is an HTML page.
    #[must_use]
    pub fn is_html(&self) -> bool {
        matches!(
            self.media_type.as_str(),
            "text/html" | "application/xhtml+xml"
        )
    }

    /// Whether it is text that can be passed on as it is.
    #[must_use]
    pub fn is_plain_text(&self) -> bool {
        !self.is_html()
            && (self.media_type.starts_with("text/")
                || matches!(
                    self.media_type.as_str(),
                    "application/json" | "application/xml" | "application/ld+json"
                ))
    }

    /// The body as UTF-8, whatever character set it says it has, as far as those are known here:
    /// the two old Western ones; everything else is taken for UTF-8.
    #[must_use]
    pub fn text(&self) -> String {
        if matches!(
            self.charset.as_str(),
            "iso-8859-1" | "latin1" | "windows-1252" | "us-ascii"
        ) {
            self.body.iter().map(|b| char::from(*b)).collect()
        } else {
            String::from_utf8_lossy(self.body).into_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_response_is_taken_apart() -> Result<(), &'static str> {
        let raw = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Type: Text/HTML; \
                    Charset=\"UTF-8\"\r\nX: y\r\n\r\n<p>\r\n\r\nb";
        let got = Response::parse(raw).ok_or("not parsed")?;
        assert_eq!((got.status, got.body), (200, &b"<p>\r\n\r\nb"[..]));
        assert_eq!(
            (got.media_type.as_str(), got.charset.as_str()),
            ("text/html", "utf-8")
        );
        assert!(got.is_html() && !got.is_plain_text() && !got.is_redirect());
        Ok(())
    }

    #[test]
    fn redirects_and_kinds_of_content() -> Result<(), &'static str> {
        let moved = Response::parse(b"HTTP/2 302 \nlocation: /b\nLocation: /c\n\n").ok_or("302")?;
        assert_eq!(moved.location.as_deref(), Some("/b"));
        assert!(moved.is_redirect());
        let no_place = Response::parse(b"HTTP/1.1 302 Found\r\n\r\n").ok_or("302")?;
        assert!(!no_place.is_redirect());
        for (kind, plain) in [
            ("text/plain", true),
            ("application/json", true),
            ("application/pdf", false),
            ("image/svg+xml", false),
            ("", false),
        ] {
            let raw = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n\r\n");
            let got = Response::parse(raw.as_bytes()).ok_or("200")?;
            assert_eq!(got.is_plain_text(), plain, "{kind}");
            assert!(!got.is_html());
        }
        let old = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=ISO-8859-1\r\n\r\n5 \xb5m";
        assert_eq!(Response::parse(old).ok_or("old")?.text(), "5 \u{b5}m");
        let packed =
            Response::parse(b"HTTP/1.1 200 OK\ncontent-encoding: gzip\n\n").ok_or("gzip")?;
        assert!(packed.encoded && !moved.encoded);
        Ok(())
    }

    #[test]
    fn what_is_not_http_is_refused() {
        let endless = format!("HTTP/1.1 200 OK\r\n{}", "a: b\r\n".repeat(20_000));
        for raw in [
            &b""[..],
            b"<html>",
            b"HTTP/1.1 abc\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nno end",
            endless.as_bytes(),
        ] {
            assert_eq!(Response::parse(raw), None);
        }
    }
}
