//! Safari `.webarchive` parsing.
//!
//! A webarchive is an Apple property list holding a `MainResource` (the page)
//! plus `WebSubresources` (images, CSS, scripts) and `WebSubframeArchives`
//! (nested archives, one per frame). Resource bodies are raw bytes in whatever
//! encoding the site served, named by `TextEncodingName` — so the HTML is not
//! necessarily UTF-8 and must not be decoded as if it were.

use anyhow::{anyhow, Result};
use plist::Value as PlistValue;

use crate::html_converter::decode_html_bytes;
use crate::mhtml_parser::ArchiveResource;

/// Represents a resource in a webarchive
#[derive(Debug, Clone)]
pub struct WebarchiveResource {
    pub url: String,
    pub mime_type: String,
    pub data: Vec<u8>,
    /// IANA charset name recorded by Safari, when the resource is text.
    pub text_encoding: Option<String>,
}

/// Represents a parsed webarchive structure
#[derive(Debug)]
pub struct Webarchive {
    pub main_resource: WebarchiveResource,
    pub sub_resources: Vec<WebarchiveResource>,
}

/// A webarchive reduced to what the Markdown pipeline needs: the decoded page,
/// the address it was saved from, and an inventory of everything stored beside
/// it. Mirrors [`crate::mhtml_parser::MhtmlDocument`].
#[derive(Debug)]
pub struct WebarchiveDocument {
    pub html: String,
    pub base_url: Option<String>,
    pub resources: Vec<ArchiveResource>,
}

/// Parse a .webarchive file (Safari web archive format)
pub fn parse_webarchive(content: &[u8]) -> Result<Webarchive> {
    let dict = parse_root(content)?;
    let main_resource = extract_main_resource(&dict)?;
    let sub_resources = extract_sub_resources(&dict).unwrap_or_default();

    Ok(Webarchive {
        main_resource,
        sub_resources,
    })
}

fn parse_root(content: &[u8]) -> Result<plist::Dictionary> {
    let plist: PlistValue = plist::from_bytes(content)
        .map_err(|e| anyhow!("Failed to parse webarchive plist: {}", e))?;

    plist
        .into_dictionary()
        .ok_or_else(|| anyhow!("Invalid webarchive format: root is not a dictionary"))
}

/// Parse a webarchive into its decoded page plus a resource inventory.
///
/// Unlike [`parse_webarchive`] this does not copy sub-resource payloads: only
/// their metadata is kept, so a large archive is not held in memory twice.
pub fn parse_webarchive_document(content: &[u8]) -> Result<WebarchiveDocument> {
    let dict = parse_root(content)?;
    let main = extract_main_resource(&dict)?;

    let html = decode_html_bytes(&main.data, main.text_encoding.as_deref());
    let base_url = (!main.url.is_empty()).then(|| main.url.clone());

    let mut resources = Vec::new();
    collect_resource_metadata(&dict, &mut resources);

    Ok(WebarchiveDocument { html, base_url, resources })
}

/// Walk `WebSubresources` and recurse through `WebSubframeArchives` so a
/// framed page reports its frames instead of silently dropping them.
fn collect_resource_metadata(dict: &plist::Dictionary, out: &mut Vec<ArchiveResource>) {
    for key in ["WebSubresources", "Resources"] {
        let Some(array) = lookup(dict, &[key]).and_then(|v| v.as_array()) else { continue };
        for item in array {
            let Some(res) = item.as_dictionary() else { continue };
            out.push(ArchiveResource {
                url: lookup_string(res, URL_KEYS).unwrap_or_else(|| "(unnamed)".to_string()),
                mime_type: lookup_string(res, MIME_KEYS)
                    .unwrap_or_else(|| "application/octet-stream".to_string()),
                size: resource_data_len(res),
            });
        }
    }

    if let Some(frames) = lookup(dict, &["WebSubframeArchives"]).and_then(|v| v.as_array()) {
        for frame in frames {
            let Some(frame) = frame.as_dictionary() else { continue };
            if let Ok(main) = extract_main_resource(frame) {
                out.push(ArchiveResource {
                    url: main.url,
                    mime_type: main.mime_type,
                    size: main.data.len(),
                });
            }
            collect_resource_metadata(frame, out);
        }
    }
}

