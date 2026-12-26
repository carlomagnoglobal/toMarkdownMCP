//! Text extraction from MOBI/AZW books.
//!
//! The `mobi` crate parses the headers, but its `content_as_string*` methods
//! leave out the last text record (its record ranges end one short), decode
//! each record separately so characters spanning two records are lost, and keep
//! the index bytes that follow the text in a record. This reads the records
//! directly for the two usual compression schemes.

use anyhow::{anyhow, Result};
use mobi::headers::{Compression, Encryption, TextEncoding};
use mobi::Mobi;

pub fn extract_html(file: &[u8]) -> Result<String> {
    let mut book = Mobi::new(file.to_vec())?;
    if !matches!(book.encryption(), Encryption::No) {
        return Err(anyhow!("the book is DRM-protected"));
    }
    let count = book.metadata.palmdoc.record_count as usize;
    if matches!(book.compression(), Compression::Huff) {
        // The end of the crate's range is short by one, so ask for one more.
        let end = book.metadata.mobi.first_content_record as usize + count + 1;
        book.metadata.mobi.first_non_book_index = end as u32;
        return Ok(book.content_as_string_lossy());
    }

    let raw = book.raw_records();
    let records = raw.records();
    // The crate blanks the header record's content, so read it from the file.
    let header = records.first().and_then(|r| file.get(r.record.offset as usize..));
    let flags = header.map_or(0, trailing_data_flags);
    let mut bytes = Vec::new();
    for record in records.iter().skip(1).take(count) {
        let text = strip_trailing_data(record.content, flags);
        match book.compression() {
            Compression::No => bytes.extend_from_slice(text),
            _ => bytes.extend(decompress_palmdoc(text)),
        }
    }
    Ok(match book.text_encoding() {
        TextEncoding::CP1252 => encoding_rs::WINDOWS_1252.decode_without_bom_handling(&bytes).0.into_owned(),
        _ => String::from_utf8_lossy(&bytes).into_owned(),
    })
}

/// Which kinds of extra data follow the text in each record. Only present in
/// headers long enough to hold the field.
fn trailing_data_flags(header: &[u8]) -> u16 {
    let length = header.get(20..24).map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    match header.get(0xF2..0xF4) {
        Some(b) if length >= 0xE4 => u16::from_be_bytes([b[0], b[1]]),
        _ => 0,
    }
}

fn strip_trailing_data(record: &[u8], flags: u16) -> &[u8] {
    let mut end = record.len();
    // Each entry ends with its own size, seven bits per byte, read backwards.
    for _ in 0..(flags >> 1).count_ones() {
        let mut size = 0usize;
        for (i, b) in record[..end].iter().rev().take(4).enumerate() {
            size |= ((b & 0x7F) as usize) << (7 * i);
            if b & 0x80 != 0 {
                break;
            }
        }
        end = end.saturating_sub(size);
    }
    if flags & 1 != 0 && end > 0 {
        end = end.saturating_sub((record[end - 1] & 3) as usize + 1);
    }
    &record[..end]
}

fn decompress_palmdoc(data: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(4096);
    let mut i = 0;
    while let Some(&b) = data.get(i) {
        i += 1;
        match b {
            0x00 | 0x09..=0x7F => out.push(b),
            0x01..=0x08 => {
                let end = (i + b as usize).min(data.len());
                out.extend_from_slice(&data[i..end]);
                i = end;
            }
            0x80..=0xBF => {
                let Some(&next) = data.get(i) else { break };
                i += 1;
                let pair = u16::from_be_bytes([b, next]) & 0x3FFF;
                let (distance, length) = ((pair >> 3) as usize, (pair & 7) as usize + 3);
                if distance == 0 || distance > out.len() {
                    continue;
                }
                // Byte by byte: the copy may overlap what it is writing.
                for _ in 0..length {
                    out.push(out[out.len() - distance]);
                }
            }
            0xC0..=0xFF => out.extend_from_slice(&[b' ', b ^ 0x80]),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palmdoc_literals_spaces_and_overlapping_copies() {
        // "ab", then copy 4 bytes from distance 2, then space+"c", then 2 raw bytes.
        let data = [b'a', b'b', 0x80, (2 << 3) | 1, 0x80 ^ b'c', 0x02, 0xC3, 0xA9];
        assert_eq!(decompress_palmdoc(&data), "ababab cé".as_bytes());
        // Truncated or impossible references must not panic.
        assert_eq!(decompress_palmdoc(&[0x80]), b"");
        assert_eq!(decompress_palmdoc(&[0xBF, 0xFF, b'x']), b"x");
    }

    #[test]
    fn trailing_data_is_removed() {
        // Text, one multibyte-overlap byte, then a three-byte index entry.
        assert_eq!(strip_trailing_data(&[b'h', b'i', 0x00, 1, 2, 0x83], 0b11), b"hi");
        assert_eq!(strip_trailing_data(b"hi", 0), b"hi");
        assert_eq!(strip_trailing_data(&[0xFF], 0b11), b"");
    }
}
