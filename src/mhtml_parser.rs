//! MHTML (MIME Encapsulation of Aggregate HTML Documents, RFC 2557) parsing.
//!
//! An `.mhtml`/`.mht` file is a MIME `multipart/related` message: a root HTML
//! document plus every image, stylesheet, and frame the page referenced, each
//! addressed by `Content-Location`. Browsers write the parts
//! `quoted-printable` or `base64` encoded, so the bytes on disk are *not* the
//! HTML — they have to be MIME-decoded first.
//!
//! The primary parser is [`mail_parser`], already a dependency for EML
//! (`feed_email_converter`): it handles boundary discovery (quoted and bare),
//! nested multiparts, transfer-encodings, and per-part charsets. A
//! self-contained scanner covers files it cannot make sense of.

use anyhow::{anyhow, Result};
use mail_parser::{MessageParser, MimeHeaders, PartType};

use crate::html_converter::decode_html_bytes;

/// A non-root part of an archive: an image, stylesheet, script, or frame that
/// the main document referenced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveResource {
    pub url: String,
    pub mime_type: String,
    pub size: usize,
}

/// A parsed MHTML archive: the root document plus everything saved alongside it.
#[derive(Debug)]
pub struct MhtmlDocument {
    /// The root HTML document, transfer-decoded and charset-decoded.
    pub html: String,
    /// Absolute URL the document was saved from, used to resolve its relative
    /// links. `None` when the archive records no `Content-Location`.
    pub base_url: Option<String>,
    pub resources: Vec<ArchiveResource>,
}

/// Parse an MHTML archive into its root document and resource list.
pub fn extract_mhtml(bytes: &[u8]) -> Result<MhtmlDocument> {
    if let Some(doc) = parse_mime(bytes) {
        return Ok(doc);
    }
    parse_fallback(bytes)
}

/// Convenience wrapper returning only the root HTML.
pub fn extract_html_from_mhtml(bytes: &[u8]) -> Result<String> {
    Ok(extract_mhtml(bytes)?.html)
}

// ----------------------------------------------------------------------------
// Primary path: mail_parser
// ----------------------------------------------------------------------------

/// Returns `None` when the bytes do not parse as a MIME message carrying an
/// HTML part, so the caller can fall back to the scanner.
fn parse_mime(bytes: &[u8]) -> Option<MhtmlDocument> {
    let message = MessageParser::default().parse(bytes)?;

    // Chrome records the page's own address in `Snapshot-Content-Location`;
    // other writers use a message-level `Content-Location`. Whichever is
    // present names the *root* document, which matters for framed pages where
    // several parts are text/html.
    let snapshot = message
        .header_raw("Snapshot-Content-Location")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| message.content_location())
        .map(str::to_string);

    let root_id = pick_root_part(&message, snapshot.as_deref())?;
    let root = message.parts.get(root_id)?;

    let html = match &root.body {
        // mail_parser already transfer-decoded and charset-decoded text parts.
        PartType::Html(text) | PartType::Text(text) => text.to_string(),
        // A part typed as anything else still holds the raw bytes; decode it
        // the way a browser would.
        _ => decode_html_bytes(root.contents(), part_charset(root).as_deref()),
    };

    let base_url = root
        .content_location()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(snapshot);

    let resources = message
        .parts
        .iter()
        .enumerate()
        .filter(|(id, part)| *id != root_id && !matches!(part.body, PartType::Multipart(_)))
        .map(|(_, part)| ArchiveResource {
            url: resource_url(part),
            mime_type: part_mime(part),
            size: part.len(),
        })
        .collect();

    Some(MhtmlDocument { html, base_url, resources })
}

/// Choose the part that is the page itself: the one whose `Content-Location`
/// matches the archive's recorded address, else the first HTML body.
///
/// The match scans *every* part rather than `html_body`, because in a
/// `multipart/related` archive mail_parser treats only the first part as the
/// body and files the remaining frames as attachments — so on a framed page the
/// real article is not in `html_body` at all.
fn pick_root_part(message: &mail_parser::Message, snapshot: Option<&str>) -> Option<usize> {
    if let Some(location) = snapshot {
        let matched = message
            .parts
            .iter()
            .position(|part| {
                is_html_part(part)
                    && part
                        .content_location()
                        .is_some_and(|l| l.trim().eq_ignore_ascii_case(location))
            });
        if matched.is_some() {
            return matched;
        }
    }
    message
        .html_body
        .first()
        .copied()
        .or_else(|| message.parts.iter().position(is_html_part))
        // A single-part archive whose body was typed text/plain still holds the
        // page; prefer it over failing outright.
        .or_else(|| message.text_body.first().copied())
}

