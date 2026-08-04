use anyhow::{anyhow, Result};
use encoding_rs::{Encoding, WINDOWS_1252};
use scraper::{Html, Selector};
use std::collections::BTreeMap;
use url::Url;
use crate::code_language_detector::LanguageDetector;

/// Decode bytes that are expected to hold HTML, choosing the encoding the way a
/// browser does: BOM, then the charset the transport declared (HTTP header,
/// MIME part, or webarchive `TextEncodingName`), then an in-document
/// `<meta charset>`, and finally UTF-8 with a windows-1252 fallback — the
/// HTML5 default for unlabelled bytes.
///
/// Never fails: undecodable sequences become U+FFFD rather than losing the
/// document, which is what `String::from_utf8` used to do.
pub fn decode_html_bytes(bytes: &[u8], declared_charset: Option<&str>) -> String {
    decode_bytes(bytes, declared_charset, true)
}

/// Decode bytes that are *not* HTML — source code, plain text.
///
/// Same rules as [`decode_html_bytes`] minus the `<meta charset>` sniff: a
/// `charset=` string that happens to appear inside source code must not change
/// how the file is read.
pub fn decode_text_bytes(bytes: &[u8], declared_charset: Option<&str>) -> String {
    decode_bytes(bytes, declared_charset, false)
}

fn decode_bytes(bytes: &[u8], declared_charset: Option<&str>, sniff_meta: bool) -> String {
    if let Some((encoding, bom_len)) = Encoding::for_bom(bytes) {
        return encoding
            .decode_without_bom_handling(&bytes[bom_len..])
            .0
            .into_owned();
    }

    let declared = declared_charset
        .map(str::trim)
        .filter(|label| !label.is_empty())
        // `for_label_no_replacement` rejects labels that would map to the
        // replacement encoding and turn the whole page into U+FFFD.
        .and_then(|label| Encoding::for_label_no_replacement(label.as_bytes()));

    let chosen = declared.or_else(|| sniff_meta.then(|| sniff_meta_charset(bytes)).flatten());
    if let Some(encoding) = chosen {
        return encoding.decode_without_bom_handling(bytes).0.into_owned();
    }

    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => WINDOWS_1252.decode_without_bom_handling(bytes).0.into_owned(),
    }
}

/// Look for `<meta charset=…>` or `<meta http-equiv="content-type"
/// content="…charset=…">` in the document's head, as browsers do.
fn sniff_meta_charset(bytes: &[u8]) -> Option<&'static Encoding> {
    // Browsers cap the pre-scan; 1 KiB covers every real-world `<head>` opener
    // and keeps this cheap on multi-megabyte documents.
    let window = &bytes[..bytes.len().min(1024)];
    let text = String::from_utf8_lossy(window).to_ascii_lowercase();

    let mut cursor = 0;
    while let Some(offset) = text[cursor..].find("charset") {
        let after = cursor + offset + "charset".len();
        cursor = after;
        let rest = text[after..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else { continue };
        let value = rest
            .trim_start()
            .trim_start_matches(['"', '\''])
            .split(|c: char| c == '"' || c == '\'' || c == ';' || c == '>' || c == '/' || c.is_whitespace())
            .next()
            .unwrap_or("");
        if let Some(encoding) = Encoding::for_label_no_replacement(value.as_bytes()) {
            return Some(encoding);
        }
    }
    None
}

/// The decoded text of an element, collapsing internal whitespace.
///
/// Used wherever a value is text rather than markup — `<title>`, headings.
/// `inner_html()` would leave character references encoded, so a page titled
/// `A &gt; B` rendered as the literal `A &gt; B` in the Markdown.
fn element_text(element: &scraper::ElementRef) -> String {
    let text: String = element.text().collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Attributes whose value is a URL that should be made absolute.
const URL_ATTRIBUTES: [&str; 4] = ["href", "src", "poster", "srcset"];

/// Rewrite relative `href`/`src`/`srcset`/`poster` values against `base_url` so
/// the resulting Markdown links still work away from their original document.
///
/// An in-document `<base href>` takes precedence over `base_url`, matching the
/// HTML spec. Absolute URLs, fragments, and non-fetchable schemes
/// (`data:`, `mailto:`, `tel:`, `javascript:`) are left untouched.
pub fn resolve_relative_urls(html: &str, base_url: &str) -> String {
    let Ok(base) = Url::parse(base_url) else {
        return html.to_string();
    };
    let base = document_base(html, &base);
    rewrite_url_attributes(html, &base)
}

/// Apply an in-document `<base href>` on top of the transport-level base.
fn document_base(html: &str, fallback: &Url) -> Url {
    let lower = html.to_ascii_lowercase();
    let Some(start) = find_tag(&lower, "base") else { return fallback.clone() };
    let Some(end) = find_tag_end(html, start) else { return fallback.clone() };
    let tag = &html[start..=end];

    attributes(tag)
        .find(|(name, _)| name.eq_ignore_ascii_case("href"))
        .and_then(|(_, value)| fallback.join(value.trim()).ok())
        .unwrap_or_else(|| fallback.clone())
}

/// Locate `<name` as a real tag boundary (not a prefix of a longer tag name).
fn find_tag(lower_html: &str, name: &str) -> Option<usize> {
    let needle = format!("<{}", name);
    let mut cursor = 0;
    while let Some(offset) = lower_html[cursor..].find(&needle) {
        let start = cursor + offset;
        match lower_html.as_bytes().get(start + needle.len()) {
            Some(b'>') | Some(b' ') | Some(b'/') | Some(b'\t') | Some(b'\n') | Some(b'\r') => {
                return Some(start)
            }
            _ => cursor = start + needle.len(),
        }
    }
    None
}

/// Find the `>` that closes the tag starting at `start`, ignoring any `>` that
/// sits inside a quoted attribute value.
fn find_tag_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut quote: Option<u8> = None;
    for (offset, &byte) in bytes.iter().enumerate().skip(start) {
        match (quote, byte) {
            (Some(q), b) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'"') | (None, b'\'') => quote = Some(byte),
            (None, b'>') => return Some(offset),
            (None, _) => {}
        }
    }
    None
}

