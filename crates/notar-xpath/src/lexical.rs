//! The white space handling and lexical grammars of the types whose values are text or octets.

use std::fmt;
use std::net::Ipv6Addr;

use notar_xml::{is_name_char, is_name_start};

use crate::atomic::SPACE;

/// The `replace` white space facet: each white space character is a space.
pub(crate) fn replace(text: &str) -> String {
    text.replace(SPACE, " ")
}

/// The `collapse` white space facet: the words of `text` joined by single spaces.
pub(crate) fn collapse(text: &str) -> String {
    let words: Vec<&str> = text.split(SPACE).filter(|w| !w.is_empty()).collect();
    words.join(" ")
}

/// `[a-zA-Z]{1,8}(-[a-zA-Z0-9]{1,8})*`.
pub(crate) fn is_language(text: &str) -> bool {
    let mut subtags = text.split('-');
    let fits = |tag: &str, allowed: fn(&u8) -> bool| {
        (1..=8).contains(&tag.len()) && tag.bytes().all(|b| allowed(&b))
    };
    subtags
        .next()
        .is_some_and(|primary| fits(primary, u8::is_ascii_alphabetic))
        && subtags.all(|subtag| fits(subtag, u8::is_ascii_alphanumeric))
}

/// A `Name` of XML.
pub(crate) fn is_name(text: &str) -> bool {
    text.starts_with(is_name_start) && text.chars().all(is_name_char)
}

/// A `Name` without a colon.
pub(crate) fn is_ncname(text: &str) -> bool {
    is_name(text) && !text.contains(':')
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// The octets of a `base64Binary` form, white space ignored. `None` where the form is not
/// quanta of four, padded with `=` in the last one only, with zero bits under the padding.
pub(crate) fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut digits: Vec<u8> = text
        .bytes()
        .filter(|b| !SPACE.contains(&char::from(*b)))
        .collect();
    if !digits.len().is_multiple_of(4) {
        return None;
    }
    let padding = digits.iter().rev().take(2).take_while(|b| **b == b'=');
    digits.truncate(digits.len() - padding.count());
    let mut octets = Vec::with_capacity(digits.len() / 4 * 3 + 2);
    let (mut bits, mut held) = (0_u32, 0);
    for digit in digits {
        let sextet = match digit {
            b'A'..=b'Z' => digit - b'A',
            b'a'..=b'z' => digit - b'a' + 26,
            b'0'..=b'9' => digit - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(sextet);
        held += 6;
        if held >= 8 {
            held -= 8;
            let [.., octet] = (bits >> held).to_be_bytes();
            octets.push(octet);
            bits &= (1 << held) - 1;
        }
    }
    (bits == 0).then_some(octets)
}

/// The canonical `base64Binary` form: padded, without white space.
pub(crate) fn write_base64(octets: &[u8], f: &mut impl fmt::Write) -> fmt::Result {
    for chunk in octets.chunks(3) {
        let mut word = [0; 4];
        word[1..=chunk.len()].copy_from_slice(chunk);
        let word = u32::from_be_bytes(word);
        for position in 0..4 {
            let sextet = word >> (18 - 6 * position) & 63;
            f.write_char(if position <= chunk.len() {
                char::from(BASE64[sextet as usize])
            } else {
                '='
            })?;
        }
    }
    Ok(())
}

/// The characters RFC 2396 reserves, with the brackets RFC 2732 adds.
const RESERVED: &str = ";/?:@&=+$,[]";

/// Whether `text` is a URI reference of RFC 2396 as amended by RFC 2732, a character that is not
/// ASCII or is one of space, DEL and ``<>"{}|\^` `` standing for its `%HH` escape. An empty
/// authority with nothing after it (`//`, `http://`) is refused, as the JDK validator does.
pub(crate) fn is_uri_reference(text: &str) -> bool {
    if text.strip_suffix("//").is_some_and(|before| {
        before.is_empty()
            || before
                .strip_suffix(':')
                .is_some_and(|scheme| !scheme.contains([':', '/', '?', '#']))
    }) {
        return false;
    }
    let (reference, fragment) = text.split_once('#').unwrap_or((text, ""));
    if !is_uri_text(fragment, RESERVED) {
        return false;
    }
    // A colon ahead of any `/` and `?` ends a scheme.
    let hierarchical = match reference.find([':', '/', '?']) {
        Some(at) if reference[at..].starts_with(':') => {
            let (scheme, rest) = (&reference[..at], &reference[at + 1..]);
            let is_scheme = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
            if !is_scheme || rest.is_empty() {
                return false;
            }
            if !rest.starts_with('/') {
                return is_uri_text(rest, RESERVED);
            }
            rest
        }
        _ => reference,
    };
    let (path, query) = hierarchical.split_once('?').unwrap_or((hierarchical, ""));
    let path = match path.strip_prefix("//") {
        Some(net) => {
            let (authority, path) = net.split_at(net.find('/').unwrap_or(net.len()));
            if !is_authority(authority) {
                return false;
            }
            path
        }
        None => path,
    };
    is_uri_text(path, ";/:@&=+$,") && is_uri_text(query, RESERVED)
}

/// A registry name, which every server written without brackets also is, or an IPv6 server.
fn is_authority(authority: &str) -> bool {
    let (user, host) = match authority.split_once('@') {
        Some((user, host)) if host.starts_with('[') => (user, host),
        _ => ("", authority),
    };
    let Some(literal) = host.strip_prefix('[') else {
        return is_uri_text(authority, ";:@&=+$,");
    };
    literal.split_once(']').is_some_and(|(address, port)| {
        is_uri_text(user, ";:&=+$,")
            && address.parse::<Ipv6Addr>().is_ok()
            && (port.is_empty()
                || port
                    .strip_prefix(':')
                    .is_some_and(|digits| digits.bytes().all(|b| b.is_ascii_digit())))
    })
}

/// Whether every character of `text` is unreserved, escaped or one of `reserved`.
fn is_uri_text(text: &str, reserved: &str) -> bool {
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        let allowed = if c == '%' {
            let digits = chars.by_ref().take(2);
            digits.filter(char::is_ascii_hexdigit).count() == 2
        } else {
            c.is_ascii_alphanumeric()
                || !c.is_ascii()
                || "-_.!~*'()".contains(c)
                || " <>\"{}|\\^`\u{7f}".contains(c)
                || reserved.contains(c)
        };
        if !allowed {
            return false;
        }
    }
    true
}