fn is_html_part(part: &mail_parser::MessagePart) -> bool {
    if matches!(part.body, PartType::Html(_)) {
        return true;
    }
    part.content_type().is_some_and(|ct| {
        ct.c_type.eq_ignore_ascii_case("text")
            && ct
                .c_subtype
                .as_ref()
                .is_some_and(|sub| sub.eq_ignore_ascii_case("html") || sub.eq_ignore_ascii_case("xhtml"))
    })
}

fn part_charset(part: &mail_parser::MessagePart) -> Option<String> {
    part.content_type()
        .and_then(|ct| ct.attribute("charset"))
        .map(str::to_string)
}

fn part_mime(part: &mail_parser::MessagePart) -> String {
    match part.content_type() {
        Some(ct) => match &ct.c_subtype {
            Some(sub) => format!("{}/{}", ct.c_type, sub),
            None => ct.c_type.to_string(),
        },
        None => "application/octet-stream".to_string(),
    }
}

fn resource_url(part: &mail_parser::MessagePart) -> String {
    part.content_location()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        // Parts referenced as `<img src="cid:...">` carry a Content-ID instead.
        .or_else(|| part.content_id().map(|id| format!("cid:{}", id.trim_matches(['<', '>']))))
        .unwrap_or_else(|| "(unnamed)".to_string())
}

// ----------------------------------------------------------------------------
// Fallback: self-contained multipart scanner
// ----------------------------------------------------------------------------

/// Byte-level scanner for archives `mail_parser` rejects. Unlike the original
/// implementation this matches headers case-insensitively, accepts a bare
/// (unquoted) `boundary=`, and honours `Content-Transfer-Encoding`.
fn parse_fallback(bytes: &[u8]) -> Result<MhtmlDocument> {
    let boundary = find_boundary(bytes)
        .ok_or_else(|| anyhow!("No MIME boundary found in MHTML: the file is not a multipart archive"))?;

    let marker = format!("--{}", boundary).into_bytes();
    let mut root: Option<(String, Option<String>)> = None;
    let mut resources = Vec::new();

    for section in split_on(bytes, &marker).skip(1) {
        let Some((headers, body)) = split_headers(section) else { continue };
        let content_type = header_value(&headers, "content-type").unwrap_or_default();
        let mime = content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let location = header_value(&headers, "content-location");
        let decoded = decode_transfer(body, header_value(&headers, "content-transfer-encoding").as_deref());

        if root.is_none() && (mime == "text/html" || mime == "application/xhtml+xml") {
            let charset = content_type_charset(&content_type);
            root = Some((decode_html_bytes(&decoded, charset.as_deref()), location));
        } else {
            resources.push(ArchiveResource {
                url: location.unwrap_or_else(|| "(unnamed)".to_string()),
                mime_type: if mime.is_empty() { "application/octet-stream".to_string() } else { mime },
                size: decoded.len(),
            });
        }
    }

    let (html, base_url) =
        root.ok_or_else(|| anyhow!("No text/html part found in MHTML archive"))?;
    Ok(MhtmlDocument { html, base_url, resources })
}

/// Read the `boundary=` parameter out of the archive's leading headers,
/// accepting both `boundary="x"` and bare `boundary=x`.
fn find_boundary(bytes: &[u8]) -> Option<String> {
    // The boundary is declared in the message headers; scanning a bounded
    // prefix keeps a large archive from being lowercased in full.
    let head_len = bytes.len().min(8192);
    let head = String::from_utf8_lossy(&bytes[..head_len]);
    let lower = head.to_ascii_lowercase();
    let idx = lower.find("boundary=")?;
    let rest = &head[idx + "boundary=".len()..];

    let value = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next()?,
        None => rest
            .split(|c: char| c == ';' || c.is_whitespace())
            .next()?,
    };
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// Split a part into its header block and body at the first blank line.
fn split_headers(section: &[u8]) -> Option<(String, &[u8])> {
    let (offset, skip) = find_subslice(section, b"\r\n\r\n")
        .map(|i| (i, 4))
        .or_else(|| find_subslice(section, b"\n\n").map(|i| (i, 2)))?;
    let headers = String::from_utf8_lossy(&section[..offset]).into_owned();
    let mut body = &section[offset + skip..];
    // Trim the CRLF that belongs to the following boundary delimiter.
    while body.ends_with(b"\n") || body.ends_with(b"\r") || body.ends_with(b"-") {
        body = &body[..body.len() - 1];
    }
    Some((headers, body))
}

