//! Message catalogues: a rule's English text as a template, and the translation that goes with it.
//!
//! A catalogue file is `<messages>` of `<message rule="ID" text="English template">translation</message>`.
//! The rule attribute is absent for an assertion without an ID, which the template alone keys. A
//! pack's own `messages.xml` leaves the translations empty.

use std::collections::BTreeSet;

use notar_xml::Options;

use crate::Error;
use crate::read::{
    Content, attribute, collapse, defective, find_attribute, local, root_element, text, unparsed,
};

/// A language of message texts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Language {
    English,
    German,
}

impl Language {
    /// The language tag: `en` or `de`.
    pub fn tag(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::German => "de",
        }
    }

    /// Whether this build holds the catalogue of the language (the feature `i18n-en` or
    /// `i18n-de`).
    pub fn is_built(self) -> bool {
        match self {
            Self::English => cfg!(feature = "i18n-en"),
            Self::German => cfg!(feature = "i18n-de"),
        }
    }
}

/// The highest placeholder number a template may use; the packs the builder writes reach 45. A
/// match holds one slot for every number up to the highest, so a pack file must not set it.
const MAX_PLACEHOLDER: usize = 256;

/// A text with numbered placeholders: `{n}` stands for the n-th computed value, `{{` and `}}`
/// for a literal brace.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Template {
    /// The text between the placeholders; one more than `holes`.
    literals: Vec<String>,
    holes: Vec<usize>,
}

impl Template {
    /// Reads `text` with its white space collapsed; a lone brace or a placeholder that is not
    /// `{n}` with n from 1 to 256 is refused.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = &collapse(text);
        let (mut literals, mut holes, mut literal) = (Vec::new(), Vec::new(), String::new());
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '{' | '}' if chars.next_if_eq(&c).is_some() => literal.push(c),
                '{' => {
                    let mut digits = String::new();
                    while let Some(digit) = chars.next_if(char::is_ascii_digit) {
                        digits.push(digit);
                    }
                    let number = digits
                        .parse()
                        .ok()
                        .filter(|number| (1..=MAX_PLACEHOLDER).contains(number));
                    match (number, chars.next()) {
                        (Some(number), Some('}')) => {
                            literals.push(std::mem::take(&mut literal));
                            holes.push(number);
                        }
                        _ => {
                            return Err(format!(
                                "a {{ in {text:?} opens no placeholder {{n}} with n from 1 to {MAX_PLACEHOLDER}"
                            ));
                        }
                    }
                }
                '}' => return Err(format!("a }} in {text:?} closes no placeholder")),
                _ => literal.push(c),
            }
        }
        literals.push(literal);
        Ok(Self { literals, holes })
    }

    /// The values of the placeholders, by number minus one, when `evaluated` is this template's
    /// text with white space collapsed; `None` when its literal parts differ. Literal parts are
    /// found left to right, so a value that holds the literal after it ends early. Of adjacent
    /// placeholders the first gets nothing, and an empty value between two spaces matches
    /// nothing, because the two spaces of the evaluated text collapse to one.
    pub fn captures(&self, evaluated: &str) -> Option<Vec<String>> {
        let evaluated = collapse(evaluated);
        let (first, others) = self.literals.split_first()?;
        let mut rest = evaluated.strip_prefix(first.as_str())?;
        let mut values = Vec::with_capacity(self.holes.len());
        for (index, literal) in others.iter().enumerate() {
            if index + 1 == others.len() {
                values.push(rest.strip_suffix(literal.as_str())?);
                rest = "";
            } else {
                let at = rest.find(literal.as_str())?;
                values.push(&rest[..at]);
                rest = &rest[at + literal.len()..];
            }
        }
        if !rest.is_empty() {
            return None;
        }
        let mut found = vec![String::new(); self.holes.iter().copied().max().unwrap_or(0)];
        for (&number, value) in self.holes.iter().zip(values) {
            found[number - 1] = value.to_owned();
        }
        Some(found)
    }

    /// This template with each placeholder `{n}` replaced by `captures[n - 1]`, or by nothing
    /// where there is none.
    pub fn render(&self, captures: &[String]) -> String {
        let mut out = String::new();
        for (literal, &number) in self.literals.iter().zip(&self.holes) {
            out.push_str(literal);
            out.push_str(captures.get(number - 1).map_or("", String::as_str));
        }
        out.push_str(&self.literals[self.holes.len()]);
        out
    }
}

