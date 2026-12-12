//! A Schematron schema with every expression compiled, as [`Schema::load`](crate::Schema::load)
//! returns it. Abstract patterns and rules are expanded into the ones that use them.

use std::sync::Arc;

use notar_xpath::Expression;
use notar_xslt::Name;

use crate::NsPrefix;

/// A compiled `sch:schema`.
#[derive(Debug)]
#[non_exhaustive]
pub struct Schema {
    pub title: Option<String>,
    /// The `schemaVersion` attribute.
    pub schema_version: Option<String>,
    /// The `sch:ns` bindings.
    pub ns_prefixes: Vec<NsPrefix>,
    pub lets: Vec<Let>,
    pub phases: Vec<Phase>,
    /// The `defaultPhase` attribute: a phase id or `#ALL`.
    pub default_phase: Option<String>,
    pub patterns: Vec<Pattern>,
    /// The `xsl:function` declarations of the schema.
    pub functions: notar_xslt::Stylesheet,
}

impl Schema {
    /// Every expression of the schema: lets, rule contexts, tests, message parts, diagnostics,
    /// properties and the bodies of the embedded functions.
    fn expressions(&self) -> Vec<&Expression> {
        fn lets<'a>(found: &mut Vec<&'a Expression>, lets: &'a [Let]) {
            found.extend(lets.iter().map(|binding| &*binding.value));
        }
        fn message<'a>(found: &mut Vec<&'a Expression>, parts: &'a [Part]) {
            found.extend(parts.iter().filter_map(|part| match part {
                Part::Text(_) | Part::Name(None) => None,
                Part::ValueOf(expression) | Part::Name(Some(expression)) => Some(&**expression),
            }));
        }
        let mut found: Vec<&Expression> = self.functions.expressions().collect();
        lets(&mut found, &self.lets);
        for pattern in &self.patterns {
            lets(&mut found, &pattern.lets);
            for rule in &pattern.rules {
                lets(&mut found, &rule.lets);
                found.extend(rule.context.expressions());
                for assertion in &rule.assertions {
                    found.push(&assertion.test);
                    message(&mut found, &assertion.message);
                    for diagnostic in &assertion.diagnostics {
                        message(&mut found, &diagnostic.message);
                    }
                    for property in &assertion.properties {
                        message(&mut found, &property.message);
                    }
                }
            }
        }
        found
    }

    /// Whether an expression of the schema reads the current date and time or the implicit
    /// timezone, which a run then has to be given. Function bodies count.
    pub fn reads_clock(&self) -> bool {
        self.expressions().into_iter().any(Expression::reads_clock)
    }

    /// How many calls of `matches`, `replace` and `tokenize` the schema holds, function bodies
    /// included, and how many of those had their pattern and flags read when it was loaded.
    pub fn regex_calls(&self) -> (usize, usize) {
        let counts = self.expressions().into_iter().map(Expression::regex_calls);
        counts.fold((0, 0), |(calls, folded), (c, f)| (calls + c, folded + f))
    }
}

const _: fn() = || {
    fn shared<T: Send + Sync + 'static>() {}
    shared::<Schema>();
};

/// A `sch:phase` and the ids of its active patterns.
#[derive(Debug)]
#[non_exhaustive]
pub struct Phase {
    pub id: String,
    pub active: Vec<String>,
}

/// A `sch:pattern`.
#[derive(Debug)]
#[non_exhaustive]
pub struct Pattern {
    pub id: Option<String>,
    /// The text of a leading `sch:title`, which a run writes as the name of its active pattern.
    pub title: Option<String>,
    pub role: Option<String>,
    pub lets: Vec<Let>,
    pub rules: Vec<Rule>,
}

/// A `sch:rule`.
#[derive(Debug)]
#[non_exhaustive]
pub struct Rule {
    pub context: notar_xslt::Pattern,
    /// The `context` attribute, parameters substituted.
    pub context_text: String,
    pub flag: Option<String>,
    pub role: Option<String>,
    pub lets: Vec<Let>,
    pub assertions: Vec<Assertion>,
}

/// A `sch:assert` or `sch:report`.
#[derive(Debug)]
#[non_exhaustive]
pub struct Assertion {
    /// Whether this is a `sch:report`.
    pub report: bool,
    pub id: Option<String>,
    pub flag: Option<String>,
    pub role: Option<String>,
    pub test: Arc<Expression>,
    /// The `test` attribute, parameters substituted.
    pub test_text: String,
    pub message: Vec<Part>,
    /// The diagnostics the `diagnostics` attribute names, in its order.
    pub diagnostics: Vec<Diagnostic>,
    /// The properties the `properties` attribute names, in its order.
    pub properties: Vec<Property>,
}

/// A `sch:diagnostic` as one assertion refers to it, compiled in that assertion's scope.
#[derive(Debug)]
#[non_exhaustive]
pub struct Diagnostic {
    pub id: String,
    pub message: Vec<Part>,
}

/// A `sch:property` as one assertion refers to it, compiled in that assertion's scope.
#[derive(Debug)]
#[non_exhaustive]
pub struct Property {
    pub id: String,
    pub role: Option<String>,
    pub scheme: Option<String>,
    pub message: Vec<Part>,
}

/// One piece of the text of an assertion or diagnostic.
#[derive(Debug)]
pub enum Part {
    Text(String),
    /// The `select` of a `sch:value-of`.
    ValueOf(Arc<Expression>),
    /// A `sch:name` with its `path`, if it has one.
    Name(Option<Arc<Expression>>),
}

/// A `sch:let`.
#[derive(Debug)]
#[non_exhaustive]
pub struct Let {
    pub name: Name,
    pub value: Arc<Expression>,
}