/// Look up a header, unfolding RFC 822 continuation lines.
fn header_value(headers: &str, name: &str) -> Option<String> {
    let mut lines = headers.lines().peekable();
    while let Some(line) = lines.next() {
        let Some((key, value)) = line.split_once(':') else { continue };
        if !key.trim().eq_ignore_ascii_case(name) {
            continue;
        }
        let mut value = value.trim().to_string();
        // RFC 822 folding: a continuation line replaces its CRLF with the
        // single space that separated the tokens.
        while lines
            .peek()
            .is_some_and(|next| next.starts_with(' ') || next.starts_with('\t'))
        {
            value.push(' ');
            value.push_str(lines.next().unwrap_or("").trim());
        }
        return Some(value);
    }
    None
}

fn content_type_charset(content_type: &str) -> Option<String> {
    let lower = content_type.to_ascii_lowercase();
    let idx = lower.find("charset=")?;
    let rest = content_type[idx + "charset=".len()..].trim();
    let value = match rest.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or(""),
        None => rest.split(';').next().unwrap_or("").trim(),
    };
    (!value.is_empty()).then(|| value.to_string())
}

fn decode_transfer(body: &[u8], encoding: Option<&str>) -> Vec<u8> {
    match encoding.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
        "quoted-printable" => decode_quoted_printable(body),
        "base64" => decode_base64(body),
        _ => body.to_vec(),
    }
}

/// RFC 2045 §6.7 quoted-printable: `=XX` hex escapes and `=` soft line breaks.
fn decode_quoted_printable(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] != b'=' {
            out.push(input[i]);
            i += 1;
            continue;
        }
        let rest = &input[i + 1..];
        if rest.starts_with(b"\r\n") {
            i += 3; // soft line break
        } else if rest.starts_with(b"\n") {
            i += 2; // soft line break, LF-only variant
        } else if let Some((hi, lo)) = rest
            .first()
            .zip(rest.get(1))
            .and_then(|(h, l)| hex_value(*h).zip(hex_value(*l)))
        {
            out.push(hi << 4 | lo);
            i += 3;
        } else {
            out.push(b'='); // stray '=' — emit it literally
            i += 1;
        }
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