fn rewrite_url_attributes(html: &str, base: &Url) -> String {
    let mut out = String::with_capacity(html.len() + html.len() / 8);
    let mut pos = 0;

    while pos < html.len() {
        let Some(offset) = html[pos..].find('<') else {
            out.push_str(&html[pos..]);
            return out;
        };
        let lt = pos + offset;
        out.push_str(&html[pos..lt]);

        // Comments may contain `>` and even markup; copy them through verbatim.
        if html[lt..].starts_with("<!--") {
            let end = html[lt..]
                .find("-->")
                .map(|rel| lt + rel + 3)
                .unwrap_or(html.len());
            out.push_str(&html[lt..end]);
            pos = end;
            continue;
        }

        let Some(gt) = find_tag_end(html, lt) else {
            out.push_str(&html[lt..]);
            return out;
        };
        let tag = &html[lt..=gt];

        // Only element open tags carry URL attributes; `</a>`, `<!doctype>`
        // and stray `<` in text are copied as-is.
        match html.as_bytes().get(lt + 1) {
            Some(b) if b.is_ascii_alphabetic() => out.push_str(&rewrite_tag(tag, base)),
            _ => out.push_str(tag),
        }
        pos = gt + 1;
    }

    out
}

/// Rewrite the URL-bearing attributes of a single open tag, preserving every
/// other byte (attribute order, quoting style, and whitespace).
fn rewrite_tag(tag: &str, base: &Url) -> String {
    let mut out = String::with_capacity(tag.len());
    let mut last = 0;

    for (name, value, value_span) in attribute_spans(tag) {
        if !URL_ATTRIBUTES.iter().any(|a| name.eq_ignore_ascii_case(a)) {
            continue;
        }
        let resolved = if name.eq_ignore_ascii_case("srcset") {
            resolve_srcset(value, base)
        } else {
            resolve_url(value, base)
        };
        if resolved == value {
            continue;
        }
        out.push_str(&tag[last..value_span.0]);
        out.push_str(&resolved);
        last = value_span.1;
    }

    out.push_str(&tag[last..]);
    out
}

/// Yield `(name, value)` pairs for an open tag.
fn attributes(tag: &str) -> impl Iterator<Item = (&str, &str)> {
    attribute_spans(tag).map(|(name, value, _)| (name, value))
}

/// Yield `(name, value, (value_start, value_end))` for each attribute of an
/// open tag. The span covers the value only, excluding any surrounding quotes,
/// so a caller can splice a replacement in without reformatting the tag.
fn attribute_spans(tag: &str) -> impl Iterator<Item = (&str, &str, (usize, usize))> {
    let bytes = tag.as_bytes();
    // Skip `<` and the tag name.
    let mut i = 1;
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
        i += 1;
    }

    std::iter::from_fn(move || {
        loop {
            while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
                i += 1;
            }
            if i >= bytes.len() || bytes[i] == b'>' {
                return None;
            }

            let name_start = i;
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'=' | b'>' | b'/')
            {
                i += 1;
            }
            let name = &tag[name_start..i];

            let mut probe = i;
            while probe < bytes.len() && bytes[probe].is_ascii_whitespace() {
                probe += 1;
            }
            // A valueless attribute (`disabled`); move on to the next one.
            if probe >= bytes.len() || bytes[probe] != b'=' {
                if name.is_empty() {
                    i += 1;
                }
                continue;
            }
            probe += 1;
            while probe < bytes.len() && bytes[probe].is_ascii_whitespace() {
                probe += 1;
            }
            if probe >= bytes.len() {
                return None;
            }

            let (value_start, value_end) = match bytes[probe] {
                quote @ (b'"' | b'\'') => {
                    let start = probe + 1;
                    let end = tag[start..]
                        .find(quote as char)
                        .map(|rel| start + rel)
                        .unwrap_or(tag.len());
                    i = (end + 1).min(tag.len());
                    (start, end)
                }
                _ => {
                    let start = probe;
                    let mut end = start;
                    while end < bytes.len()
                        && !bytes[end].is_ascii_whitespace()
                        && bytes[end] != b'>'
                    {
                        end += 1;
                    }
                    i = end;
                    (start, end)
                }
            };

            return Some((name, &tag[value_start..value_end], (value_start, value_end)));
        }
    })
}

/// Resolve one URL against `base`, leaving anything already absolute or
/// non-fetchable alone.
fn resolve_url(value: &str, base: &Url) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || has_scheme(trimmed) {
        return value.to_string();
    }
    match base.join(trimmed) {
        Ok(absolute) => absolute.to_string(),
        Err(_) => value.to_string(),
    }
}