/// Size of a resource body without cloning it.
fn resource_data_len(dict: &plist::Dictionary) -> usize {
    lookup(dict, DATA_KEYS)
        .map(|value| match value {
            PlistValue::Data(bytes) => bytes.len(),
            PlistValue::String(text) => text.len(),
            _ => 0,
        })
        .unwrap_or(0)
}

const DATA_KEYS: &[&str] = &["WebResourceData", "Data"];
const URL_KEYS: &[&str] = &["WebResourceURL", "URL"];
const MIME_KEYS: &[&str] = &["WebResourceMIMEType", "MIMEType"];
const ENCODING_KEYS: &[&str] = &["WebResourceTextEncodingName", "TextEncodingName"];

fn lookup_string(dict: &plist::Dictionary, keys: &[&str]) -> Option<String> {
    lookup(dict, keys).and_then(|v| v.as_string()).map(str::to_string)
}

/// The charset the resource was served with. Some writers record it inside a
/// `WebResourceResponse` sub-dictionary rather than on the resource itself.
fn resource_encoding(dict: &plist::Dictionary) -> Option<String> {
    lookup_string(dict, ENCODING_KEYS).or_else(|| {
        lookup(dict, &["WebResourceResponse"])
            .and_then(|v| v.as_dictionary())
            .and_then(|response| lookup_string(response, ENCODING_KEYS))
    })
}

/// Extract the main HTML resource from the webarchive
fn extract_main_resource(dict: &plist::Dictionary) -> Result<WebarchiveResource> {
    let main_res = lookup(dict, &["WebMainResource", "MainResource"])
        .ok_or_else(|| anyhow!("Webarchive missing WebMainResource"))?
        .as_dictionary()
        .ok_or_else(|| anyhow!("WebMainResource is not a dictionary"))?;

    let data_value = lookup(main_res, DATA_KEYS)
        .ok_or_else(|| anyhow!("WebMainResource missing WebResourceData field"))?;

    Ok(WebarchiveResource {
        url: lookup_string(main_res, URL_KEYS).unwrap_or_default(),
        mime_type: lookup_string(main_res, MIME_KEYS).unwrap_or_else(|| "text/html".to_string()),
        data: extract_bytes(data_value)?,
        text_encoding: resource_encoding(main_res),
    })
}

/// Extract sub-resources (images, CSS, scripts, etc.) from the webarchive
fn extract_sub_resources(dict: &plist::Dictionary) -> Result<Vec<WebarchiveResource>> {
    let mut resources = Vec::new();

    for key in ["WebSubresources", "Resources"] {
        let Some(array) = lookup(dict, &[key]).and_then(|v| v.as_array()) else { continue };
        for item in array {
            if let Some(res_dict) = item.as_dictionary() {
                // Continue on error to be resilient to one bad resource.
                if let Ok(resource) = extract_resource_item(res_dict) {
                    resources.push(resource);
                }
            }
        }
    }

    Ok(resources)
}

/// Extract a single resource item
fn extract_resource_item(dict: &plist::Dictionary) -> Result<WebarchiveResource> {
    let url = lookup_string(dict, URL_KEYS)
        .ok_or_else(|| anyhow!("Missing or invalid string field: WebResourceURL"))?;

    let data = match lookup(dict, DATA_KEYS) {
        Some(value) => extract_bytes(value)?,
        None => Vec::new(),
    };

    Ok(WebarchiveResource {
        url,
        mime_type: lookup_string(dict, MIME_KEYS)
            .unwrap_or_else(|| "application/octet-stream".to_string()),
        data,
        text_encoding: resource_encoding(dict),
    })
}

/// Look a key up under any of its known spellings.
///
/// Safari writes `WebMainResource` / `WebResourceData` /
/// `WebResourceTextEncodingName`; other writers (and older archives) use the
/// bare `MainResource` / `Data` / `textEncodingName`, with inconsistent
/// capitalisation. Exact matches are tried first, then a case-insensitive
/// scan, so every spelling in the wild resolves.
fn lookup<'a>(dict: &'a plist::Dictionary, keys: &[&str]) -> Option<&'a PlistValue> {
    for key in keys {
        if let Some(value) = dict.get(key) {
            return Some(value);
        }
    }
    keys.iter().find_map(|key| {
        dict.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v)
    })
}


