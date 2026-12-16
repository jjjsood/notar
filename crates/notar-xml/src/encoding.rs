//! Decoding of the input bytes into the text the tokenizer reads.

use crate::parse::end_position;
use crate::{Error, Limit, Position};
use std::borrow::Cow;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Encoding {
    Utf8,
    Utf16Be,
    Utf16Le,
    UsAscii,
    Latin1,
    Latin9,
    Windows1252,
}

/// What the first bytes show: a UTF-16 byte order, or `Utf8` for any ASCII-compatible input.
#[derive(Clone, Copy)]
pub(crate) struct Sniffed {
    pub(crate) encoding: Encoding,
    bom: bool,
}

/// Detects the byte-order mark or the UTF-16 form of `<?`; returns the bytes after the mark.
/// UTF-32, UCS-4 and EBCDIC are recognized by their first four bytes and refused.
pub(crate) fn sniff(bytes: &[u8]) -> Result<(Sniffed, &[u8]), Error> {
    use Encoding::{Utf8, Utf16Be, Utf16Le};
    let refused = match bytes {
        [0, 0, 0xFE, 0xFF, ..] | [0xFF, 0xFE, 0, 0, ..] => Some("UTF-32"),
        // The first two are the byte-order marks of the unusual UCS-4 orders.
        [0, 0, 0xFF, 0xFE, ..]
        | [0xFE, 0xFF, 0, 0, ..]
        | [0, 0, 0, b'<', ..]
        | [b'<', 0, 0, 0, ..]
        | [0, 0, b'<', 0, ..]
        | [0, b'<', 0, 0, ..] => Some("UCS-4"),
        [0x4C, 0x6F, 0xA7, 0x94, ..] => Some("EBCDIC"),
        _ => None,
    };
    if let Some(name) = refused {
        return Err(Error::WellFormedness {
            position: Position { line: 1, column: 1 },
            message: format!("unsupported encoding {name}"),
        });
    }
    let (encoding, mark) = match bytes {
        [0xEF, 0xBB, 0xBF, ..] => (Utf8, 3),
        [0xFE, 0xFF, ..] => (Utf16Be, 2),
        [0xFF, 0xFE, ..] => (Utf16Le, 2),
        [0, b'<', 0, b'?', ..] => (Utf16Be, 0),
        [b'<', 0, b'?', 0, ..] => (Utf16Le, 0),
        _ => (Utf8, 0),
    };
    let bom = mark > 0;
    Ok((Sniffed { encoding, bom }, &bytes[mark..]))
}

/// The accepted names with their IANA aliases, and `ASCII`.
const NAMES: &[(&str, Encoding)] = &[
    ("UTF-8", Encoding::Utf8),
    ("UTF-16", Encoding::Utf16Be),
    ("UTF-16BE", Encoding::Utf16Be),
    ("UTF-16LE", Encoding::Utf16Le),
    ("US-ASCII", Encoding::UsAscii),
    ("ASCII", Encoding::UsAscii),
    ("us", Encoding::UsAscii),
    ("ANSI_X3.4-1968", Encoding::UsAscii),
    ("ANSI_X3.4-1986", Encoding::UsAscii),
    ("ISO_646.irv:1991", Encoding::UsAscii),
    ("ISO646-US", Encoding::UsAscii),
    ("iso-ir-6", Encoding::UsAscii),
    ("IBM367", Encoding::UsAscii),
    ("cp367", Encoding::UsAscii),
    ("csASCII", Encoding::UsAscii),
    ("ISO-8859-1", Encoding::Latin1),
    ("ISO_8859-1", Encoding::Latin1),
    ("ISO_8859-1:1987", Encoding::Latin1),
    ("iso-ir-100", Encoding::Latin1),
    ("latin1", Encoding::Latin1),
    ("l1", Encoding::Latin1),
    ("IBM819", Encoding::Latin1),
    ("CP819", Encoding::Latin1),
    ("csISOLatin1", Encoding::Latin1),
    // The two below list the names the reference parser accepts, not the registry's.
    ("ISO-8859-15", Encoding::Latin9),
    ("ISO_8859-15", Encoding::Latin9),
    ("ISO8859-15", Encoding::Latin9),
    ("ISO8859_15", Encoding::Latin9),
    ("Latin-9", Encoding::Latin9),
    ("latin9", Encoding::Latin9),
    ("l9", Encoding::Latin9),
    ("IBM923", Encoding::Latin9),
    ("cp923", Encoding::Latin9),
    ("csISO885915", Encoding::Latin9),
    ("windows-1252", Encoding::Windows1252),
    ("cp1252", Encoding::Windows1252),
    ("cp5348", Encoding::Windows1252),
];

/// The bytes 0x80 to 0x9F of windows-1252. The five it leaves undefined are U+FFFD, as the
/// reference parser reads them.
const WINDOWS_1252: [char; 32] = [
    '€', '\u{FFFD}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{FFFD}', 'Ž',
    '\u{FFFD}', '\u{FFFD}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{FFFD}',
    'ž', 'Ÿ',
];

