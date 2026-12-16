use crate::encoding::{self, Encoding, Sniffed};
use crate::tree::{Builder, XML_NAMESPACE};
use crate::{Document, Error, Limit, Options, Position};
use std::collections::BTreeSet;

const XMLNS_NAMESPACE: &str = "http://www.w3.org/2000/xmlns/";

/// Parses an XML 1.0 document in UTF-8, UTF-16 (either byte order), US-ASCII, ISO-8859-1,
/// ISO-8859-15 or windows-1252.
///
/// The byte-order mark and XML declaration select the encoding. Names resolve by Namespaces in
/// XML 1.0; namespace names are not checked as URIs. A document type declaration yields
/// [`Error::Doctype`], input over a limit of `options` [`Error::Limit`], any other encoding (named
/// in the message) or input not (namespace-)well-formed [`Error::WellFormedness`].
pub fn parse(input: &[u8], options: &Options) -> Result<Document, Error> {
    read(input, options, false)
}

/// Parses a resource bundled with the application, such as a schema; never an input document.
///
/// As [`parse`], except that a document type declaration without an external identifier is
/// skipped: nothing in it is declared or applied. An external identifier, a parameter-entity
/// reference or a second declaration yields [`Error::WellFormedness`].
pub fn parse_resource(input: &[u8], options: &Options) -> Result<Document, Error> {
    read(input, options, true)
}

fn read(input: &[u8], options: &Options, resource: bool) -> Result<Document, Error> {
    // Node indices, text offsets, lines and columns are `u32`; each stays within the length
    // of the decoded text plus one.
    let maximum = options.max_input_bytes.min(u32::MAX - 1);
    if input.len() > maximum as usize {
        return Err(encoding::too_large(maximum));
    }
    let (sniffed, bytes) = encoding::sniff(input)?;
    let encoding = match ascii_declaration(bytes) {
        Some(text) if sniffed.encoding == Encoding::Utf8 => {
            Parser::new(text, options, resource, sniffed).declaration()?
        }
        _ => sniffed.encoding,
    };
    let text = encoding::decode(bytes, encoding, maximum)?;
    Parser::new(&text, options, resource, sniffed).document()
}

fn starts_with_declaration(text: &str) -> bool {
    text.strip_prefix("<?xml")
        .is_some_and(|rest| rest.starts_with(is_space))
}

/// The XML declaration of an ASCII-compatible input, readable before the encoding is known.
fn ascii_declaration(bytes: &[u8]) -> Option<&str> {
    if !bytes.starts_with(b"<?xml") {
        return None;
    }
    let end = bytes.windows(2).position(|pair| pair == b"?>")? + 2;
    let text = std::str::from_utf8(&bytes[..end]).ok()?;
    (text.is_ascii() && starts_with_declaration(text)).then_some(text)
}

/// The position after the last character of `text`.
pub(crate) fn end_position(text: &str) -> Position {
    let mut cursor = Cursor::new(text);
    while cursor.next().is_some() {}
    cursor.position
}

struct Cursor<'a> {
    rest: &'a str,
    /// Of the next unread character.
    position: Position,
}

impl<'a> Cursor<'a> {
    fn new(rest: &'a str) -> Self {
        Self {
            rest,
            position: Position { line: 1, column: 1 },
        }
    }

    /// The next character, line ends normalized to `\n`.
    fn peek(&self) -> Option<char> {
        self.rest
            .chars()
            .next()
            .map(|c| if c == '\r' { '\n' } else { c })
    }

    fn next(&mut self) -> Option<char> {
        let mut chars = self.rest.chars();
        let mut c = chars.next()?;
        self.rest = chars.as_str();
        if c == '\r' {
            self.rest = self.rest.strip_prefix('\n').unwrap_or(self.rest);
            c = '\n';
        }
        if c == '\n' {
            self.position.line += 1;
            self.position.column = 1;
        } else {
            self.position.column += c.len_utf16() as u32;
        }
        Some(c)
    }

    fn at(&self, literal: &str) -> bool {
        self.rest.starts_with(literal)
    }

    /// Consumes `literal`, which holds no `\r`, if it comes next.
    fn eat(&mut self, literal: &str) -> bool {
        let found = self.at(literal);
        if found {
            literal.chars().for_each(|_| {
                self.next();
            });
        }
        found
    }

