//! The encoding of a text file, and its conversion to UTF-8, which DuckDB reads.

use std::{
    fs::File,
    io::{BufWriter, Read, Write},
    path::Path,
};

use data2dash_protocol::files::{FileErrorCode, TextEncoding};
use encoding_rs::{CoderResult, Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1258};
use icu_normalizer::ComposingNormalizerBorrowed;

use crate::{error::Result, limits::MAX_LINE_BYTES};

const CHUNK_BYTES: usize = 64 * 1024;

/// From the byte order mark, else UTF-8 when the whole file is valid UTF-8, else UTF-16 when
/// every other byte of the start is zero, else Windows-1258.
pub fn detect(path: &Path) -> Result<TextEncoding> {
    let mut file = File::open(path)?;
    let mut buffer = vec![0; CHUNK_BYTES];
    let mut length = fill(&mut file, &mut buffer)?;
    let start = &buffer[..length];
    if let Some((encoding, _)) = Encoding::for_bom(start) {
        return Ok(if encoding == UTF_16LE {
            TextEncoding::Utf16Le
        } else if encoding == UTF_16BE {
            TextEncoding::Utf16Be
        } else {
            TextEncoding::Utf8
        });
    }
    if let Some(encoding) = utf16_without_mark(start) {
        return Ok(encoding);
    }
    // The bytes of a character that the end of the file left unfinished.
    let unfinished = loop {
        let valid = match std::str::from_utf8(&buffer[..length]) {
            Ok(_) => length,
            // A character that the end of the chunk cuts in two.
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            Err(_) => return Ok(TextEncoding::Windows1258),
        };
        buffer.copy_within(valid..length, 0);
        let carried = length - valid;
        let read = fill(&mut file, &mut buffer[carried..])?;
        if read == 0 {
            break carried;
        }
        length = carried + read;
    };
    Ok(if unfinished == 0 {
        TextEncoding::Utf8
    } else {
        TextEncoding::Windows1258
    })
}

fn utf16_without_mark(start: &[u8]) -> Option<TextEncoding> {
    let pairs = start.len() / 2;
    if pairs == 0 {
        return None;
    }
    let zeros = |offset: usize| {
        let (start, _) = start.as_chunks::<2>();
        let count = start.iter().filter(|pair| pair[offset] == 0).count();
        count * 10 > pairs * 3
    };
    match (zeros(0), zeros(1)) {
        (false, true) => Some(TextEncoding::Utf16Le),
        (true, false) => Some(TextEncoding::Utf16Be),
        _ => None,
    }
}

fn fill(file: &mut File, buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut length = 0;
    while length < buffer.len() {
        match file.read(&mut buffer[length..])? {
            0 => break,
            read => length += read,
        }
    }
    Ok(length)
}

/// Writes the file as UTF-8. Text from Windows-1258 is composed, because that encoding writes a
/// Vietnamese tone mark as a character of its own.
pub fn to_utf8(input: &Path, output: &Path, encoding: TextEncoding) -> Result<()> {
    let compose = encoding == TextEncoding::Windows1258;
    let mut decoder = match encoding {
        TextEncoding::Utf8 => UTF_8,
        TextEncoding::Utf16Le => UTF_16LE,
        TextEncoding::Utf16Be => UTF_16BE,
        TextEncoding::Windows1258 => WINDOWS_1258,
    }
    .new_decoder_with_bom_removal();
    let normalizer = ComposingNormalizerBorrowed::new_nfc();
    let mut file = File::open(input)?;
    let mut out = BufWriter::new(File::create(output)?);
    let mut buffer = vec![0; CHUNK_BYTES];
    let mut text = String::with_capacity(4 * CHUNK_BYTES);
    loop {
        let length = fill(&mut file, &mut buffer)?;
        let last = length < buffer.len();
        let mut source = &buffer[..length];
        loop {
            let (result, read, had_errors) = decoder.decode_to_string(source, &mut text, last);
            if had_errors {
                return Err(FileErrorCode::EncodingInvalid.into());
            }
            source = &source[read..];
            match result {
                CoderResult::InputEmpty => break,
                CoderResult::OutputFull => text.reserve(CHUNK_BYTES),
            }
        }
        // Whole lines only, so that a tone mark is never cut off its letter.
        let end = match text.rfind(['\n', '\r']) {
            _ if last || text.len() > MAX_LINE_BYTES => text.len(),
            Some(position) => position + 1,
            None => 0,
        };
        if compose {
            out.write_all(normalizer.normalize(&text[..end]).as_bytes())?;
        } else {
            out.write_all(&text.as_bytes()[..end])?;
        }
        text.drain(..end);
        if last {
            break;
        }
    }
    out.flush()?;
    Ok(())
}