/// True when the value already starts with a URL scheme. A colon that appears
/// after a `/`, `?`, or `#` belongs to the path, not a scheme
/// (`docs/ratio:2/x` is relative).
fn has_scheme(value: &str) -> bool {
    let Some(colon) = value.find(':') else { return false };
    if value[..colon].contains(['/', '?', '#']) {
        return false;
    }
    let mut chars = value[..colon].chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Resolve every candidate in a `srcset`, keeping its width/density descriptor.
fn resolve_srcset(value: &str, base: &Url) -> String {
    value
        .split(',')
        .map(|candidate| {
            let trimmed = candidate.trim();
            if trimmed.is_empty() {
                return candidate.to_string();
            }
            match trimmed.split_once(char::is_whitespace) {
                Some((url, descriptor)) => {
                    format!("{} {}", resolve_url(url, base), descriptor.trim())
                }
                None => resolve_url(trimmed, base),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Enhance HTML code blocks with detected language information
pub fn enhance_code_blocks_with_language(html_content: &str) -> Result<String> {
    let detector = LanguageDetector::new();
    let mut result = String::with_capacity(html_content.len());
    let mut rest = html_content;

    while let Some(start) = rest.find("<code") {
        let Some(end_offset) = rest[start..].find('>') else {
            break; // malformed trailing tag: emit as-is below
        };
        let tag_end = start + end_offset + 1;
        let tag = &rest[start..tag_end];

        // Already has a language specification: emit unchanged and move on.
        if tag.contains("language-") || tag.contains("lang-") {
            result.push_str(&rest[..tag_end]);
            rest = &rest[tag_end..];
            continue;
        }

        let detected = rest[tag_end..].find("</code>").and_then(|close_pos| {
            detector.detect_language(&rest[tag_end..tag_end + close_pos])
        });

        match detected {
            Some(lang) => {
                result.push_str(&rest[..start]);
                result.push_str(&tag[..tag.len() - 1]);
                result.push_str(&format!(" class=\"language-{}\">", lang));
            }
            None => result.push_str(&rest[..tag_end]),
        }
        rest = &rest[tag_end..];
    }

    result.push_str(rest);
    Ok(result)
}

/// Remove non-content elements (script, style, noscript, template) whose
/// text would otherwise leak into the Markdown output. Used for
/// browser-captured pages, which always carry inline scripts.
pub fn strip_non_content_tags(html: &str) -> String {
    let mut result = String::with_capacity(html.len());
    // ASCII-only lowercasing keeps byte offsets aligned with `html`.
    let lower = {
        let mut s = html.to_string();
        s.make_ascii_lowercase();
        s
    };
    let tags = ["script", "style", "noscript", "template"];
    let mut pos = 0;

    while pos < html.len() {
        // Find the nearest opening tag of interest at or after `pos`.
        let next = tags
            .iter()
            .filter_map(|tag| {
                lower[pos..].find(&format!("<{}", tag)).and_then(|rel| {
                    let start = pos + rel;
                    // Ensure it's a real tag boundary: "<script>" / "<script " / "<script/"
                    let after = lower.as_bytes().get(start + 1 + tag.len());
                    match after {
                        Some(b'>') | Some(b' ') | Some(b'/') | Some(b'\t') | Some(b'\n') => {
                            Some((start, *tag))
                        }
                        _ => None,
                    }
                })
            })
            .min_by_key(|(start, _)| *start);

        match next {
            Some((start, tag)) => {
                result.push_str(&html[pos..start]);
                let close = format!("</{}", tag);
                match lower[start..].find(&close) {
                    Some(rel) => {
                        let close_start = start + rel;
                        // Skip past the closing '>'
                        pos = match lower[close_start..].find('>') {
                            Some(gt) => close_start + gt + 1,
                            None => html.len(),
                        };
                    }
                    None => pos = html.len(), // unterminated: drop the rest
                }
            }
            None => {
                result.push_str(&html[pos..]);
                break;
            }
        }
    }

    result
}

/// Convert HTML content to Markdown (basic conversion)
#[allow(dead_code)]
pub fn html_to_markdown(html_content: &str) -> Result<String> {
    // Use html2md for basic conversion
    let mut markdown = html2md::parse_html(html_content);

    // Clean up common artifacts
    markdown = cleanup_markdown(&markdown);

    Ok(markdown)
}

/// Convert HTML content with enhanced formatting (wrapper for backward compatibility)
#[allow(dead_code)]
pub fn html_to_markdown_enhanced(html_content: &str) -> Result<String> {
    html_to_markdown_with_options(html_content, false, false)
}

/// Convert HTML content with optional metadata extraction and CSS hints (wrapper)
#[allow(dead_code)]
pub fn html_to_markdown_with_metadata(html_content: &str, extract_metadata: bool) -> Result<String> {
    html_to_markdown_with_options(html_content, extract_metadata, false)
}

/// Convert HTML content with all options
pub fn html_to_markdown_with_options(
    html_content: &str,
    extract_metadata: bool,
    preserve_css_hints: bool,
) -> Result<String> {
    let document = Html::parse_document(html_content);
    let mut markdown = String::new();

    // Extract metadata if requested
    if extract_metadata {
        let metadata = extract_html_metadata(html_content)?;
        if !metadata.is_empty() {
            markdown.push_str(&metadata_to_yaml_frontmatter(&metadata));
            markdown.push('\n');
        }
    }

    // Extract title if present
    let title_selector = Selector::parse("title").map_err(|_| anyhow!("Invalid selector"))?;
    if let Some(title_elem) = document.select(&title_selector).next() {
        let title = element_text(&title_elem);
        if !title.is_empty() {
            markdown.push_str(&format!("# {}\n\n", title));
        }
    }

    // Extract main content
    let body_selector = Selector::parse("body").map_err(|_| anyhow!("Invalid selector"))?;
    let body = if let Some(body_elem) = document.select(&body_selector).next() {
        body_elem.inner_html()
    } else {
        // Fallback to full document if no body tag
        document.root_element().inner_html()
    };

    // Enhance code blocks with language detection
    let processed_html = enhance_code_blocks_with_language(&body)?;

    // Optionally add CSS hints to HTML before conversion
    let processed_html = if preserve_css_hints {
        add_css_hints_to_html(&processed_html)?
    } else {
        processed_html
    };

    // Convert body HTML to markdown
    let body_markdown = html2md::parse_html(&processed_html);
    markdown.push_str(&cleanup_markdown(&body_markdown));

    Ok(markdown)
}

/// Extract text content from HTML
#[allow(dead_code)]
pub fn html_to_text(html_content: &str) -> Result<String> {
    let document = Html::parse_document(html_content);

    let mut text = String::new();
    let body_selector = Selector::parse("body").map_err(|_| anyhow!("Invalid selector"))?;
    let body = if let Some(body_elem) = document.select(&body_selector).next() {
        body_elem
    } else {
        document.root_element()
    };

    for node in body.descendants() {
        if let scraper::node::Node::Text(text_node) = node.value() {
            let text_content = text_node.trim();
            if !text_content.is_empty() {
                text.push_str(text_content);
                text.push(' ');
            }
        }
    }

    Ok(text.trim().to_string())
}

/// Clean up Markdown output
fn cleanup_markdown(markdown: &str) -> String {
    let mut result = String::new();
    let mut prev_blank = false;

    for line in markdown.lines() {
        let trimmed = line.trim();

        // Skip multiple consecutive blank lines
        if trimmed.is_empty() {
            if !prev_blank {
                result.push('\n');
                prev_blank = true;
            }
        } else {
            // Remove excess spaces
            let cleaned = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");

            // Add line with consistent formatting
            result.push_str(&cleaned);
            result.push('\n');
            prev_blank = false;
        }
    }

    // Remove trailing whitespace
    result.trim_end().to_string() + "\n"
}

/// Extract metadata from HTML and return as key-value map
pub fn extract_html_metadata(html_content: &str) -> Result<BTreeMap<String, String>> {
    let document = Html::parse_document(html_content);
    let mut metadata = BTreeMap::new();

    // Extract title
    let title_selector = Selector::parse("title").map_err(|_| anyhow!("Invalid selector"))?;
    if let Some(title_elem) = document.select(&title_selector).next() {
        let title = element_text(&title_elem);
        if !title.is_empty() {
            metadata.insert("title".to_string(), title);
        }
    }

    // Extract meta tags (description, author, keywords, etc.)
    let meta_selector = Selector::parse("meta").map_err(|_| anyhow!("Invalid selector"))?;

    for meta_elem in document.select(&meta_selector) {
        let elem = meta_elem.value();

        // Check for name attribute (standard meta tags)
        if let Some(name) = elem.attr("name") {
            if let Some(content) = elem.attr("content") {
                let key = name.to_lowercase();
                if !content.is_empty() && !metadata.contains_key(&key) {
                    metadata.insert(key, content.to_string());
                }
            }
        }

        // Check for property attribute (Open Graph)
        if let Some(property) = elem.attr("property") {
            if let Some(content) = elem.attr("content") {
                if property.starts_with("og:") && !content.is_empty() {
                    let key = property.replace("og:", "og_");
                    metadata.entry(key).or_insert_with(|| content.to_string());
                }
            }
        }
    }

    // Extract language from html tag
    let html_selector = Selector::parse("html").map_err(|_| anyhow!("Invalid selector"))?;
    if let Some(html_elem) = document.select(&html_selector).next() {
        if let Some(lang) = html_elem.value().attr("lang") {
            metadata.insert("language".to_string(), lang.to_string());
        }
    }

    Ok(metadata)
}

/// Extract detailed metadata for analysis
#[allow(dead_code)]
pub fn extract_html_metadata_detailed(html_content: &str) -> Result<HtmlMetadata> {
    let document = Html::parse_document(html_content);
    let mut metadata = HtmlMetadata::default();
    let map = extract_html_metadata(html_content)?;

    // Populate HtmlMetadata from map
    if let Some(title) = map.get("title") {
        metadata.title = Some(title.clone());
    }
    if let Some(description) = map.get("description") {
        metadata.description = Some(description.clone());
    }

    // Extract headings
    let h1_selector = Selector::parse("h1").map_err(|_| anyhow!("Invalid selector"))?;
    for h1 in document.select(&h1_selector) {
        metadata.headings.push(element_text(&h1));
    }

    // Count various elements
    let p_selector = Selector::parse("p").map_err(|_| anyhow!("Invalid selector"))?;
    metadata.paragraph_count = document.select(&p_selector).count();

    let a_selector = Selector::parse("a").map_err(|_| anyhow!("Invalid selector"))?;
    metadata.link_count = document.select(&a_selector).count();

    let img_selector = Selector::parse("img").map_err(|_| anyhow!("Invalid selector"))?;
    metadata.image_count = document.select(&img_selector).count();

    let code_selector = Selector::parse("code").map_err(|_| anyhow!("Invalid selector"))?;
    metadata.code_block_count = document.select(&code_selector).count();

    Ok(metadata)
}

/// True when a value cannot be written as a YAML plain scalar.
///
/// Page metadata is arbitrary attacker-ish text — `@handle`, `#FFFFFF`,
/// `{json}` — and getting this wrong produces frontmatter that fails to parse
/// (or, for `#`, silently truncates the value into a comment).
fn needs_yaml_quoting(value: &str) -> bool {
    if value.is_empty() || value.trim() != value {
        return true;
    }
    // Indicators that may not start a plain scalar (YAML 1.2 §7.3.3).
    if value.starts_with([
        '-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%', '@',
        '`',
    ]) {
        return true;
    }
    // ": " ends a key and " #" starts a comment, anywhere in the value.
    if value.contains(": ") || value.ends_with(':') || value.contains(" #") {
        return true;
    }
    value.contains(['\n', '\r', '\t', '"', '\\'])
}

/// Escape a value for a YAML double-quoted scalar, where `\` and `"` are the
/// escape characters and control characters must not appear raw.
fn escape_yaml_double_quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 8);
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

/// Convert metadata map to YAML frontmatter format
pub fn metadata_to_yaml_frontmatter(metadata: &BTreeMap<String, String>) -> String {
    if metadata.is_empty() {
        return String::new();
    }

    let mut yaml = String::from("---\n");

    for (key, value) in metadata.iter() {
        // Skip internal keys
        if key == "og_image" || key == "og_type" {
            continue;
        }

        // Format the key. A colon survives from nested Open Graph properties
        // (`og:image:height`); left in place it makes an ambiguous YAML key.
        let formatted_key = key.replace(['_', ':'], "-");

        if needs_yaml_quoting(value) {
            yaml.push_str(&format!("{}: \"{}\"\n", formatted_key, escape_yaml_double_quoted(value)));
        } else {
            yaml.push_str(&format!("{}: {}\n", formatted_key, value));
        }
    }

    yaml.push_str("---\n");
    yaml
}

/// Extract CSS styling hints from HTML and inject as comments
pub fn add_css_hints_to_html(html_content: &str) -> Result<String> {
    let document = Html::parse_document(html_content);
    let mut enhanced_html = String::new();

    // Extract inline styles from style tag if present
    let style_selector = Selector::parse("style").map_err(|_| anyhow!("Invalid selector"))?;
    let _styles: Vec<String> = document
        .select(&style_selector)
        .map(|elem| elem.inner_html())
        .collect();

    // Process elements with inline styles or classes
    process_elements_with_hints(html_content, &mut enhanced_html)?;

    Ok(enhanced_html)
}

/// Process HTML elements and add CSS hints as comments
fn process_elements_with_hints(html_content: &str, output: &mut String) -> Result<()> {
    let document = Html::parse_document(html_content);

    // Get all elements with style attribute
    let all_selector = Selector::parse("*").map_err(|_| anyhow!("Invalid selector"))?;

    for elem in document.select(&all_selector) {
        if let Some(style) = elem.value().attr("style") {
            let hints = extract_style_hints(style);
            if !hints.is_empty() {
                // Store hints for later use (they'll be added by html2md processing)
                // For now, we'll use a different approach - modify the HTML directly
            }
        }
    }

    // For now, return the original HTML - hints will be added during conversion
    *output = html_content.to_string();
    Ok(())
}

/// Extract meaningful CSS hints from a style attribute
pub fn extract_style_hints(style: &str) -> Vec<(String, String)> {
    let mut hints = Vec::new();

    let declarations = style.split(';')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());

    let meaningful_properties = [
        "color",
        "background-color",
        "background",
        "font-weight",
        "font-style",
        "text-align",
        "text-decoration",
        "font-size",
        "text-transform",
        "letter-spacing",
        "line-height",
        "margin",
        "padding",
        "border",
        "display",
        "font-family",
    ];

    for decl in declarations {
        if let Some(colon_pos) = decl.find(':') {
            let property = decl[..colon_pos].trim().to_lowercase();
            let value = decl[colon_pos + 1..].trim().to_string();

            // Only keep meaningful properties, skip defaults and framework utilities
            if meaningful_properties.contains(&property.as_str()) && !is_default_value(&property, &value) {
                hints.push((property, value));
            }
        }
    }

    hints
}

/// Check if a CSS value is a default/common value we can skip
fn is_default_value(property: &str, value: &str) -> bool {
    match property {
        "display" => matches!(value, "block" | "inline"),
        "margin" | "padding" => matches!(value, "0" | "auto"),
        "font-weight" => matches!(value, "normal" | "400"),
        "font-style" => matches!(value, "normal"),
        "text-align" => matches!(value, "left"),
        "text-decoration" => matches!(value, "none"),
        "line-height" => matches!(value, "1" | "1.2" | "normal"),
        "color" => value.contains("inherit"),
        _ => false,
    }
}

/// Format CSS hints as HTML comments for insertion into Markdown
#[allow(dead_code)]
pub fn format_css_hints_as_comment(hints: &[(String, String)]) -> String {
    if hints.is_empty() {
        return String::new();
    }

    let mut comment = String::from("<!-- CSS: ");

    let hint_strs: Vec<String> = hints
        .iter()
        .map(|(prop, val)| format!("{}: {}", prop, val))
        .collect();

    comment.push_str(&hint_strs.join("; "));
    comment.push_str(" -->\n");

    comment
}

/// Check if text contains styling markers
#[allow(dead_code)]
pub fn get_text_formatting_hints(text: &str) -> Vec<String> {
    let mut hints = Vec::new();

    // Detect text that might be styled
    if text.chars().all(|c| c.is_uppercase() || c.is_whitespace()) && text.len() > 3 {
        hints.push("text-transform: uppercase".to_string());
    }

    if text.contains("**") || text.contains("***") {
        hints.push("font-weight: bold".to_string());
    }

    if text.contains("_") || text.contains("*") {
        hints.push("font-style: italic".to_string());
    }

    hints
}

#[derive(Debug, Default)]
#[allow(dead_code)]
pub struct HtmlMetadata {
    pub title: Option<String>,
    pub description: Option<String>,
    pub headings: Vec<String>,
    pub paragraph_count: usize,
    pub link_count: usize,
    pub image_count: usize,
    pub code_block_count: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_enhance_code_blocks_keeps_content_before_classed_code() {
        // Regression: content preceding a <code> tag that already has a
        // language class must not be discarded.
        let html = r#"<p>Intro paragraph that must survive.</p><code class="language-rust">fn x() {}</code><p>Middle text.</p><code class="lang-js">let y;</code><p>Tail.</p>"#;
        let out = enhance_code_blocks_with_language(html).unwrap();
        assert!(out.contains("Intro paragraph that must survive."));
        assert!(out.contains("Middle text."));
        assert!(out.contains("Tail."));
    }

    #[test]
    fn test_enhance_code_blocks_no_language_detected_terminates() {
        // Regression: a code block whose language can't be detected must not
        // loop forever or lose surrounding content.
        let html = "<p>before</p><code>zzz qqq</code><p>after</p>";
        let out = enhance_code_blocks_with_language(html).unwrap();
        assert!(out.contains("before"));
        assert!(out.contains("zzz qqq"));
        assert!(out.contains("after"));
    }

    #[test]
    fn test_enhance_code_blocks_adds_language_class() {
        let html = r#"<code>fn main() { println!("hi"); }</code>"#;
        let out = enhance_code_blocks_with_language(html).unwrap();
        assert!(out.contains("language-"), "expected a language class: {}", out);
        assert!(out.contains("<code class="), "class joined to tag name: {}", out);
    }

    #[test]
    fn test_strip_non_content_tags() {
        let html = r#"<html><head><style>.x{color:red}</style><SCRIPT src="a.js"></SCRIPT></head><body><p>Hello</p><script>var data = [1,2,3];</script><noscript>enable js</noscript></body></html>"#;
        let stripped = strip_non_content_tags(html);
        assert!(stripped.contains("<p>Hello</p>"));
        assert!(!stripped.contains("var data"));
        assert!(!stripped.contains("color:red"));
        assert!(!stripped.contains("enable js"));
    }

    #[test]
    fn test_strip_non_content_tags_no_false_positives() {
        // "scriptable" is not a <script> tag; unrelated tags survive.
        let html = "<p>scriptable <scripted>x</scripted> style guide</p>";
        assert_eq!(strip_non_content_tags(html), html);
    }

    #[test]
    fn test_strip_non_content_tags_unterminated() {
        let html = "<p>Keep</p><script>var x = 1;";
        let stripped = strip_non_content_tags(html);
        assert_eq!(stripped, "<p>Keep</p>");
    }

    #[test]
    fn test_html_to_markdown_simple() {
        let html = "<h1>Hello</h1><p>This is a test.</p>";
        let result = html_to_markdown(html).unwrap();
        assert!(result.contains("Hello"));
        assert!(result.contains("test"));
    }

    #[test]
    fn test_html_to_text() {
        let html = "<h1>Hello</h1><p>This is a test.</p>";
        let result = html_to_text(html).unwrap();
        assert!(result.contains("Hello"));
        assert!(result.contains("test"));
    }

    #[test]
    fn test_cleanup_markdown() {
        let markdown = "# Title\n\n\n\nSome text\n\n\nMore text";
        let result = cleanup_markdown(markdown);
        // Should remove multiple consecutive blank lines
        assert!(!result.contains("\n\n\n"));
    }

    // ---- decode_html_bytes -------------------------------------------------

    #[test]
    fn decode_prefers_bom_over_everything() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice("café".as_bytes());
        // A wrong declared charset must not win against the BOM.
        assert_eq!(decode_html_bytes(&bytes, Some("shift_jis")), "café");
    }

    #[test]
    fn decode_honours_declared_charset() {
        // "café" in windows-1252: the 0xE9 byte is invalid UTF-8.
        let bytes = [b'c', b'a', b'f', 0xE9];
        assert_eq!(decode_html_bytes(&bytes, Some("windows-1252")), "café");
        assert_eq!(decode_html_bytes(&bytes, Some("ISO-8859-1")), "café");
    }

    #[test]
    fn decode_sniffs_meta_charset() {
        let mut bytes = b"<html><head><meta charset=\"windows-1252\"></head><body>caf".to_vec();
        bytes.push(0xE9);
        bytes.extend_from_slice(b"</body></html>");
        assert!(decode_html_bytes(&bytes, None).contains("café"));
    }

    #[test]
    fn decode_sniffs_http_equiv_meta() {
        let mut bytes =
            b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=windows-1252\"><p>caf"
                .to_vec();
        bytes.push(0xE9);
        assert!(decode_html_bytes(&bytes, None).contains("café"));
    }

    #[test]
    fn decode_falls_back_to_windows_1252_for_unlabelled_bytes() {
        // No BOM, no declaration, not valid UTF-8 — must not lose the document.
        let bytes = [b'<', b'p', b'>', 0xE9, b'<', b'/', b'p', b'>'];
        assert_eq!(decode_html_bytes(&bytes, None), "<p>é</p>");
    }

    /// Parse generated frontmatter with a real YAML parser, panicking with the
    /// offending text on failure.
    fn parse_frontmatter(yaml: &str) -> serde_yaml::Mapping {
        let body = yaml
            .trim()
            .strip_prefix("---")
            .and_then(|s| s.strip_suffix("---"))
            .expect("frontmatter delimiters");
        serde_yaml::from_str::<serde_yaml::Value>(body)
            .unwrap_or_else(|e| panic!("invalid YAML: {}\n---\n{}\n---", e, body))
            .as_mapping()
            .cloned()
            .expect("a mapping")
    }

    #[test]
    fn conversion_preserves_source_attribute_order() {
        // Regression: scraper stores attributes in a HashMap unless its
        // `deterministic` feature is on, and the body round-trip re-serializes
        // them. With a per-process hash seed, converting the same page twice
        // reordered attributes and produced a spurious diff in a synced vault.
        let html = r#"<html><body><p>t</p><img src="a.png" width="10" height="20" alt="x" loading="lazy" class="c"></body></html>"#;
        let md = html_to_markdown_with_options(html, false, false).unwrap();
        let tag = md
            .find("<img")
            .map(|start| &md[start..md[start..].find('>').unwrap() + start + 1])
            .expect("img tag survives conversion");
        assert_eq!(
            tag,
            r#"<img src="a.png" width="10" height="20" alt="x" loading="lazy" class="c">"#,
            "attributes must keep source order (is scraper's `deterministic` feature enabled?)"
        );
    }

    #[test]
    fn conversion_is_byte_stable_across_repeats() {
        let html = r#"<html><head><title>T</title></head><body><a href="/x" rel="nofollow" title="t" data-a="1" data-b="2">l</a></body></html>"#;
        let first = html_to_markdown_with_options(html, true, false).unwrap();
        for _ in 0..5 {
            assert_eq!(html_to_markdown_with_options(html, true, false).unwrap(), first);
        }
    }

    #[test]
    fn frontmatter_quotes_yaml_indicator_characters() {
        // Regression: real page metadata contains `@handle` and `#FFFFFF`.
        // `@` cannot start a plain scalar (invalid YAML), and an unquoted `#`
        // silently turned the rest of the value into a comment.
        let mut meta = BTreeMap::new();
        meta.insert("twitter:creator".to_string(), "@shannholmberg".to_string());
        meta.insert("theme-color".to_string(), "#FFFFFF".to_string());
        meta.insert("weird".to_string(), "- leading dash".to_string());
        meta.insert("braced".to_string(), "{not: json}".to_string());

        let parsed = parse_frontmatter(&metadata_to_yaml_frontmatter(&meta));
        let get = |k: &str| parsed.get(serde_yaml::Value::from(k)).and_then(|v| v.as_str());
        assert_eq!(get("twitter-creator"), Some("@shannholmberg"));
        // Would have been null (comment) before quoting.
        assert_eq!(get("theme-color"), Some("#FFFFFF"));
        assert_eq!(get("weird"), Some("- leading dash"));
        assert_eq!(get("braced"), Some("{not: json}"));
    }

    #[test]
    fn frontmatter_keys_never_contain_a_colon() {
        // `og:image:height` became the ambiguous key `og-image:height`.
        let mut meta = BTreeMap::new();
        meta.insert("og_image:height".to_string(), "3838".to_string());
        let yaml = metadata_to_yaml_frontmatter(&meta);
        assert!(yaml.contains("og-image-height:"), "got: {}", yaml);
        assert!(parse_frontmatter(&yaml).contains_key(serde_yaml::Value::from("og-image-height")));
    }

    #[test]
    fn frontmatter_survives_quotes_backslashes_and_newlines() {
        let mut meta = BTreeMap::new();
        meta.insert("desc".to_string(), "He said \"hi\"\nthen left\\went home".to_string());
        let parsed = parse_frontmatter(&metadata_to_yaml_frontmatter(&meta));
        assert_eq!(
            parsed.get(serde_yaml::Value::from("desc")).and_then(|v| v.as_str()),
            Some("He said \"hi\"\nthen left\\went home")
        );
    }

    #[test]
    fn plain_values_stay_unquoted() {
        let mut meta = BTreeMap::new();
        meta.insert("language".to_string(), "en".to_string());
        let yaml = metadata_to_yaml_frontmatter(&meta);
        assert!(yaml.contains("language: en\n"), "should not over-quote: {}", yaml);
    }

    #[test]
    fn title_entities_are_decoded_not_printed_literally() {
        // Regression: `inner_html()` left character references encoded, so a
        // page titled `A > B & C` produced a literal `A &gt; B &amp; C` heading.
        let html = "<html><head><title>Tips: A &gt; B &amp; C &quot;now&quot;</title></head><body><p>x</p></body></html>";
        let md = html_to_markdown_with_options(html, false, false).unwrap();
        assert!(md.contains(r#"# Tips: A > B & C "now""#), "got: {}", md);
        assert!(!md.contains("&gt;"), "entities leaked: {}", md);

        let meta = extract_html_metadata(html).unwrap();
        assert_eq!(meta.get("title").unwrap(), r#"Tips: A > B & C "now""#);
    }

    #[test]
    fn multiline_titles_are_collapsed_to_one_line() {
        // A heading must stay a single line, or everything after the first
        // newline stops being a heading.
        let html = "<html><head><title>Line one\n  and line two</title></head><body></body></html>";
        let md = html_to_markdown_with_options(html, false, false).unwrap();
        assert!(md.starts_with("# Line one and line two\n"), "got: {:?}", md);
    }

    #[test]
    fn decode_text_bytes_does_not_sniff_meta_charset() {
        // A `charset=` string inside source code must not change the decoding.
        let source = b"const HEADER = 'text/html; charset=windows-1252';\nlet x = 'caf\xc3\xa9';";
        assert!(decode_text_bytes(source, None).contains("café"));
        // The HTML variant does honour it, which is why the two differ.
        assert!(!decode_html_bytes(source, None).contains("café"));
    }

    #[test]
    fn decode_ignores_a_bogus_charset_label() {
        // An unknown label must not blank the page; UTF-8 still applies.
        assert_eq!(decode_html_bytes("café".as_bytes(), Some("not-a-charset")), "café");
    }

    // ---- resolve_relative_urls --------------------------------------------

    #[test]
    fn resolves_relative_href_and_src() {
        let html = r#"<a href="/about">A</a><img src="img/logo.png"><a href="../up">U</a>"#;
        let out = resolve_relative_urls(html, "https://example.com/docs/page.html");
        assert!(out.contains(r#"href="https://example.com/about""#), "{}", out);
        assert!(out.contains(r#"src="https://example.com/docs/img/logo.png""#), "{}", out);
        assert!(out.contains(r#"href="https://example.com/up""#), "{}", out);
    }

    #[test]
    fn leaves_absolute_and_non_fetchable_urls_alone() {
        let html = concat!(
            r#"<a href="https://other.example/x">x</a>"#,
            r#"<a href="mailto:a@b.c">m</a>"#,
            r##"<a href="#section">f</a>"##,
            r#"<a href="javascript:void(0)">j</a>"#,
            r#"<img src="data:image/png;base64,AAAA">"#,
        );
        assert_eq!(resolve_relative_urls(html, "https://example.com/"), html);
    }

    #[test]
    fn protocol_relative_urls_inherit_the_scheme() {
        let out = resolve_relative_urls(r#"<img src="//cdn.example/a.png">"#, "https://example.com/");
        assert!(out.contains(r#"src="https://cdn.example/a.png""#), "{}", out);
    }

    #[test]
    fn document_base_href_wins_over_the_transport_base() {
        let html = r#"<head><base href="https://cdn.example/assets/"></head><img src="a.png">"#;
        let out = resolve_relative_urls(html, "https://example.com/page.html");
        assert!(out.contains(r#"src="https://cdn.example/assets/a.png""#), "{}", out);
    }

    #[test]
    fn srcset_candidates_are_each_resolved() {
        let html = r#"<img srcset="a.png 1x, b.png 2x" src="a.png">"#;
        let out = resolve_relative_urls(html, "https://example.com/i/");
        assert!(out.contains("https://example.com/i/a.png 1x"), "{}", out);
        assert!(out.contains("https://example.com/i/b.png 2x"), "{}", out);
    }

    #[test]
    fn rewriting_preserves_other_attributes_and_quoting() {
        let html = r#"<a class='c' href='/x' data-id=7 title="a > b">t</a>"#;
        let out = resolve_relative_urls(html, "https://example.com/");
        assert!(out.contains("class='c'"), "{}", out);
        assert!(out.contains("data-id=7"), "{}", out);
        assert!(out.contains(r#"title="a > b""#), "unquoted '>' split the tag: {}", out);
        assert!(out.contains("href='https://example.com/x'"), "{}", out);
    }

    #[test]
    fn text_and_comments_are_not_rewritten() {
        let html = r#"<p>See href="/x" in the docs</p><!-- <a href="/y">c</a> -->"#;
        assert_eq!(resolve_relative_urls(html, "https://example.com/"), html);
    }

    #[test]
    fn unparseable_base_leaves_the_document_untouched() {
        let html = r#"<a href="/x">x</a>"#;
        assert_eq!(resolve_relative_urls(html, "not a url"), html);
    }

    #[test]
    fn relative_path_containing_a_colon_is_still_relative() {
        let out = resolve_relative_urls(r#"<a href="a/b:c">x</a>"#, "https://example.com/d/");
        assert!(out.contains("https://example.com/d/a/b:c"), "{}", out);
    }
}