    fn skip_space(&mut self) -> bool {
        let mut skipped = false;
        while self.peek().is_some_and(is_space) {
            self.next();
            skipped = true;
        }
        skipped
    }
}

/// The `Char` production; a `char` is never a surrogate.
pub fn is_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | ' '..='\u{FFFD}' | '\u{10000}'..)
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

/// Whether `c` matches the XML 1.0 `NameStartChar` production, which includes `:`.
pub fn is_name_start(c: char) -> bool {
    matches!(c,
        ':' | 'A'..='Z' | '_' | 'a'..='z' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}'
        | '\u{F8}'..='\u{2FF}' | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}'
        | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}'
        | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}'
        | '\u{10000}'..='\u{EFFFF}')
}

/// Whether `c` matches the XML 1.0 `NameChar` production, which includes `:`.
pub fn is_name_char(c: char) -> bool {
    is_name_start(c)
        || matches!(c, '-' | '.' | '0'..='9' | '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
}

/// The prefix an attribute of this name declares, empty for the default namespace.
fn declared_prefix(attribute: &str) -> Option<&str> {
    match attribute.strip_prefix("xmlns")? {
        "" => Some(""),
        rest => rest.strip_prefix(':'),
    }
}

struct Parser<'a> {
    cursor: Cursor<'a>,
    builder: Builder,
    /// Names of the open elements, innermost last.
    open: Vec<&'a str>,
    /// Whether a document type declaration is skipped rather than refused.
    resource: bool,
    sniffed: Sniffed,
    max_depth: u32,
    max_attributes: u32,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str, options: &Options, resource: bool, sniffed: Sniffed) -> Self {
        Self {
            cursor: Cursor::new(text),
            builder: Builder::new(options.max_nodes),
            open: Vec::new(),
            resource,
            sniffed,
            max_depth: options.max_depth,
            max_attributes: options.max_attributes,
        }
    }

    fn document(mut self) -> Result<Document, Error> {
        if starts_with_declaration(self.cursor.rest) {
            self.declaration()?;
        } else {
            self.encoding(None)?;
        }
        let mut seen_root = false;
        let mut seen_doctype = false;
        loop {
            let inside = !self.open.is_empty();
            if !inside {
                self.cursor.skip_space();
            }
            let at = self.cursor.position;
            if self.cursor.eat("<!--") {
                self.comment(at)?;
            } else if self.cursor.eat("<?") {
                self.processing_instruction(at)?;
            } else if inside && self.cursor.eat("<![CDATA[") {
                let data = self.until("]]>")?;
                self.builder.text(&data, at)?;
            } else if !inside && !seen_root && self.cursor.at("<!DOCTYPE") {
                if !self.resource {
                    return Err(Error::Doctype { position: at });
                }
                if seen_doctype {
                    return Err(self.error("second document type declaration"));
                }
                seen_doctype = true;
                self.skip_doctype()?;
            } else if self.cursor.at("<!") {
                return Err(self.error(
                    "`<!` starts only a comment, or a CDATA section inside the root element",
                ));
            } else if self.cursor.at("</") {
                if !inside {
                    return Err(self.error("end tag without an open element"));
                }
                self.end_tag()?;
            } else if self.cursor.at("<") {
                if !inside && seen_root {
                    return Err(self.error("second root element"));
                }
                seen_root = true;
                self.start_tag(at)?;
            } else if self.cursor.peek().is_none() {
                return match self.open.last() {
                    Some(name) => Err(self.error(format!(
                        "unexpected end of input, element `{name}` is not closed"
                    ))),
                    None if seen_root => Ok(self.builder.finish()),
                    None => Err(self.error("no root element")),
                };
            } else if !inside {
                return Err(self.error("text outside the root element"));
            } else if self.cursor.eat("&") {
                let c = self.reference()?;
                self.builder.text(c.encode_utf8(&mut [0; 4]), at)?;
            } else {
                self.char_data(at)?;
            }
        }
    }

    fn error(&self, message: impl Into<String>) -> Error {
        Error::WellFormedness {
            position: self.cursor.position,
            message: message.into(),
        }
    }

    fn expected(&self, what: &str) -> Error {
        match self.cursor.peek() {
            Some(_) => self.error(format!("expected {what}")),
            None => self.error(format!("unexpected end of input, expected {what}")),
        }
    }

    fn expect(&mut self, literal: &str) -> Result<(), Error> {
        if self.cursor.eat(literal) {
            Ok(())
        } else {
            Err(self.expected(&format!("`{literal}`")))
        }
    }

    /// Consumes one character of free text; `wanted` names what is missing at the end of input.
    fn char(&mut self, wanted: &str) -> Result<char, Error> {
        match self.cursor.peek() {
            Some(c) if !is_char(c) => {
                Err(self.error(format!("illegal character U+{:04X}", u32::from(c))))
            }
            Some(c) => {
                self.cursor.next();
                Ok(c)
            }
            None => Err(self.expected(wanted)),
        }
    }

    fn until(&mut self, end: &str) -> Result<String, Error> {
        let mut data = String::new();
        while !self.cursor.eat(end) {
            data.push(self.char(&format!("`{end}`"))?);
        }
        Ok(data)
    }

    fn name(&mut self) -> Result<&'a str, Error> {
        let start = self.cursor.rest;
        if !self.cursor.peek().is_some_and(is_name_start) {
            return Err(self.expected("a name"));
        }
        while self.cursor.peek().is_some_and(is_name_char) {
            self.cursor.next();
        }
        Ok(&start[..start.len() - self.cursor.rest.len()])
    }

    /// `= "value"` of the XML declaration and of attributes, up to the opening quote.
    fn equals_quote(&mut self) -> Result<char, Error> {
        self.cursor.skip_space();
        self.expect("=")?;
        self.cursor.skip_space();
        match self.cursor.peek() {
            Some(quote @ ('"' | '\'')) => {
                self.cursor.next();
                Ok(quote)
            }
            _ => Err(self.expected("a quoted value")),
        }
    }

    fn declaration_value(&mut self) -> Result<String, Error> {
        let quote = self.equals_quote()?;
        self.until(quote.encode_utf8(&mut [0; 4]))
    }

    fn encoding(&self, declared: Option<&str>) -> Result<Encoding, Error> {
        encoding::resolve(self.sniffed, declared).map_err(|message| self.error(message))
    }

    /// Consumes the XML declaration and returns the encoding of the input.
    fn declaration(&mut self) -> Result<Encoding, Error> {
        self.expect("<?xml")?;
        self.cursor.skip_space();
        self.expect("version")?;
        let version = self.declaration_value()?;
        let minor = version.strip_prefix("1.").unwrap_or_default();
        if minor.is_empty() || !minor.bytes().all(|b| b.is_ascii_digit()) {
            return Err(self.error(format!(
                "XML version `{version}` is not `1.` followed by digits"
            )));
        }
        let mut spaced = self.cursor.skip_space();
        let mut declared = None;
        if spaced && self.cursor.eat("encoding") {
            declared = Some(self.declaration_value()?);
        }
        let encoding = self.encoding(declared.as_deref())?;
        if declared.is_some() {
            spaced = self.cursor.skip_space();
        }
        if spaced && self.cursor.eat("standalone") {
            let standalone = self.declaration_value()?;
            if !matches!(standalone.as_str(), "yes" | "no") {
                return Err(self.error(format!("standalone is `{standalone}`, not `yes` or `no`")));
            }
            self.cursor.skip_space();
        }
        self.expect("?>")?;
        Ok(encoding)
    }

    /// Consumes a document type declaration without an external identifier, keeping nothing.
    fn skip_doctype(&mut self) -> Result<(), Error> {
        self.expect("<!DOCTYPE")?;
        if !self.cursor.skip_space() {
            return Err(self.expected("whitespace"));
        }
        self.name()?;
        self.cursor.skip_space();
        if self.cursor.at("SYSTEM") || self.cursor.at("PUBLIC") {
            return Err(self.error("external identifier in a document type declaration"));
        }
        if self.cursor.eat("[") {
            loop {
                self.cursor.skip_space();
                if self.cursor.eat("]") {
                    break;
                }
                if self.cursor.eat("<!--") {
                    self.until("-->")?;
                } else if self.cursor.eat("<?") {
                    self.until("?>")?;
                } else if self.cursor.eat("<!") {
                    self.skip_markup_declaration()?;
                } else {
                    if self.cursor.eat("%") {
                        self.refuse_parameter_reference()?;
                    }
                    return Err(self.expected("a markup declaration or `]`"));
                }
            }
            self.cursor.skip_space();
        }
        self.expect(">")
    }

    /// Consumes the rest of a markup declaration; a `>` in a quoted literal does not end it.
    fn skip_markup_declaration(&mut self) -> Result<(), Error> {
        loop {
            match self.char("`>`")? {
                '>' => return Ok(()),
                quote @ ('"' | '\'') => {
                    self.until(quote.encode_utf8(&mut [0; 4]))?;
                }
                '%' => self.refuse_parameter_reference()?,
                _ => {}
            }
        }
    }

    /// After a `%`: a name makes it a parameter-entity reference.
    fn refuse_parameter_reference(&mut self) -> Result<(), Error> {
        if !self.cursor.peek().is_some_and(is_name_start) {
            return Ok(());
        }
        let name = self.name()?;
        Err(self.error(format!("parameter-entity reference `%{name}`")))
    }

    fn comment(&mut self, at: Position) -> Result<(), Error> {
        let mut data = String::new();
        while !self.cursor.at("--") {
            data.push(self.char("`-->`")?);
        }
        if !self.cursor.eat("-->") {
            return Err(self.error("`--` in a comment"));
        }
        self.builder.comment(&data, at)
    }

    fn processing_instruction(&mut self, at: Position) -> Result<(), Error> {
        let target = self.name()?;
        if target.eq_ignore_ascii_case("xml") {
            return Err(self.error(format!(
                "processing instruction target `{target}` is reserved"
            )));
        }
        if target.contains(':') {
            return Err(self.error(format!("colon in processing instruction target `{target}`")));
        }
        let data = if self.cursor.skip_space() {
            self.until("?>")?
        } else {
            self.expect("?>")?;
            String::new()
        };
        self.builder.processing_instruction(target, &data, at)
    }

    fn start_tag(&mut self, at: Position) -> Result<(), Error> {
        if self.open.len() >= self.max_depth as usize {
            return Err(Error::Limit {
                limit: Limit::Depth,
                maximum: self.max_depth,
                position: Some(at),
            });
        }
        self.expect("<")?;
        let name = self.qualified_name()?;
        if name.starts_with("xmlns:") {
            return Err(self.error(format!("element `{name}` has the prefix `xmlns`")));
        }
        let mut attributes: Vec<(&str, String, Position)> = Vec::new();
        let mut written = BTreeSet::new();
        let empty = loop {
            let spaced = self.cursor.skip_space();
            if self.cursor.eat("/>") {
                break true;
            }
            if self.cursor.eat(">") {
                break false;
            }
            if !spaced {
                return Err(self.expected("whitespace, `>` or `/>`"));
            }
            let at = self.cursor.position;
            if attributes.len() == self.max_attributes as usize {
                return Err(Error::Limit {
                    limit: Limit::Attributes,
                    maximum: self.max_attributes,
                    position: Some(at),
                });
            }
            let attribute = self.qualified_name()?;
            if !written.insert(attribute) {
                return Err(self.error(format!("duplicate attribute `{attribute}`")));
            }
            let value = self.attribute_value()?;
            if let Some(prefix) = declared_prefix(attribute) {
                self.check_declaration(attribute, prefix, &value)?;
            }
            attributes.push((attribute, value, at));
        };
        // Names resolve only now: a declaration binds the whole tag, wherever it stands in it.
        let declarations: Vec<_> = attributes
            .iter()
            .filter_map(|(name, value, at)| Some((declared_prefix(name)?, value.as_str(), *at)))
            .collect();
        let prefix = name.split_once(':').map_or("", |(prefix, _)| prefix);
        let namespace = match declarations
            .iter()
            .find(|declaration| declaration.0 == prefix)
        {
            Some(&(_, name, _)) => (!name.is_empty()).then(|| self.builder.namespace(name)),
            None => self.builder.lookup(prefix),
        };
        if namespace.is_none() && !prefix.is_empty() {
            return Err(self.error(format!("undeclared prefix `{prefix}` in `{name}`")));
        }
        self.builder
            .start_element(name, namespace, &declarations, at)?;
        self.builder.start_tag_ends(self.cursor.position);
        // Expanded names of the prefixed attributes; unprefixed ones differ as written.
        let mut expanded = BTreeSet::new();
        for (attribute, value, at) in &attributes {
            if declared_prefix(attribute).is_some() {
                continue;
            }
            let mut namespace = None;
            if let Some((prefix, local)) = attribute.split_once(':') {
                let Some(bound) = self.builder.lookup(prefix) else {
                    return Err(
                        self.error(format!("undeclared prefix `{prefix}` in `{attribute}`"))
                    );
                };
                if !expanded.insert((bound, local)) {
                    return Err(self.error(format!(
                        "duplicate attribute `{attribute}`: same namespace and local name"
                    )));
                }
                namespace = Some(bound);
            }
            self.builder.attribute(attribute, namespace, value, *at)?;
        }
        if empty {
            self.builder.end_element();
        } else {
            self.open.push(name);
        }
        Ok(())
    }

    /// A name with at most one colon, which separates two names.
    fn qualified_name(&mut self) -> Result<&'a str, Error> {
        let name = self.name()?;
        if let Some((prefix, local)) = name.split_once(':')
            && (prefix.is_empty() || local.contains(':') || !local.starts_with(is_name_start))
        {
            return Err(self.error(format!("`{name}` is not a qualified name")));
        }
        Ok(name)
    }

    /// The reserved prefixes and namespace names, and no undeclaring of a prefix.
    fn check_declaration(&self, attribute: &str, prefix: &str, value: &str) -> Result<(), Error> {
        let problem = match prefix {
            "xmlns" => Some("the prefix `xmlns` cannot be declared"),
            "xml" => (value != XML_NAMESPACE).then_some("the prefix `xml` has a fixed namespace"),
            _ if value == XML_NAMESPACE || value == XMLNS_NAMESPACE => {
                Some("the namespace name is reserved")
            }
            "" => None,
            _ => value.is_empty().then_some("a prefix cannot be undeclared"),
        };
        match problem {
            Some(problem) => Err(self.error(format!("`{attribute}`: {problem}"))),
            None => Ok(()),
        }
    }

    fn attribute_value(&mut self) -> Result<String, Error> {
        let quote = self.equals_quote()?;
        let mut value = String::new();
        loop {
            if self.cursor.peek() == Some('<') {
                return Err(self.error("`<` in an attribute value"));
            }
            match self.char("the closing quote")? {
                c if c == quote => return Ok(value),
                '&' => value.push(self.reference()?),
                '\t' | '\n' => value.push(' '),
                c => value.push(c),
            }
        }
    }

    fn end_tag(&mut self) -> Result<(), Error> {
        self.expect("</")?;
        let name = self.name()?;
        if let Some(open) = self.open.pop()
            && open != name
        {
            return Err(self.error(format!(
                "end tag `{name}` does not match start tag `{open}`"
            )));
        }
        self.cursor.skip_space();
        self.expect(">")?;
        self.builder.end_tag_ends(self.cursor.position);
        self.builder.end_element();
        Ok(())
    }

    /// The character a reference stands for, read after its `&`.
    fn reference(&mut self) -> Result<char, Error> {
        if self.cursor.eat("#") {
            let radix = if self.cursor.eat("x") { 16 } else { 10 };
            let mut code = Some(0u32);
            let mut digits = false;
            while let Some(digit) = self.cursor.peek().and_then(|c| c.to_digit(radix)) {
                self.cursor.next();
                digits = true;
                code = code.and_then(|n| n.checked_mul(radix)?.checked_add(digit));
            }
            if !digits {
                return Err(self.expected("a digit"));
            }
            self.expect(";")?;
            return code
                .and_then(char::from_u32)
                .filter(|&c| is_char(c))
                .ok_or_else(|| self.error("character reference to an illegal character"));
        }
        let name = self.name()?;
        self.expect(";")?;
        match name {
            "lt" => Ok('<'),
            "gt" => Ok('>'),
            "amp" => Ok('&'),
            "apos" => Ok('\''),
            "quot" => Ok('"'),
            _ => Err(self.error(format!("undeclared entity `{name}`"))),
        }
    }

    /// Text up to the next markup or reference.
    fn char_data(&mut self, at: Position) -> Result<(), Error> {
        let mut data = String::new();
        while !matches!(self.cursor.peek(), None | Some('<' | '&')) {
            if self.cursor.at("]]>") {
                return Err(self.error("`]]>` in text"));
            }
            data.push(self.char("text")?);
        }
        self.builder.text(&data, at)
    }
}