/// Extract bytes from plist value
fn extract_bytes(value: &PlistValue) -> Result<Vec<u8>> {
    if let Some(bytes) = value.as_data() {
        Ok(bytes.to_vec())
    } else if let Some(string) = value.as_string() {
        // Some webarchives might store data as UTF-8 string
        Ok(string.as_bytes().to_vec())
    } else {
        Err(anyhow!("Data field is neither bytes nor string"))
    }
}

/// Extract HTML content from a webarchive
///
/// This is the main function to use for converting webarchive to HTML text
pub fn extract_html_from_webarchive(content: &[u8]) -> Result<String> {
    Ok(parse_webarchive_document(content)?.html)
}

/// Truncate for display without splitting a UTF-8 character.
fn truncate_display(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let head: String = text.chars().take(max_chars).collect();
    format!("{}...", head)
}

/// Get information about webarchive resources
pub fn get_webarchive_info(content: &[u8]) -> Result<String> {
    let webarchive = parse_webarchive(content)?;

    let mut info = String::new();
    info.push_str("# Webarchive Information\n\n");
    info.push_str("## Main Resource\n\n");
    info.push_str(&format!("- **URL:** {}\n", webarchive.main_resource.url));
    info.push_str(&format!("- **MIME Type:** {}\n", webarchive.main_resource.mime_type));
    if let Some(encoding) = &webarchive.main_resource.text_encoding {
        info.push_str(&format!("- **Text Encoding:** {}\n", encoding));
    }
    info.push_str(&format!("- **Size:** {} bytes\n\n", webarchive.main_resource.data.len()));

    if !webarchive.sub_resources.is_empty() {
        info.push_str(&format!("## Sub-Resources ({} total)\n\n", webarchive.sub_resources.len()));
        info.push_str("| URL | MIME Type | Size |\n");
        info.push_str("|---|---|---|\n");

        for resource in &webarchive.sub_resources {
            info.push_str(&format!(
                "| `{}` | {} | {} |\n",
                truncate_display(&resource.url, 47),
                resource.mime_type,
                resource.data.len()
            ));
        }
    } else {
        info.push_str("No sub-resources found\n");
    }

    Ok(info)
}

