//! Text extraction from legacy binary Word files (`.doc`, Word 97 and later).
//!
//! A `.doc` is an OLE compound file. Its `WordDocument` stream holds the text
//! in pieces, some one byte per character (Windows-1252) and some UTF-16; the
//! piece table in the `0Table`/`1Table` stream says where each piece is and
//! how it is encoded. Only text is recovered, not headings or other styling.
//! Layout: [MS-DOC], "Retrieving Text".

use anyhow::{anyhow, Result};
use std::io::Read;
use std::path::Path;

const FLAG_ENCRYPTED: u16 = 0x0100;
const FLAG_TABLE_1: u16 = 0x0200;

pub fn extract_text(path: &Path) -> Result<String> {
    let mut file = cfb::open(path)?;
    let mut read = |name: &str| -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        file.open_stream(name)?.read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let document = read("/WordDocument")?;
    let flags = u16_at(&document, 0x0A)?;
    if flags & FLAG_ENCRYPTED != 0 {
        return Err(anyhow!("the document is password-protected"));
    }
    let table = read(if flags & FLAG_TABLE_1 != 0 { "/1Table" } else { "/0Table" })?;
    Ok(format_text(&raw_text(&document, &table)?))
}

fn slice(bytes: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    at.checked_add(len)
        .and_then(|end| bytes.get(at..end))
        .ok_or_else(|| anyhow!("truncated Word document"))
}

fn u16_at(bytes: &[u8], at: usize) -> Result<u16> {
    let b = slice(bytes, at, 2)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(bytes: &[u8], at: usize) -> Result<usize> {
    let b = slice(bytes, at, 4)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

/// The body and footnote text, control characters included.
fn raw_text(document: &[u8], table: &[u8]) -> Result<String> {
    if u16_at(document, 0)? != 0xA5EC {
        return Err(anyhow!("not a Word 97 or later document"));
    }
    // Headers, comments and text boxes follow the body and footnotes.
    let wanted = u32_at(document, 0x4C)?.saturating_add(u32_at(document, 0x50)?);
    let clx = slice(table, u32_at(document, 0x1A2)?, u32_at(document, 0x1A6)?)?;

    // Skip formatting blocks (type 1) to reach the piece table (type 2).
    let mut at = 0;
    while slice(clx, at, 1)?[0] == 1 {
        at += 3 + u16_at(clx, at + 1)? as usize;
    }
    if clx[at] != 2 {
        return Err(anyhow!("no piece table"));
    }
    let plc = slice(clx, at + 5, u32_at(clx, at + 1)?)?;
    let pieces = plc.len().saturating_sub(4) / 12;

    let mut text = String::new();
    for i in 0..pieces {
        let start = u32_at(plc, i * 4)?;
        let end = u32_at(plc, (i + 1) * 4)?.min(wanted);
        if end <= start {
            continue;
        }
        let count = end - start;
        let position = u32_at(plc, (pieces + 1) * 4 + i * 8 + 2)?;
        if position & 0x4000_0000 != 0 {
            let bytes = slice(document, (position & 0x3FFF_FFFF) / 2, count)?;
            text.push_str(&encoding_rs::WINDOWS_1252.decode_without_bom_handling(bytes).0);
        } else {
            let bytes = slice(document, position & 0x3FFF_FFFF, count.saturating_mul(2))?;
            text.push_str(&encoding_rs::UTF_16LE.decode_without_bom_handling(bytes).0);
        }
    }
    Ok(text)
}

/// Turn Word's control characters into Markdown paragraphs.
fn format_text(raw: &str) -> String {
    let mut paragraphs: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut cells: Vec<String> = Vec::new();
    // One entry per open field; true while inside its hidden instruction.
    let mut fields: Vec<bool> = Vec::new();

    for c in raw.chars() {
        match c {
            '\u{13}' => fields.push(true),
            '\u{14}' => {
                if let Some(hidden) = fields.last_mut() {
                    *hidden = false;
                }
            }
            '\u{15}' => {
                fields.pop();
            }
            _ if fields.contains(&true) => {}
            // End of a table cell; a further one marks the end of the row.
            '\u{07}' => {
                let cell = collapse(&std::mem::take(&mut current));
                if cell.is_empty() && !cells.is_empty() {
                    paragraphs.push(std::mem::take(&mut cells).join(" | "));
                } else {
                    cells.push(cell);
                }
            }
            '\r' | '\u{0C}' => {
                // A paragraph break inside a cell does not end the cell.
                if cells.is_empty() {
                    paragraphs.push(collapse(&std::mem::take(&mut current)));
                } else {
                    current.push(' ');
                }
            }
            '\u{0B}' | '\t' => current.push(' '),
            '\u{1E}' => current.push('-'),
            c if c.is_control() => {}
            c => current.push(c),
        }
    }
    if !cells.is_empty() {
        paragraphs.push(cells.join(" | "));
    }
    paragraphs.push(collapse(&current));
    paragraphs.retain(|p| !p.is_empty());
    paragraphs.join("\n\n")
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A document with one Windows-1252 piece and one UTF-16 piece.
    fn two_piece_document() -> (Vec<u8>, Vec<u8>) {
        let narrow = b"Caf\xE9 menu\r";
        let wide: Vec<u8> = "Цена\r".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let (n, w) = (narrow.len() as u32, 5u32);

        let mut document = vec![0u8; 0x200];
        document[0..2].copy_from_slice(&0xA5ECu16.to_le_bytes());
        document[0x4C..0x50].copy_from_slice(&(n + w).to_le_bytes());
        document.extend_from_slice(narrow);
        document.push(0);
        let wide_at = document.len() as u32;
        document.extend_from_slice(&wide);

        let mut plc = Vec::new();
        for cp in [0, n, n + w] {
            plc.extend_from_slice(&cp.to_le_bytes());
        }
        for position in [(0x200 * 2) | 0x4000_0000, wide_at] {
            plc.extend_from_slice(&[0, 0]);
            plc.extend_from_slice(&position.to_le_bytes());
            plc.extend_from_slice(&[0, 0]);
        }
        // A formatting block first, to be skipped.
        let mut table = vec![1, 2, 0, 9, 9, 2];
        table.extend_from_slice(&(plc.len() as u32).to_le_bytes());
        table.extend_from_slice(&plc);
        document[0x1A6..0x1AA].copy_from_slice(&(table.len() as u32).to_le_bytes());
        (document, table)
    }

    #[test]
    fn both_piece_encodings_are_decoded() {
        let (document, table) = two_piece_document();
        assert_eq!(format_text(&raw_text(&document, &table).unwrap()), "Café menu\n\nЦена");
    }

    #[test]
    fn damaged_documents_are_errors_not_panics() {
        let (document, table) = two_piece_document();
        for len in 0..document.len() {
            let _ = raw_text(&document[..len], &table);
        }
        for len in 0..table.len() {
            assert!(raw_text(&document, &table[..len]).is_err());
        }
    }

    #[test]
    fn control_characters_become_structure() {
        let raw = "See \u{13} HYPERLINK \"x\" \u{14}the site\u{15}.\rA\u{07}B\u{07}\u{07}1\u{07}2\u{07}\u{07}End\r";
        assert_eq!(format_text(raw), "See the site.\n\nA | B\n\n1 | 2\n\nEnd");
    }
}