/// The character of one byte in ISO-8859-1 or an encoding that differs from it in a few places.
fn single_byte(encoding: Encoding, byte: u8) -> char {
    match (encoding, byte) {
        (Encoding::Windows1252, 0x80..=0x9F) => WINDOWS_1252[usize::from(byte - 0x80)],
        (Encoding::Latin9, 0xA4) => '€',
        (Encoding::Latin9, 0xA6) => 'Š',
        (Encoding::Latin9, 0xA8) => 'š',
        (Encoding::Latin9, 0xB4) => 'Ž',
        (Encoding::Latin9, 0xB8) => 'ž',
        (Encoding::Latin9, 0xBC) => 'Œ',
        (Encoding::Latin9, 0xBD) => 'œ',
        (Encoding::Latin9, 0xBE) => 'Ÿ',
        _ => char::from(byte),
    }
}

/// The encoding to decode with, given what was sniffed and the name the XML declaration gives.
/// A name must agree with the first bytes; UTF-16 without a byte-order mark needs one.
pub(crate) fn resolve(sniffed: Sniffed, declared: Option<&str>) -> Result<Encoding, String> {
    let utf16 = sniffed.encoding != Encoding::Utf8;
    let Some(name) = declared else {
        if utf16 && !sniffed.bom {
            return Err("UTF-16 without a byte-order mark needs an encoding declaration".into());
        }
        return Ok(sniffed.encoding);
    };
    let Some(&(_, mut named)) = NAMES
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(name))
    else {
        return Err(format!("unsupported encoding `{name}`"));
    };
    // `UTF-16` names either byte order.
    if utf16 && name.eq_ignore_ascii_case("UTF-16") {
        named = sniffed.encoding;
    }
    let agrees = match named {
        Encoding::Utf8 => !utf16,
        Encoding::UsAscii | Encoding::Latin1 | Encoding::Latin9 | Encoding::Windows1252 => {
            !utf16 && !sniffed.bom
        }
        Encoding::Utf16Be | Encoding::Utf16Le => named == sniffed.encoding,
    };
    if !agrees {
        return Err(format!(
            "encoding `{name}` contradicts the first bytes of the input"
        ));
    }
    Ok(named)
}

pub(crate) fn too_large(maximum: u32) -> Error {
    Error::Limit {
        limit: Limit::InputBytes,
        maximum,
        position: None,
    }
}

/// Decodes `bytes`; an invalid sequence is located at the end of the text before it.
/// Text longer than `maximum` bytes of UTF-8 is refused before it is allocated.
pub(crate) fn decode(
    bytes: &[u8],
    encoding: Encoding,
    maximum: u32,
) -> Result<Cow<'_, str>, Error> {
    let buffer = |length: usize| {
        if length > maximum as usize {
            return Err(too_large(maximum));
        }
        Ok(String::with_capacity(length))
    };
    let invalid = |before: &str, message: &str| Error::WellFormedness {
        position: end_position(before),
        message: message.into(),
    };
    match encoding {
        Encoding::Utf8 => std::str::from_utf8(bytes).map(Cow::Borrowed).map_err(|_| {
            let valid = bytes.utf8_chunks().next().map_or("", |chunk| chunk.valid());
            invalid(valid, "invalid UTF-8")
        }),
        Encoding::UsAscii => {
            let length = bytes.iter().take_while(|byte| byte.is_ascii()).count();
            let text = std::str::from_utf8(&bytes[..length]).expect("ASCII bytes are UTF-8");
            if length < bytes.len() {
                return Err(invalid(text, "byte above 0x7F in US-ASCII"));
            }
            Ok(Cow::Borrowed(text))
        }
        Encoding::Latin1 | Encoding::Latin9 | Encoding::Windows1252 => {
            let chars = || bytes.iter().map(|&byte| single_byte(encoding, byte));
            let mut text = buffer(chars().map(char::len_utf8).sum())?;
            text.extend(chars());
            Ok(Cow::Owned(text))
        }
        Encoding::Utf16Be | Encoding::Utf16Le => {
            let (pairs, odd) = bytes.as_chunks::<2>();
            let units = pairs.iter().map(|&pair| {
                if encoding == Encoding::Utf16Be {
                    u16::from_be_bytes(pair)
                } else {
                    u16::from_le_bytes(pair)
                }
            });
            let chars = || char::decode_utf16(units.clone()).map_while(Result::ok);
            let mut text = buffer(chars().map(char::len_utf8).sum())?;
            text.extend(chars());
            if text.encode_utf16().count() < pairs.len() {
                return Err(invalid(&text, "invalid UTF-16: unpaired surrogate"));
            }
            if !odd.is_empty() {
                return Err(invalid(&text, "invalid UTF-16: odd number of bytes"));
            }
            Ok(Cow::Owned(text))
        }
    }
}