/// Render an archive's resource inventory as a Markdown table, shared by the
/// MHTML and webarchive conversion paths.
pub fn format_resource_manifest(resources: &[ArchiveResource]) -> String {
    if resources.is_empty() {
        return String::new();
    }

    let mut out = format!("## Archived Resources ({})\n\n", resources.len());
    out.push_str("| URL | Type | Size |\n|---|---|---|\n");
    for resource in resources {
        out.push_str(&format!(
            "| `{}` | {} | {} bytes |\n",
            truncate_display(&resource.url, 80),
            resource.mime_type,
            resource.size
        ));
    }
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal XML webarchive plist around the given main resource.
    fn archive_plist(main: &str, extra: &str) -> Vec<u8> {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <plist version=\"1.0\"><dict>\
             <key>WebMainResource</key><dict>{}</dict>{}\
             </dict></plist>",
            main, extra
        )
        .into_bytes()
    }

    #[test]
    fn test_extract_string_success() {
        let mut dict = plist::Dictionary::new();
        dict.insert("key".to_string(), PlistValue::String("value".to_string()));

        assert_eq!(lookup_string(&dict, &["key"]).unwrap(), "value");
    }

    #[test]
    fn test_extract_string_missing() {
        let dict = plist::Dictionary::new();
        assert!(lookup_string(&dict, &["missing"]).is_none());
    }

    #[test]
    fn lookup_falls_back_to_a_case_insensitive_match() {
        // Archives in the wild spell this key `textEncodingName`.
        let mut dict = plist::Dictionary::new();
        dict.insert("textEncodingName".into(), PlistValue::String("UTF-8".into()));
        assert_eq!(
            lookup_string(&dict, &["TextEncodingName"]).as_deref(),
            Some("UTF-8")
        );
    }

    #[test]
    fn test_extract_bytes_from_data() {
        let mut dict = plist::Dictionary::new();
        let data = vec![1, 2, 3, 4, 5];
        dict.insert("Data".to_string(), PlistValue::Data(data.clone()));

        assert_eq!(extract_bytes(dict.get("Data").unwrap()).unwrap(), data);
    }

    #[test]
    fn test_extract_bytes_from_string() {
        let mut dict = plist::Dictionary::new();
        let text = "hello world";
        dict.insert("Data".to_string(), PlistValue::String(text.to_string()));

        let extracted = extract_bytes(dict.get("Data").unwrap()).unwrap();
        assert_eq!(extracted, text.as_bytes());
    }

    #[test]
    fn text_encoding_name_is_honoured() {
        // "café" in windows-1252; decoding it as UTF-8 would fail outright.
        let body = plist::Value::Data(vec![b'<', b'p', b'>', 0xE9, b'<', b'/', b'p', b'>']);
        let mut main = plist::Dictionary::new();
        main.insert("WebResourceURL".into(), "https://example.com/".into());
        main.insert("WebResourceMIMEType".into(), "text/html".into());
        main.insert("WebResourceTextEncodingName".into(), "windows-1252".into());
        main.insert("WebResourceData".into(), body);

        let mut root = plist::Dictionary::new();
        root.insert("WebMainResource".into(), plist::Value::Dictionary(main));

        let mut buf = Vec::new();
        plist::to_writer_xml(&mut buf, &plist::Value::Dictionary(root)).unwrap();

        let doc = parse_webarchive_document(&buf).unwrap();
        assert_eq!(doc.html, "<p>é</p>");
        assert_eq!(doc.base_url.as_deref(), Some("https://example.com/"));
    }

    #[test]
    fn non_utf8_body_without_an_encoding_name_still_decodes() {
        // Regression: this used to fail hard via String::from_utf8.
        let main = "<key>URL</key><string>https://example.com/</string>\
                    <key>Data</key><data>PHA+6TwvcD4=</data>";
        let doc = parse_webarchive_document(&archive_plist(main, "")).unwrap();
        assert!(doc.html.contains("<p>"), "got: {}", doc.html);
    }

    #[test]
    fn info_does_not_panic_on_a_multibyte_url() {
        // Regression: the old `&url[..47]` byte slice panicked whenever byte 47
        // landed inside a multi-byte character.
        let long_url = format!("https://example.com/{}", "é".repeat(40));
        let main = "<key>URL</key><string>https://example.com/</string>\
                    <key>Data</key><data>PGh0bWw+PC9odG1sPg==</data>";
        let extra = format!(
            "<key>WebSubresources</key><array><dict>\
             <key>WebResourceURL</key><string>{}</string>\
             <key>WebResourceMIMEType</key><string>image/png</string>\
             <key>WebResourceData</key><data>AAA=</data>\
             </dict></array>",
            long_url
        );
        let info = get_webarchive_info(&archive_plist(main, &extra)).unwrap();
        assert!(info.contains("image/png"), "got: {}", info);
    }

    #[test]
    fn truncate_display_respects_char_boundaries() {
        let text = "é".repeat(60);
        let truncated = truncate_display(&text, 47);
        assert_eq!(truncated.chars().count(), 50); // 47 chars + "..."
        assert_eq!(truncate_display("short", 47), "short");
    }

    #[test]
    fn subframe_archives_are_inventoried() {
        let main = "<key>URL</key><string>https://example.com/</string>\
                    <key>Data</key><data>PGh0bWw+PC9odG1sPg==</data>";
        let extra = "<key>WebSubframeArchives</key><array><dict>\
                     <key>WebMainResource</key><dict>\
                     <key>WebResourceURL</key><string>https://example.com/frame</string>\
                     <key>WebResourceMIMEType</key><string>text/html</string>\
                     <key>WebResourceData</key><data>PGI+PC9iPg==</data>\
                     </dict></dict></array>";
        let doc = parse_webarchive_document(&archive_plist(main, extra)).unwrap();
        assert!(
            doc.resources.iter().any(|r| r.url.ends_with("/frame")),
            "frames should be listed: {:?}",
            doc.resources
        );
    }

    #[test]
    fn missing_main_resource_is_a_clear_error() {
        let bytes = b"<?xml version=\"1.0\"?><plist version=\"1.0\"><dict></dict></plist>";
        let err = parse_webarchive_document(bytes).unwrap_err();
        assert!(err.to_string().contains("WebMainResource"), "got: {}", err);
    }

    #[test]
    fn manifest_is_empty_when_there_are_no_resources() {
        assert!(format_resource_manifest(&[]).is_empty());
        let one = [ArchiveResource {
            url: "https://example.com/a.png".into(),
            mime_type: "image/png".into(),
            size: 12,
        }];
        let table = format_resource_manifest(&one);
        assert!(table.contains("Archived Resources (1)"));
        assert!(table.contains("image/png"));
    }
}
