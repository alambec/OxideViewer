//! `multipart/related` bodies used by WADO-RS (frames, instances) and STOW-RS.

/// Errors raised while splitting a multipart body.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MultipartError {
    #[error("multipart body has no opening boundary")]
    NoOpeningBoundary,
    #[error("malformed multipart part")]
    MalformedPart,
}

/// One body part with its headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Part {
    /// Case-insensitive header lookup.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Longest boundary accepted (RFC 2046 allows 70 characters; lenient). An
/// empty or longer one is not a boundary: the caller then reports a
/// missing boundary rather than searching the body with it.
pub const MAX_BOUNDARY_LEN: usize = 256;

fn acceptable(boundary: &str) -> Option<String> {
    (!boundary.is_empty() && boundary.len() <= MAX_BOUNDARY_LEN).then(|| boundary.to_owned())
}

/// Extracts the `boundary` parameter of a `multipart/*` content type.
pub fn boundary_from_content_type(content_type: &str) -> Option<String> {
    content_type.split(';').skip(1).find_map(|param| {
        let (key, value) = param.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("boundary")
            .then(|| acceptable(value.trim().trim_matches('"')))
            .flatten()
    })
}

/// The boundary of a body that opens with its first delimiter line
/// (`--boundary\r\n`), for servers whose `Content-Type` omits the
/// `boundary` parameter (static DICOMweb on S3/CloudFront). Only the first
/// `MAX_BOUNDARY_LEN + 4` bytes are looked at.
pub fn boundary_from_body(body: &[u8]) -> Option<String> {
    let head = &body[..body.len().min(MAX_BOUNDARY_LEN + 4)];
    let line_end = find(head, b"\r\n", 0)?;
    let boundary = std::str::from_utf8(head[..line_end].strip_prefix(b"--")?)
        .ok()?
        .trim_end();
    acceptable(boundary)
}

/// The `transfer-syntax` parameter of a part's content type
/// (`image/jpeg; transfer-syntax=1.2.840.10008.1.2.4.70`).
pub fn transfer_syntax_param(content_type: &str) -> Option<String> {
    content_type.split(';').skip(1).find_map(|param| {
        let (key, value) = param.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("transfer-syntax")
            .then(|| value.trim().trim_matches('"').to_owned())
            .filter(|v| !v.is_empty())
    })
}

/// A fresh random boundary.
pub fn new_boundary() -> String {
    format!("oxideviewer-{}", uuid::Uuid::new_v4().simple())
}

/// First `needle` in `haystack` from `from`: a scan for its first byte,
/// compared further only there (a part of tens of megabytes is searched for
/// its closing boundary; comparing a whole window at every byte is slow in
/// an unoptimised build).
fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let haystack = haystack.get(from..)?;
    let (&first, rest) = needle.split_first()?;
    let mut at = 0;
    loop {
        at += haystack.get(at..)?.iter().position(|&b| b == first)?;
        let end = at + needle.len();
        if end > haystack.len() {
            return None;
        }
        if &haystack[at + 1..end] == rest {
            return Some(at + from);
        }
        at += 1;
    }
}

fn parse_headers(block: &[u8]) -> Vec<(String, String)> {
    String::from_utf8_lossy(block)
        .split("\r\n")
        .filter_map(|line| {
            let (k, v) = line.split_once(':')?;
            Some((k.trim().to_owned(), v.trim().to_owned()))
        })
        .collect()
}

/// Splits a multipart body; part bodies are returned byte-for-byte.
pub fn parse_multipart(body: &[u8], boundary: &str) -> Result<Vec<Part>, MultipartError> {
    let delimiter = format!("--{boundary}").into_bytes();
    let separator = format!("\r\n--{boundary}").into_bytes();
    let mut pos = if body.starts_with(&delimiter) {
        0
    } else {
        find(body, &separator, 0).ok_or(MultipartError::NoOpeningBoundary)? + 2
    };
    let mut parts = Vec::new();
    loop {
        pos += delimiter.len();
        if body[pos..].starts_with(b"--") {
            return Ok(parts);
        }
        let line_end = find(body, b"\r\n", pos).ok_or(MultipartError::MalformedPart)?;
        let start = line_end + 2;
        let end = find(body, &separator, start).ok_or(MultipartError::MalformedPart)?;
        let content = &body[start..end];
        let part = if let Some(rest) = content.strip_prefix(b"\r\n") {
            Part {
                headers: Vec::new(),
                body: rest.to_vec(),
            }
        } else {
            let split = find(content, b"\r\n\r\n", 0).ok_or(MultipartError::MalformedPart)?;
            Part {
                headers: parse_headers(&content[..split]),
                body: content[split + 4..].to_vec(),
            }
        };
        parts.push(part);
        pos = end + 2;
    }
}