/// The catalogue files; empty, and never read, where their feature is off.
#[cfg(feature = "i18n-en")]
const ENGLISH: &[u8] = include_bytes!("../messages/en.xml");
#[cfg(feature = "i18n-de")]
const GERMAN: &[u8] = include_bytes!("../messages/de.xml");
#[cfg(not(feature = "i18n-en"))]
const ENGLISH: &[u8] = &[];
#[cfg(not(feature = "i18n-de"))]
const GERMAN: &[u8] = &[];

/// One entry of a catalogue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub rule: Option<String>,
    pub english: Template,
    pub translation: Template,
}

/// A catalogue read from its XML file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Messages {
    entries: Vec<Message>,
}

impl Messages {
    /// Reads a catalogue. An entry names an English template that is well formed, a translation
    /// that uses no placeholder the template lacks, and a (rule, template) no other entry holds.
    pub fn read(bytes: &[u8]) -> Result<Self, Error> {
        let document = notar_xml::parse(bytes, &Options::default()).map_err(unparsed)?;
        let d = &document;
        let root = root_element(d);
        if d.namespace_uri(root).is_some() || local(d, root) != "messages" {
            let message = "the root element is not messages in no namespace".to_owned();
            return Err(defective(d, root, message));
        }
        let mut content = Content::of(d, root, None, &[], &["message"])?;
        let mut seen = BTreeSet::new();
        let mut entries = Vec::new();
        for element in content.many("message") {
            let (node, given) = attribute(d, element, "text")?;
            let given = collapse(given);
            if given.is_empty() {
                return Err(defective(
                    d,
                    node,
                    "a message with an empty text".to_owned(),
                ));
            }
            let english = Template::parse(&given).map_err(|message| defective(d, node, message))?;
            let rule =
                find_attribute(d, element, "rule").map(|rule| d.string_value(rule).into_owned());
            if !seen.insert((rule.clone(), given.clone())) {
                let message = format!("a second message with the rule {rule:?} and text {given:?}");
                return Err(defective(d, element, message));
            }
            let translation = text(d, element, &["rule", "text"])?;
            let translation = Template::parse(translation.trim())
                .map_err(|message| defective(d, element, message))?;
            if let Some(number) = translation
                .holes
                .iter()
                .find(|n| !english.holes.contains(n))
            {
                let message = format!("the translation uses {{{number}}}, which the text lacks");
                return Err(defective(d, element, message));
            }
            entries.push(Message {
                rule,
                english,
                translation,
            });
        }
        content.finish()?;
        Ok(Self { entries })
    }

    pub fn entries(&self) -> &[Message] {
        &self.entries
    }

    /// The catalogue of `language` that is part of this crate, `None` when its feature is off.
    pub fn built(language: Language) -> Option<Self> {
        let bytes: Option<&[u8]> = match language {
            Language::English if cfg!(feature = "i18n-en") => Some(ENGLISH),
            Language::German if cfg!(feature = "i18n-de") => Some(GERMAN),
            _ => None,
        };
        bytes.map(|bytes| Self::read(bytes).expect("the checked-in catalogue files read"))
    }