/// RFC 4648 base64, ignoring line breaks and padding.
fn decode_base64(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in input {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue, // whitespace, '=', or noise
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn split_on<'a>(haystack: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = &'a [u8]> {
    let mut rest = Some(haystack);
    std::iter::from_fn(move || {
        let current = rest?;
        match find_subslice(current, needle) {
            Some(idx) => {
                rest = Some(&current[idx + needle.len()..]);
                Some(&current[..idx])
            }
            None => {
                rest = None;
                Some(current)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mirrors what Chrome's "Save as MHTML" writes: an unquoted boundary,
    /// a `Snapshot-Content-Location` header, and a quoted-printable body.
    const CHROME_STYLE: &str = concat!(
        "From: <Saved by Blink>\r\n",
        "Snapshot-Content-Location: https://example.com/article\r\n",
        "Subject: Article\r\n",
        "MIME-Version: 1.0\r\n",
        "Content-Type: multipart/related; type=\"text/html\"; boundary=----MultipartBoundary--Xyz----\r\n",
        "\r\n",
        "------MultipartBoundary--Xyz----\r\n",
        "Content-Type: text/html\r\n",
        "Content-Transfer-Encoding: quoted-printable\r\n",
        "Content-Location: https://example.com/article\r\n",
        "\r\n",
        "<html><body><h1>Caf=C3=A9 R=C3=A9sum=C3=A9</h1><p>A very long line that the =\r\n",
        "writer folded with a soft break.</p><a href=3D\"/next\">Next</a></body></html>\r\n",
        "------MultipartBoundary--Xyz----\r\n",
        "Content-Type: image/png\r\n",
        "Content-Transfer-Encoding: base64\r\n",
        "Content-Location: https://example.com/logo.png\r\n",
        "\r\n",
        "iVBORw0KGgo=\r\n",
        "------MultipartBoundary--Xyz------\r\n",
    );

    #[test]
    fn chrome_style_archive_is_fully_decoded() {
        let doc = extract_mhtml(CHROME_STYLE.as_bytes()).unwrap();
        // Quoted-printable escapes and soft breaks must be gone, not literal.
        assert!(doc.html.contains("Café Résumé"), "charset decode: {}", doc.html);
        assert!(doc.html.contains(r#"href="/next""#), "=3D decode: {}", doc.html);
        assert!(doc.html.contains("folded with a soft break"), "soft break: {}", doc.html);
        assert!(!doc.html.contains("=3D"));
        assert_eq!(doc.base_url.as_deref(), Some("https://example.com/article"));
    }

    #[test]
    fn sub_resources_are_enumerated() {
        let doc = extract_mhtml(CHROME_STYLE.as_bytes()).unwrap();
        let logo = doc
            .resources
            .iter()
            .find(|r| r.url.ends_with("logo.png"))
            .expect("logo resource");
        assert_eq!(logo.mime_type, "image/png");
        assert!(logo.size > 0, "base64 body should decode to bytes");
    }

    #[test]
    fn snapshot_location_picks_the_page_over_a_frame() {
        // The frame part comes first; the root must still win.
        let archive = concat!(
            "Snapshot-Content-Location: https://example.com/page\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/related; boundary=\"b1\"\r\n",
            "\r\n",
            "--b1\r\n",
            "Content-Type: text/html\r\n",
            "Content-Location: https://ads.example/frame\r\n",
            "\r\n",
            "<html><body>ADVERTISEMENT</body></html>\r\n",
            "--b1\r\n",
            "Content-Type: text/html\r\n",
            "Content-Location: https://example.com/page\r\n",
            "\r\n",
            "<html><body>REAL ARTICLE</body></html>\r\n",
            "--b1--\r\n",
        );
        let doc = extract_mhtml(archive.as_bytes()).unwrap();
        assert!(doc.html.contains("REAL ARTICLE"), "got: {}", doc.html);
        assert!(!doc.html.contains("ADVERTISEMENT"));
    }

    #[test]
    fn plain_seven_bit_archive_still_works() {
        // The historical fixture shape: quoted boundary, undecoded body.
        let archive = concat!(
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/related; boundary=\"boundary123\"\r\n",
            "\r\n",
            "--boundary123\r\n",
            "Content-Type: text/html; charset=\"UTF-8\"\r\n",
            "\r\n",
            "<html><body><h1>Plain</h1></body></html>\r\n",
            "--boundary123--\r\n",
        );
        let doc = extract_mhtml(archive.as_bytes()).unwrap();
        assert!(doc.html.contains("<h1>Plain</h1>"), "got: {}", doc.html);
    }

    #[test]
    fn non_mime_input_is_an_error_not_a_panic() {
        let err = extract_mhtml(b"just some text, no MIME here").unwrap_err();
        assert!(err.to_string().contains("MHTML"), "got: {}", err);
    }

    #[test]
    fn fallback_scanner_decodes_quoted_printable() {
        let part = concat!(
            "Content-Type: text/html; charset=utf-8\r\n",
            "Content-Transfer-Encoding: quoted-printable\r\n",
            "\r\n",
            "<p>caf=C3=A9</p>\r\n",
        );
        let archive = format!(
            "Content-Type: multipart/related; boundary=zz\r\n\r\n--zz\r\n{}--zz--\r\n",
            part
        );
        let doc = parse_fallback(archive.as_bytes()).unwrap();
        assert!(doc.html.contains("café"), "got: {}", doc.html);
    }

    #[test]
    fn bare_boundary_is_accepted() {
        assert_eq!(
            find_boundary(b"Content-Type: multipart/related; boundary=----Next_Part_001\r\n\r\n"),
            Some("----Next_Part_001".to_string())
        );
        assert_eq!(
            find_boundary(b"Content-Type: multipart/related; boundary=\"quoted one\"\r\n\r\n"),
            Some("quoted one".to_string())
        );
    }

    #[test]
    fn quoted_printable_handles_soft_breaks_and_stray_equals() {
        assert_eq!(decode_quoted_printable(b"a=\r\nb"), b"ab");
        assert_eq!(decode_quoted_printable(b"a=\nb"), b"ab");
        assert_eq!(decode_quoted_printable(b"100=25"), b"100%");
        // A '=' that is not a valid escape survives rather than eating bytes.
        assert_eq!(decode_quoted_printable(b"a=zz"), b"a=zz");
    }

    #[test]
    fn base64_ignores_line_breaks_and_padding() {
        assert_eq!(decode_base64(b"aGVsbG8=").as_slice(), b"hello");
        assert_eq!(decode_base64(b"aGVs\r\nbG8=").as_slice(), b"hello");
    }

    #[test]
    fn headers_are_matched_case_insensitively_and_unfolded() {
        let headers = "CONTENT-TYPE: text/html;\r\n charset=utf-8\r\nX-Other: 1";
        assert_eq!(
            header_value(headers, "content-type").as_deref(),
            Some("text/html; charset=utf-8")
        );
    }
}