/// Serialises parts into a multipart body delimited by `boundary`.
pub fn build_multipart(parts: &[Part], boundary: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(parts.iter().map(|p| p.body.len() + 128).sum());
    for part in parts {
        out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        for (k, v) in &part.headers {
            out.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(&part.body);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(content_type: &str, body: &[u8]) -> Part {
        Part {
            headers: vec![("Content-Type".into(), content_type.into())],
            body: body.to_vec(),
        }
    }

    #[test]
    fn boundary_from_quoted_and_unquoted_content_type() {
        let quoted = r#"multipart/related; type="application/octet-stream"; boundary="abc 123""#;
        assert_eq!(
            boundary_from_content_type(quoted).as_deref(),
            Some("abc 123")
        );
        assert_eq!(
            boundary_from_content_type("multipart/related;boundary=xyz").as_deref(),
            Some("xyz")
        );
        assert_eq!(boundary_from_content_type("application/json"), None);
    }

    #[test]
    fn boundary_from_the_first_line_of_the_body() {
        // Static DICOMweb (S3/CloudFront) answers `Content-Type: multipart/related`
        // without a boundary parameter.
        let body = b"--BOUNDARY_07c9\r\nContent-Type: application/octet-stream;transfer-syntax=1.2.840.10008.1.2.1\r\n\r\nAB\r\n--BOUNDARY_07c9--";
        let boundary = boundary_from_body(body).unwrap();
        assert_eq!(boundary, "BOUNDARY_07c9");
        let parts = parse_multipart(body, &boundary).unwrap();
        assert_eq!(parts[0].body, b"AB");
    }

    #[test]
    fn no_boundary_in_a_body_that_does_not_open_with_one() {
        assert_eq!(
            boundary_from_body(b"preamble\r\n--b\r\n\r\nX\r\n--b--"),
            None
        );
        assert_eq!(boundary_from_body(b"--\r\n\r\nX"), None);
        assert_eq!(boundary_from_body(b"--b"), None);
        assert_eq!(boundary_from_body(b""), None);
    }

    #[test]
    fn boundaries_beyond_the_accepted_length_are_none() {
        let long = "b".repeat(MAX_BOUNDARY_LEN + 1);
        let longest = "b".repeat(MAX_BOUNDARY_LEN);
        assert_eq!(
            boundary_from_content_type(&format!("multipart/related; boundary={long}")),
            None
        );
        assert_eq!(
            boundary_from_content_type("multipart/related; boundary="),
            None
        );
        assert_eq!(
            boundary_from_content_type(&format!("multipart/related; boundary=\"{longest}\""))
                .as_deref(),
            Some(longest.as_str())
        );
        assert_eq!(
            boundary_from_body(format!("--{long}\r\n\r\nX\r\n--{long}--").as_bytes()),
            None
        );
        assert_eq!(
            boundary_from_body(format!("--{longest}\r\n\r\nX\r\n--{longest}--").as_bytes())
                .as_deref(),
            Some(longest.as_str())
        );
    }

    #[test]
    fn find_locates_the_first_match_from_an_offset() {
        assert_eq!(find(b"ab\r\n--b\r\n--b", b"\r\n--b", 0), Some(2));
        assert_eq!(find(b"ab\r\n--b\r\n--b", b"\r\n--b", 3), Some(7));
        assert_eq!(find(b"\r\r\n-", b"\r\n-", 0), Some(1));
        // A partial match at the end, an empty needle, an offset past the end.
        assert_eq!(find(b"xx\r\n-", b"\r\n--b", 0), None);
        assert_eq!(find(b"abc", b"", 0), None);
        assert_eq!(find(b"abc", b"a", 9), None);
    }

    #[test]
    fn parse_two_parts_with_headers() {
        let body = b"--b\r\nContent-Type: application/octet-stream\r\nContent-Location: /f/1\r\n\r\nAB\r\n--b\r\ncontent-type: text/plain\r\n\r\nCD\r\n--b--\r\n";
        let parts = parse_multipart(body, "b").unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].header("content-location"), Some("/f/1"));
        assert_eq!(parts[0].body, b"AB");
        assert_eq!(parts[1].header("Content-Type"), Some("text/plain"));
        assert_eq!(parts[1].body, b"CD");
    }

    #[test]
    fn parse_preserves_binary_bodies_with_crlf() {
        let payload = [0x0D, 0x0A, b'-', b'-', 0x00, 0xFF];
        let mut body = b"--b\r\nContent-Type: application/octet-stream\r\n\r\n".to_vec();
        body.extend_from_slice(&payload);
        body.extend_from_slice(b"\r\n--b--");
        let parts = parse_multipart(&body, "b").unwrap();
        assert_eq!(parts[0].body, payload);
    }

    #[test]
    fn parse_ignores_preamble_and_epilogue() {
        let body = b"preamble text\r\n--b\r\n\r\nX\r\n--b--\r\nepilogue";
        let parts = parse_multipart(body, "b").unwrap();
        assert_eq!(parts.len(), 1);
        assert!(parts[0].headers.is_empty());
        assert_eq!(parts[0].body, b"X");
    }

    #[test]
    fn build_then_parse_roundtrips() {
        let parts = vec![
            part("application/dicom", &[1, 2, 3]),
            part("application/dicom", b"\r\n--"),
        ];
        let boundary = new_boundary();
        let bytes = build_multipart(&parts, &boundary);
        assert_eq!(parse_multipart(&bytes, &boundary).unwrap(), parts);
    }

    #[test]
    fn new_boundaries_differ() {
        assert_ne!(new_boundary(), new_boundary());
    }

    #[test]
    fn parse_without_boundary_is_error() {
        assert_eq!(
            parse_multipart(b"nothing here", "b"),
            Err(MultipartError::NoOpeningBoundary)
        );
        assert_eq!(
            parse_multipart(b"--b\r\nContent-Type: x", "b"),
            Err(MultipartError::MalformedPart)
        );
    }

    #[test]
    fn transfer_syntax_of_a_part() {
        assert_eq!(
            transfer_syntax_param("image/jpeg; transfer-syntax=1.2.840.10008.1.2.4.70").as_deref(),
            Some("1.2.840.10008.1.2.4.70")
        );
        assert_eq!(
            transfer_syntax_param(
                "application/octet-stream; Transfer-Syntax=\"1.2.840.10008.1.2.1\""
            )
            .as_deref(),
            Some("1.2.840.10008.1.2.1")
        );
        assert_eq!(transfer_syntax_param("application/octet-stream"), None);
    }
}