    /// The translation of a finding's `text` of the rule `rule` (`None` for an assertion without
    /// an ID): that of the first entry of this rule whose English template matches `text`, its
    /// placeholders filled with the values the match captured. An entry without a rule serves
    /// only a finding without one. The scan is linear in the entries.
    pub fn translate(&self, rule: Option<&str>, text: &str) -> Option<String> {
        self.entries
            .iter()
            .filter(|entry| entry.rule.as_deref() == rule)
            .find_map(|entry| {
                let captures = entry.english.captures(text)?;
                Some(entry.translation.render(&captures))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn template(text: &str) -> Template {
        Template::parse(text).unwrap_or_else(|error| panic!("{text:?}: {error}"))
    }

    fn captured(template_text: &str, evaluated: &str) -> Option<Vec<String>> {
        template(template_text).captures(evaluated)
    }

    fn strings(values: &[&str]) -> Option<Vec<String>> {
        Some(values.iter().map(|value| (*value).to_owned()).collect())
    }

    #[test]
    fn template_without_a_placeholder_matches_its_text_only() {
        assert_eq!(
            captured("The total is wrong", "The total is wrong"),
            strings(&[])
        );
        assert_eq!(captured("The total is wrong", "The total is wrong."), None);
        assert_eq!(captured("", ""), strings(&[]));
    }

    #[test]
    fn template_captures_one_value_between_literals() {
        assert_eq!(
            captured("Value {1} is wrong", "Value 12 is wrong"),
            strings(&["12"])
        );
        assert_eq!(captured("{1} is wrong", "x y is wrong"), strings(&["x y"]));
        assert_eq!(captured("Wrong: {1}", "Wrong: x"), strings(&["x"]));
        assert_eq!(captured("{1}", "anything"), strings(&["anything"]));
        assert_eq!(captured("Value {1} is wrong", "Value  is wrong"), None);
    }

    #[test]
    fn template_captures_three_values() {
        let text = "From {1} to {2} in {3}.";
        assert_eq!(
            captured(text, "From a to b in c."),
            strings(&["a", "b", "c"])
        );
        assert_eq!(
            captured(text, "From a b to c d in e f."),
            strings(&["a b", "c d", "e f"])
        );
    }

    #[test]
    fn template_adjacent_placeholders_give_the_first_nothing() {
        assert_eq!(captured("A {1}{2} B", "A xy B"), strings(&["", "xy"]));
    }

    #[test]
    fn template_ignores_whitespace_differences() {
        let text = "Value {1} is  wrong";
        assert_eq!(captured(text, "  Value\n 12\tis wrong "), strings(&["12"]));
        assert_eq!(captured(text, "Value 1  2 is wrong"), strings(&["1 2"]));
    }

    #[test]
    fn template_value_may_hold_the_first_word_of_the_next_literal() {
        let text = "Value {1} is not valid for {2}";
        assert_eq!(
            captured(text, "Value is it is not valid for is x"),
            strings(&["is it", "is x"])
        );
        assert_eq!(
            captured("{1} is not allowed", "this is a thing is not allowed"),
            strings(&["this is a thing"])
        );
    }

    #[test]
    fn template_keeps_doubled_braces_literal() {
        assert_eq!(
            captured("Use {{x}} for {1}", "Use {x} for y"),
            strings(&["y"])
        );
        assert_eq!(captured("Use {{x}}", "Use {x}"), strings(&[]));
        assert_eq!(captured("Use {{x}}", "Use {{x}}"), None);
        assert_eq!(template("{{{1}}}").render(&["a".to_owned()]), "{a}");
    }

    #[test]
    fn template_with_other_literals_does_not_match() {
        assert_eq!(captured("Value {1} is wrong", "Value 12 is right"), None);
        assert_eq!(captured("Value {1} is wrong", "Number 12 is wrong"), None);
        assert_eq!(captured("From {1} to {2}", "From a"), None);
        assert_eq!(captured("From {1} to {2}.", "From a to b"), None);
    }

    #[test]
    fn template_renders_a_translation_with_the_captures() {
        let english = template("Value {1} is not in {2}");
        let german = template("{2} enthält den Wert {1} nicht; {{1}}");
        let found = english
            .captures("Value 12 is not in the list")
            .expect("matches");
        assert_eq!(
            german.render(&found),
            "the list enthält den Wert 12 nicht; {1}"
        );
        assert_eq!(template("Kein Wert").render(&found), "Kein Wert");
        assert_eq!(template("{3}x").render(&found), "x");
    }

    #[test]
    fn template_malformed_is_refused() {
        for text in [
            "{", "}", "a { b", "a } b", "{x}", "{}", "{0}", "{1", "{1 }", "{-1}", "{01x}",
        ] {
            assert!(Template::parse(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn template_placeholder_number_is_bounded() {
        let last = MAX_PLACEHOLDER;
        for number in [
            "18446744073709551615",
            "99999999999",
            &(last + 1).to_string(),
        ] {
            let text = format!("A {{{number}}}");
            assert!(Template::parse(&text).is_err(), "{text:?}");
        }
        let text = format!("A {{{last}}} B {{1}}");
        let at_the_limit = template(&text);
        let found = at_the_limit.captures("A x B y").expect("matches");
        assert_eq!(found.len(), last);
        assert_eq!((found[last - 1].as_str(), found[0].as_str()), ("x", "y"));
    }

    fn catalogue(entries: &str) -> Messages {
        let xml = format!("<messages>{entries}</messages>");
        Messages::read(xml.as_bytes()).expect("the inline catalogue reads")
    }

    #[test]
    fn catalogue_translate_uses_the_wording_that_matches() {
        let messages = catalogue(
            r#"<message rule="R-1" text="Value {1} is wrong">Wert {1} ist falsch</message>
               <message rule="R-1" text="The value {1} is wrong">Der Wert {1} ist falsch</message>"#,
        );
        let german = |text| messages.translate(Some("R-1"), text);
        assert_eq!(
            german("Value 5 is wrong").as_deref(),
            Some("Wert 5 ist falsch")
        );
        assert_eq!(
            german("The value 5 is wrong").as_deref(),
            Some("Der Wert 5 ist falsch")
        );
        assert_eq!(german("Another value 5 is wrong"), None);
    }

    #[test]
    fn catalogue_translate_needs_the_same_rule() {
        let messages = catalogue(r#"<message rule="R-1" text="Wrong">Falsch</message>"#);
        assert_eq!(
            messages.translate(Some("R-1"), "Wrong").as_deref(),
            Some("Falsch")
        );
        assert_eq!(messages.translate(Some("R-2"), "Wrong"), None);
        assert_eq!(messages.translate(None, "Wrong"), None);
    }

    #[test]
    fn catalogue_translate_serves_a_finding_without_rule_by_an_entry_without_rule() {
        let messages = catalogue(
            r#"<message text="Wrong">Falsch</message>
               <message rule="R-1" text="Wrong">Anders falsch</message>"#,
        );
        assert_eq!(messages.translate(None, "Wrong").as_deref(), Some("Falsch"));
        assert_eq!(
            messages.translate(Some("R-1"), "Wrong").as_deref(),
            Some("Anders falsch")
        );
        assert_eq!(messages.translate(Some("R-3"), "Wrong"), None);
    }

    #[test]
    fn catalogue_translate_fills_values_in_the_order_of_the_translation() {
        let messages = catalogue(
            r#"<message rule="R-1" text="Value {1} is not in {2}">{2} enthält {1} nicht</message>"#,
        );
        assert_eq!(
            messages
                .translate(Some("R-1"), "Value 12 is not in the list")
                .as_deref(),
            Some("the list enthält 12 nicht")
        );
    }

    #[test]
    fn catalogue_translate_gives_nothing_for_other_literals_or_an_empty_value() {
        let messages =
            catalogue(r#"<message rule="R-1" text="Value {1} is wrong">Wert {1}</message>"#);
        assert_eq!(messages.translate(Some("R-1"), "Value 5 is right"), None);
        assert_eq!(messages.translate(Some("R-1"), "Value  is wrong"), None);
        assert_eq!(messages.translate(Some("R-1"), ""), None);
    }

    #[test]
    fn catalogue_translate_keeps_a_no_break_space_apart_from_a_space() {
        let messages = catalogue("<message rule=\"R-1\" text=\"A\u{a0}B\">C</message>");
        assert_eq!(
            messages.translate(Some("R-1"), "A\u{a0}B").as_deref(),
            Some("C")
        );
        assert_eq!(messages.translate(Some("R-1"), "A B"), None);
    }

    #[test]
    fn catalogue_language_is_built_with_its_feature() {
        assert_eq!(Language::English.is_built(), cfg!(feature = "i18n-en"));
        assert_eq!(Language::German.is_built(), cfg!(feature = "i18n-de"));
        for language in [Language::English, Language::German] {
            assert_eq!(Messages::built(language).is_some(), language.is_built());
        }
    }

    #[cfg(feature = "i18n-de")]
    #[test]
    fn catalogue_built_german_has_an_entry_for_each_own_rule() {
        let german = Messages::built(Language::German).expect("German is built");
        let own = [
            "XML-DOCTYPE",
            "XML-WELL-FORMED",
            "PROCESSING_ERROR",
            "PACK-EXPIRED",
        ];
        for rule in own {
            assert!(
                german
                    .entries()
                    .iter()
                    .any(|m| m.rule.as_deref() == Some(rule)),
                "{rule}"
            );
        }
    }

    #[cfg(feature = "i18n-en")]
    #[test]
    fn catalogue_built_english_reads() {
        assert!(Messages::built(Language::English).is_some());
    }

    #[test]
    fn messages_refuse_a_placeholder_number_beyond_the_bound() {
        let read = |text: &str, translation: &str| {
            let xml =
                format!(r#"<messages><message text="{text}">{translation}</message></messages>"#);
            Messages::read(xml.as_bytes())
        };
        assert!(read("A {99999999999}", "B").is_err());
        assert!(read("A {1}", "B {99999999999}").is_err());
        let last = MAX_PLACEHOLDER;
        let messages = read(&format!("A {{{last}}}"), &format!("B {{{last}}}")).expect("reads");
        assert_eq!(messages.entries().len(), 1);
    }
}
