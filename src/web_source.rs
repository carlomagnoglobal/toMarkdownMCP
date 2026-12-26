//! Byte-level source fetching and format detection for `convert_from_source`.
//!
//! The older text-only path (`sources::fetch_from_source`) decoded everything
//! as UTF-8 up front and then guessed the format from the file extension
//! alone. That loses binary formats outright (`.webarchive` is a plist), gets
//! the encoding wrong for any non-UTF-8 page, and cannot classify a URL with
//! no extension — the most common case of all.
//!
//! This module keeps the bytes as bytes, records everything the transport
//! told us (MIME type, charset, filename, final URL after redirects), and
//! decides the format from all of those signals plus a content sniff.

use anyhow::{anyhow, Result};
use once_cell::sync::Lazy;
use std::path::Path;
use std::time::Duration;
use url::Url;

use crate::pipeline::{is_structured_ext, LARGE_FILE_BYTES};
use crate::sources::{parse_content_disposition_filename, SourceType};

/// Sent when the caller does not override it. Servers routinely reject
/// requests with no User-Agent (or with a bare library default) with a 403,
/// which used to surface as an unexplained HTTP error.
pub const DEFAULT_USER_AGENT: &str = concat!(
    "Mozilla/5.0 (compatible; toMarkdownMCP/",
    env!("CARGO_PKG_VERSION"),
    "; +https://github.com/carlomagnoglobal/toMarkdownMCP)"
);

pub const DEFAULT_TIMEOUT_SECS: u64 = 30;

/// One shared client so connections and TLS sessions are reused across calls;
/// the previous code built a fresh `reqwest::Client` per request, with no
/// timeout at all, so a hung server blocked the tool forever.
static CLIENT: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
});

#[derive(Debug, Clone)]
pub struct FetchOptions {
    pub timeout: Duration,
    pub max_bytes: u64,
    pub user_agent: Option<String>,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
            max_bytes: LARGE_FILE_BYTES,
            user_agent: None,
        }
    }
}

/// Raw bytes plus every hint the transport gave us about how to read them.
#[derive(Debug, Clone, Default)]
pub struct FetchedSource {
    pub bytes: Vec<u8>,
    /// Content-Type with parameters stripped, lowercased (`text/html`).
    pub mime: Option<String>,
    /// `charset=` parameter, when the server declared one.
    pub charset: Option<String>,
    /// Address after redirects — the correct base for relative links.
    pub final_url: Option<String>,
    /// Server-declared filename, used as an extension hint.
    pub filename_hint: Option<String>,
}

/// What the bytes actually are, and therefore which converter runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceFormat {
    Html,
    Mhtml,
    Webarchive,
    Feed,
    /// A document or markup format, named by its lowercase extension (`pdf`,
    /// `docx`, `csv`, `eml`, `rst`, ...).
    Document(String),
    /// Plain text or code, fenced with this language (may be empty).
    Code(String),
}

impl SourceFormat {
    pub fn is_html_family(&self) -> bool {
        matches!(self, Self::Html | Self::Mhtml | Self::Webarchive)
    }
}

/// Fetch a source as bytes, honouring the timeout and size cap.
pub async fn fetch(source: &SourceType, opts: &FetchOptions) -> Result<FetchedSource> {
    match source {
        SourceType::Url(url) => fetch_url(url, opts).await,
        SourceType::FilePath(path) => read_file(path, opts),
        SourceType::Stdin => read_stdin(opts),
        SourceType::Directory(path) => Err(anyhow!(
            "'{}' is a directory. Use list_directory_files to enumerate it, \
             then convert individual files.",
            path
        )),
    }
}

