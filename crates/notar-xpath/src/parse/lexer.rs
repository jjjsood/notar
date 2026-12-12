//! Splits expression text into the terminals of XPath 3.1. Whether a `*` or a name is an operator
//! depends on the parser's position, not on the token.

use notar_xml::{is_name_char, is_name_start};

use crate::Span;

#[derive(Debug)]
pub(super) enum Tok<'a> {
    /// An NCName or a QName.
    Name {
        prefix: Option<&'a str>,
        local: &'a str,
    },
    UriName {
        uri: &'a str,
        local: &'a str,
    },
    /// `prefix:*`
    AnyInPrefix(&'a str),
    /// `Q{uri}*`
    AnyInUri(&'a str),
    /// `*:local`
    AnyNamespace(&'a str),
    Integer,
    Decimal,
    Double,
    String(String),
    Symbol(&'a str),
    /// Text that starts no terminal; the message says what was expected.
    Bad(&'static str),
    End,
}

#[derive(Debug)]
pub(super) struct Token<'a> {
    pub tok: Tok<'a>,
    pub span: Span,
}

/// Longer symbols come before their prefixes.
const SYMBOLS: &[&str] = &[
    "!=", "||", "<<", "<=", ">>", ">=", "=>", "//", "::", ":=", "..", "!", "#", "$", "(", ")", "*",
    "+", ",", "-", ".", "/", ":", "<", "=", ">", "?", "@", "[", "]", "{", "|", "}",
];

/// The tokens of `text`, the last one [`Tok::End`] or [`Tok::Bad`]. With `to_brace`, the first
/// `}` that closes no `{` is a [`Tok::End`] at its position, and nothing after it is read.
pub(super) fn tokenize(text: &str, to_brace: bool) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut at = 0;
    let mut open = 0_usize;
    loop {
        let (mut tok, start, mut end) = match skip_ignorable(text, at) {
            Ok(start) => {
                let (tok, length) = scan(&text[start..]);
                (tok, start, start + length)
            }
            Err(comment) => (Tok::Bad("expected `:)`"), comment, text.len()),
        };
        if to_brace {
            match tok {
                Tok::Symbol("{") => open += 1,
                Tok::Symbol("}") if open == 0 => (tok, end) = (Tok::End, start),
                Tok::Symbol("}") => open -= 1,
                _ => {}
            }
        }
        let last = matches!(tok, Tok::End | Tok::Bad(_));
        tokens.push(Token {
            tok,
            span: Span { start, end },
        });
        if last {
            return tokens;
        }
        at = end;
    }
}

/// The offset of the next terminal, past whitespace and nested comments; `Err` holds the start of
/// an unterminated comment.
fn skip_ignorable(text: &str, mut at: usize) -> Result<usize, usize> {
    let bytes = text.as_bytes();
    let mut open = 0_usize;
    let mut comment = 0;
    while at < bytes.len() {
        match (bytes[at], bytes.get(at + 1)) {
            (b'(', Some(b':')) => {
                if open == 0 {
                    comment = at;
                }
                open += 1;
                at += 2;
            }
            (b':', Some(b')')) if open > 0 => {
                open -= 1;
                at += 2;
            }
            (b' ' | b'\t' | b'\r' | b'\n', _) => at += 1,
            _ if open > 0 => at += 1,
            _ => break,
        }
    }
    if open > 0 { Err(comment) } else { Ok(at) }
}

/// The length of the NCName `text` starts with, 0 if none.
fn ncname(text: &str) -> usize {
    if !text.starts_with(|c| c != ':' && is_name_start(c)) {
        return 0;
    }
    text.find(|c| c == ':' || !is_name_char(c))
        .unwrap_or(text.len())
}

fn digits(text: &str) -> usize {
    text.find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len())
}

/// The terminal `text` starts with and its length.
fn scan(text: &str) -> (Tok<'_>, usize) {
    let Some(first) = text.chars().next() else {
        return (Tok::End, 0);
    };
    if first.is_ascii_digit() || (first == '.' && digits(&text[1..]) > 0) {
        return number(text);
    }
    if first == '"' || first == '\'' {
        return string(text, first);
    }
    if text.starts_with("Q{") {
        return uri_qualified(text);
    }
    let length = ncname(text);
    if length > 0 {
        let name = &text[..length];
        let rest = &text[length..];
        if let Some(after) = rest.strip_prefix(':') {
            if after.starts_with('*') {
                return (Tok::AnyInPrefix(name), length + 2);
            }
            let local = ncname(after);
            if local > 0 {
                let tok = Tok::Name {
                    prefix: Some(name),
                    local: &after[..local],
                };
                return (tok, length + 1 + local);
            }
        }
        let tok = Tok::Name {
            prefix: None,
            local: name,
        };
        return (tok, length);
    }
    if let Some(after) = text.strip_prefix("*:") {
        let local = ncname(after);
        if local > 0 {
            return (Tok::AnyNamespace(&after[..local]), 2 + local);
        }
    }
    match SYMBOLS.iter().find(|symbol| text.starts_with(**symbol)) {
        Some(symbol) => (Tok::Symbol(&text[..symbol.len()]), symbol.len()),
        None => (Tok::Bad("expected a token"), first.len_utf8()),
    }
}

fn number(text: &str) -> (Tok<'_>, usize) {
    let mut length = digits(text);
    let mut tok = Tok::Integer;
    if text[length..].starts_with('.') {
        length += 1 + digits(&text[length + 1..]);
        tok = Tok::Decimal;
    }
    if let Some(exponent) = text[length..].strip_prefix(['e', 'E']) {
        let sign = usize::from(exponent.starts_with(['+', '-']));
        let count = digits(&exponent[sign..]);
        if count > 0 {
            length += 1 + sign + count;
            tok = Tok::Double;
        }
    }
    let following = ncname(&text[length..]);
    if following > 0 {
        let bad = Tok::Bad("expected a separator between a number and a name");
        return (bad, length + following);
    }
    (tok, length)
}

fn string(text: &str, quote: char) -> (Tok<'_>, usize) {
    let mut value = String::new();
    let mut at = 1;
    while let Some(found) = text[at..].find(quote) {
        value.push_str(&text[at..at + found]);
        at += found + 1;
        if !text[at..].starts_with(quote) {
            return (Tok::String(value), at);
        }
        value.push(quote);
        at += 1;
    }
    (Tok::Bad("expected a closing quote"), text.len())
}

fn uri_qualified(text: &str) -> (Tok<'_>, usize) {
    let Some(close) = text[2..].find(['{', '}']).map(|found| found + 2) else {
        return (Tok::Bad("expected `}`"), text.len());
    };
    if text.as_bytes()[close] == b'{' {
        return (Tok::Bad("expected `}`"), close + 1);
    }
    let uri = &text[2..close];
    let after = &text[close + 1..];
    if after.starts_with('*') {
        return (Tok::AnyInUri(uri), close + 2);
    }
    let local = ncname(after);
    if local == 0 {
        let bad = Tok::Bad("expected a local name or `*` after the braced namespace name");
        return (bad, close + 1);
    }
    let tok = Tok::UriName {
        uri,
        local: &after[..local],
    };
    (tok, close + 1 + local)
}