async fn fetch_url(url: &str, opts: &FetchOptions) -> Result<FetchedSource> {
    let response = CLIENT
        .get(url)
        .header(
            reqwest::header::USER_AGENT,
            opts.user_agent.as_deref().unwrap_or(DEFAULT_USER_AGENT),
        )
        .timeout(opts.timeout)
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                anyhow!(
                    "Fetching {} timed out after {}s. Raise timeout_seconds, or use \
                     browser_open_url for a page that needs a real browser.",
                    url,
                    opts.timeout.as_secs()
                )
            } else {
                anyhow!("Failed to fetch URL: {}", e)
            }
        })?;

    if !response.status().is_success() {
        return Err(anyhow!(
            "HTTP error {}: {}",
            response.status(),
            response.status().canonical_reason().unwrap_or("Unknown")
        ));
    }

    let (mime, charset) = split_content_type(
        response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
    );

    let filename_hint = response
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_disposition_filename);

    // Redirects mean the final URL — not the requested one — is what relative
    // links resolve against.
    let final_url = Some(response.url().to_string());

    // Reject on the declared length before downloading anything.
    if let Some(len) = response.content_length() {
        if len > opts.max_bytes {
            return Err(oversize_error(url, len, opts.max_bytes));
        }
    }

    let bytes = read_capped(response, url, opts.max_bytes).await?;

    Ok(FetchedSource { bytes, mime, charset, final_url, filename_hint })
}

/// Accumulate the body, aborting as soon as it exceeds the cap so a
/// mis-declared or chunked response cannot exhaust memory.
async fn read_capped(mut response: reqwest::Response, url: &str, max_bytes: u64) -> Result<Vec<u8>> {
    let mut bytes: Vec<u8> = Vec::with_capacity(
        response.content_length().unwrap_or(8192).min(1 << 20) as usize,
    );
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| anyhow!("Failed to read response: {}", e))?
    {
        if bytes.len() as u64 + chunk.len() as u64 > max_bytes {
            return Err(oversize_error(url, bytes.len() as u64 + chunk.len() as u64, max_bytes));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn oversize_error(source: &str, size: u64, limit: u64) -> anyhow::Error {
    anyhow!(
        "{} is {:.1} MB, above the {:.0} MB limit. Pass max_bytes to raise it, or use \
         chunk_markdown/extract_chunks_for_rag for piecewise processing.",
        source,
        size as f64 / (1024.0 * 1024.0),
        limit as f64 / (1024.0 * 1024.0),
    )
}

fn read_file(path: &str, opts: &FetchOptions) -> Result<FetchedSource> {
    let p = Path::new(path);
    let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let ext = p.extension().and_then(|e| e.to_str());
    if size > opts.max_bytes && is_structured_ext(ext) {
        return Err(oversize_error(path, size, opts.max_bytes));
    }

    let bytes = std::fs::read(p).map_err(|e| anyhow!("Failed to read file '{}': {}", path, e))?;

    Ok(FetchedSource {
        bytes,
        mime: ext.and_then(mime_for_extension).map(str::to_string),
        charset: None,
        // Deliberately none: a local file's relative links point at sibling
        // files, and rewriting them to `file:///…` would be noise. An archive
        // (MHTML/webarchive) supplies the real http base from inside itself.
        final_url: None,
        filename_hint: p.file_name().and_then(|n| n.to_str()).map(str::to_string),
    })
}

fn read_stdin(opts: &FetchOptions) -> Result<FetchedSource> {
    use std::io::Read;

    let mut bytes = Vec::new();
    std::io::stdin()
        .take(opts.max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| anyhow!("Failed to read from stdin: {}", e))?;
    if bytes.len() as u64 > opts.max_bytes {
        return Err(oversize_error("stdin", bytes.len() as u64, opts.max_bytes));
    }

    Ok(FetchedSource { bytes, ..Default::default() })
}

/// Split `text/html; charset=utf-8` into a lowercased MIME and its charset.
fn split_content_type(header: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(header) = header else { return (None, None) };
    let mut parts = header.split(';');
    let mime = parts
        .next()
        .map(|m| m.trim().to_ascii_lowercase())
        .filter(|m| !m.is_empty());

    let charset = parts.find_map(|param| {
        let (key, value) = param.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("charset")
            .then(|| value.trim().trim_matches('"').to_string())
            .filter(|v| !v.is_empty())
    });

    (mime, charset)
}

fn mime_for_extension(ext: &str) -> Option<&'static str> {
    match ext.to_ascii_lowercase().as_str() {
        "html" | "htm" => Some("text/html"),
        "xhtml" => Some("application/xhtml+xml"),
        "mhtml" | "mht" => Some("multipart/related"),
        "webarchive" => Some("application/x-webarchive"),
        _ => None,
    }
}

/// Decide what the bytes are, in descending order of trustworthiness:
/// caller override, server-declared filename, source path/URL extension,
/// declared MIME type, and finally a content sniff.
pub fn detect_format(
    source: &SourceType,
    fetched: &FetchedSource,
    explicit_type: Option<&str>,
) -> SourceFormat {
    if let Some(explicit) = explicit_type.map(str::trim).filter(|t| !t.is_empty()) {
        if let Some(format) = format_from_type_name(explicit) {
            return format;
        }
        // An explicit language that is not an archive format is a code fence
        // request; honour it verbatim.
        return SourceFormat::Code(explicit.to_string());
    }

    let extension = fetched
        .filename_hint
        .as_deref()
        .and_then(extension_of)
        .or_else(|| source_extension(source));

    if let Some(format) = extension.as_deref().and_then(format_from_type_name) {
        // Sites serve HTML pages at addresses that end like documents (a wiki
        // article, a repository's file viewer), so believe a declared HTML type.
        let html_page = matches!(format, SourceFormat::Document(_))
            && fetched.mime.as_deref().and_then(format_from_mime) == Some(SourceFormat::Html);
        return if html_page { SourceFormat::Html } else { format };
    }

    if let Some(format) = fetched.mime.as_deref().and_then(format_from_mime) {
        return format;
    }

    if let Some(format) = sniff(&fetched.bytes) {
        return format;
    }

    // Plain text or code. The language is left empty on purpose: the caller
    // maps the source path through `file_type::detect_language`, which knows
    // that `.rs` means `rust`, not `rs`.
    SourceFormat::Code(String::new())
}

fn source_extension(source: &SourceType) -> Option<String> {
    match source {
        SourceType::FilePath(path) => Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase()),
        SourceType::Url(url) => {
            let parsed = Url::parse(url).ok()?;
            // Use only the path: a query string must not be mistaken for one.
            extension_of(parsed.path())
        }
        _ => None,
    }
}

fn extension_of(name: &str) -> Option<String> {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
}

/// Map an extension or an explicit `file_type` to a convertible format.
fn format_from_type_name(name: &str) -> Option<SourceFormat> {
    match name.trim().to_ascii_lowercase().as_str() {
        "html" | "htm" | "xhtml" => Some(SourceFormat::Html),
        "mhtml" | "mht" => Some(SourceFormat::Mhtml),
        "webarchive" => Some(SourceFormat::Webarchive),
        "rss" | "atom" | "feed" => Some(SourceFormat::Feed),
        ext if is_structured_ext(Some(ext)) => Some(SourceFormat::Document(ext.to_string())),
        _ => None,
    }
}

fn format_from_mime(mime: &str) -> Option<SourceFormat> {
    match mime {
        "text/html" | "application/xhtml+xml" => Some(SourceFormat::Html),
        "multipart/related" | "message/rfc822" | "application/x-mimearchive"
        | "multipart/x-mixed-replace" => Some(SourceFormat::Mhtml),
        "application/x-webarchive" => Some(SourceFormat::Webarchive),
        "application/rss+xml" | "application/atom+xml" | "application/feed+json" => {
            Some(SourceFormat::Feed)
        }
        _ => document_ext_for_mime(mime).map(|ext| SourceFormat::Document(ext.to_string())),
    }
}

fn document_ext_for_mime(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "application/pdf" => "pdf",
        "application/msword" => "doc",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "application/vnd.oasis.opendocument.text" => "odt",
        "application/rtf" | "text/rtf" => "rtf",
        "application/vnd.ms-excel" => "xls",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
        "application/vnd.oasis.opendocument.spreadsheet" => "ods",
        "text/csv" => "csv",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => "pptx",
        "application/vnd.oasis.opendocument.presentation" => "odp",
        "application/epub+zip" => "epub",
        "application/x-mobipocket-ebook" => "mobi",
        _ => return None,
    })
}

/// Last-resort content sniffing, for sources that declare nothing useful —
/// most importantly a URL with no file extension.
fn sniff(bytes: &[u8]) -> Option<SourceFormat> {
    // Binary plists start with a fixed magic; XML plists say so in the DOCTYPE.
    if bytes.starts_with(b"bplist00") {
        return Some(SourceFormat::Webarchive);
    }
    if bytes.starts_with(b"%PDF-") {
        return Some(SourceFormat::Document("pdf".to_string()));
    }

    let head_len = bytes.len().min(2048);
    let head = String::from_utf8_lossy(&bytes[..head_len]);
    let head = head.trim_start().trim_start_matches('\u{feff}');
    let lower = head.to_ascii_lowercase();

    if lower.contains("<plist") && (lower.contains("mainresource") || lower.contains("webmainresource")) {
        return Some(SourceFormat::Webarchive);
    }
    if lower.contains("<rss") || lower.contains("<feed") || lower.contains("<rdf:rdf") {
        return Some(SourceFormat::Feed);
    }
    // MHTML is a MIME message whose top-level type is multipart/related.
    if lower.contains("boundary=")
        && (lower.contains("multipart/related")
            || lower.contains("mime-version:")
            || lower.contains("snapshot-content-location:"))
    {
        return Some(SourceFormat::Mhtml);
    }
    if lower.contains("<!doctype html")
        || lower.contains("<html")
        || lower.contains("<head")
        || lower.contains("<body")
    {
        return Some(SourceFormat::Html);
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fetched(bytes: &[u8], mime: Option<&str>) -> FetchedSource {
        FetchedSource {
            bytes: bytes.to_vec(),
            mime: mime.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn url_without_an_extension_is_classified_by_content_type() {
        // The headline regression: this used to end up as a code fence.
        let source = SourceType::Url("https://example.com".into());
        let format = detect_format(&source, &fetched(b"<html></html>", Some("text/html")), None);
        assert_eq!(format, SourceFormat::Html);
    }

    #[test]
    fn url_without_extension_or_content_type_is_sniffed() {
        let source = SourceType::Url("https://example.com/page".into());
        let format = detect_format(
            &source,
            &fetched(b"<!DOCTYPE html>\n<html><body>hi</body></html>", None),
            None,
        );
        assert_eq!(format, SourceFormat::Html);
    }

    #[test]
    fn query_strings_are_not_mistaken_for_extensions() {
        let source = SourceType::Url("https://example.com/view?file=a.png".into());
        let format = detect_format(&source, &fetched(b"<html>", Some("text/html")), None);
        assert_eq!(format, SourceFormat::Html);
    }

    #[test]
    fn archive_extensions_are_recognised() {
        for (path, expected) in [
            ("a.mhtml", SourceFormat::Mhtml),
            ("a.mht", SourceFormat::Mhtml),
            ("a.webarchive", SourceFormat::Webarchive),
            ("a.htm", SourceFormat::Html),
            ("a.xhtml", SourceFormat::Html),
        ] {
            let source = SourceType::FilePath(path.into());
            assert_eq!(detect_format(&source, &fetched(b"", None), None), expected, "{}", path);
        }
    }

    #[test]
    fn documents_are_detected_by_extension_type_mime_and_magic() {
        let doc = |ext: &str| SourceFormat::Document(ext.to_string());
        let file = |p: &str| SourceType::FilePath(p.into());
        assert_eq!(detect_format(&file("a.PDF"), &fetched(b"", None), None), doc("pdf"));
        assert_eq!(detect_format(&file("a.rst"), &fetched(b"", None), None), doc("rst"));
        assert_eq!(detect_format(&SourceType::Stdin, &fetched(b"PK", None), Some("docx")), doc("docx"));
        assert_eq!(detect_format(&SourceType::Stdin, &fetched(b"%PDF-1.4", None), None), doc("pdf"));
        let url = SourceType::Url("https://example.com/download".into());
        assert_eq!(detect_format(&url, &fetched(b"", Some("application/pdf")), None), doc("pdf"));
        // A language name still asks for a code fence.
        assert_eq!(
            detect_format(&file("a.rst"), &fetched(b"", None), Some("text")),
            SourceFormat::Code("text".into())
        );
    }

    #[test]
    fn html_page_at_a_document_like_url_is_html() {
        let url = SourceType::Url("https://example.com/blob/main/report.pdf".into());
        assert_eq!(detect_format(&url, &fetched(b"<html>", Some("text/html")), None), SourceFormat::Html);
    }

    #[test]
    fn binary_plist_is_sniffed_as_a_webarchive() {
        let source = SourceType::Stdin;
        let format = detect_format(&source, &fetched(b"bplist00\x00\x01junk", None), None);
        assert_eq!(format, SourceFormat::Webarchive);
    }

    #[test]
    fn xml_plist_is_sniffed_as_a_webarchive() {
        let bytes = b"<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>WebMainResource</key>";
        assert_eq!(sniff(bytes), Some(SourceFormat::Webarchive));
    }

    #[test]
    fn mime_message_is_sniffed_as_mhtml() {
        let bytes = b"MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"x\"\r\n";
        assert_eq!(sniff(bytes), Some(SourceFormat::Mhtml));
    }

    #[test]
    fn feed_detection_still_wins_over_html() {
        let bytes = b"<?xml version=\"1.0\"?><rss version=\"2.0\"><channel></channel></rss>";
        assert_eq!(sniff(bytes), Some(SourceFormat::Feed));
    }

    #[test]
    fn explicit_file_type_overrides_everything() {
        let source = SourceType::FilePath("a.webarchive".into());
        assert_eq!(
            detect_format(&source, &fetched(b"bplist00", Some("text/html")), Some("html")),
            SourceFormat::Html
        );
        // A language name that is not an archive format becomes a code fence.
        assert_eq!(
            detect_format(&source, &fetched(b"", None), Some("rust")),
            SourceFormat::Code("rust".into())
        );
    }

    #[test]
    fn content_disposition_filename_beats_the_url_path() {
        let source = SourceType::Url("https://example.com/download".into());
        let mut f = fetched(b"", None);
        f.filename_hint = Some("page.mhtml".into());
        assert_eq!(detect_format(&source, &f, None), SourceFormat::Mhtml);
    }

    #[test]
    fn plain_code_defers_language_naming_to_the_caller() {
        // An empty language means "ask file_type::detect_language", which maps
        // `.rs` to `rust`; returning the bare extension would fence it as ```rs.
        let source = SourceType::FilePath("main.rs".into());
        assert_eq!(
            detect_format(&source, &fetched(b"fn main() {}", None), None),
            SourceFormat::Code(String::new())
        );
    }

    #[test]
    fn content_type_is_split_into_mime_and_charset() {
        assert_eq!(
            split_content_type(Some("Text/HTML; charset=\"Shift_JIS\"")),
            (Some("text/html".into()), Some("Shift_JIS".into()))
        );
        assert_eq!(split_content_type(Some("text/plain")), (Some("text/plain".into()), None));
        assert_eq!(split_content_type(None), (None, None));
    }

    #[test]
    fn directory_sources_name_the_right_tool() {
        let err = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(fetch(&SourceType::Directory("src".into()), &FetchOptions::default()))
            .unwrap_err();
        assert!(err.to_string().contains("list_directory_files"), "got: {}", err);
    }

    #[test]
    fn oversized_local_files_are_refused_before_reading() {
        let opts = FetchOptions { max_bytes: 1, ..Default::default() };
        let err = read_file("examples/sample.html", &opts).unwrap_err();
        assert!(err.to_string().contains("max_bytes"), "got: {}", err);
    }

    #[test]
    fn is_html_family_covers_the_archive_formats() {
        assert!(SourceFormat::Html.is_html_family());
        assert!(SourceFormat::Mhtml.is_html_family());
        assert!(SourceFormat::Webarchive.is_html_family());
        assert!(!SourceFormat::Feed.is_html_family());
        assert!(!SourceFormat::Code("rust".into()).is_html_family());
    }
}
