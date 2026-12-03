// SPDX-License-Identifier: MIT
//! Source-located declarations whose effect the current consumers skip:
//! ones Stylo drops because a preference keeps the property off, ones layout
//! or paint ignore, and rules Stylo drops for a selector it cannot parse.
//!
//! The same tables classify every property Stylo knows for the support
//! table (`docs/support.md`), so the page and the warnings cannot disagree.

use cssparser::{
    AtRuleParser, CowRcStr, DeclarationParser, ParseError, Parser, ParserState,
    QualifiedRuleParser, RuleBodyItemParser, RuleBodyParser, StyleSheetParser,
};
use squark_types::NodeId;
use style::context::QuirksMode;
use style::parser::ParserContext;
use style::servo_arc::Arc;
use style::shared_lock::{Locked, SharedRwLockWriteGuard};
use style::stylesheets::supports_rule::SupportsCondition;
use style::stylesheets::{
    CssRule, CssRuleType, CssRules, Origin, Stylesheet, SupportsRule, UrlExtraData,
};
use style_traits::ParsingMode;
use url::Url;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Consumer {
    /// Stylo drops the declaration or rule while parsing, so it never
    /// applies and `CSS.supports` reports it unsupported.
    Style,
    Layout,
    Paint,
}

impl std::fmt::Display for Consumer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Style => f.write_str("style"),
            Self::Layout => f.write_str("layout"),
            Self::Paint => f.write_str("paint"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CssWarning {
    pub stylesheet: Url,
    /// Inline sheet owner. Its line and column are relative to the CSS text.
    pub inline_owner: Option<NodeId>,
    pub style_attribute: bool,
    pub line: u32,
    pub column: u32,
    /// The declaration's property, or the selector of a dropped rule.
    pub property: String,
    /// The declaration's value, or empty for a dropped rule.
    pub value: String,
    pub consumer: Consumer,
}

impl std::fmt::Display for CssWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.stylesheet)?;
        if let Some(owner) = self.inline_owner {
            let source = if self.style_attribute {
                "style attribute on"
            } else {
                "<style>"
            };
            write!(f, " {source} node {}", owner.raw())?;
        }
        write!(f, ":{}:{}: {} ", self.line, self.column, self.consumer)?;
        if self.value.is_empty() {
            write!(f, "drops the rule `{} {{ … }}`", self.property)
        } else {
            write!(f, "ignores `{}: {}`", self.property, self.value)
        }
    }
}

pub(crate) fn stylesheet(css: &str, url: &Url, inline_owner: Option<NodeId>) -> Vec<CssWarning> {
    let mut input = Parser::new(css);
    let mut parser = Scan {
        url,
        inline_owner,
        style_attribute: false,
        warnings: Vec::new(),
    };
    for _ in StyleSheetParser::new(&mut input, &mut parser) {}
    parser.warnings
}

pub(crate) fn attribute(css: &str, url: &Url, owner: NodeId) -> Vec<CssWarning> {
    let mut input = Parser::new(css);
    let mut parser = Scan {
        url,
        inline_owner: Some(owner),
        style_attribute: true,
        warnings: Vec::new(),
    };
    parser.body(&mut input);
    parser.warnings
}

struct Scan<'a> {
    url: &'a Url,
    inline_owner: Option<NodeId>,
    style_attribute: bool,
    warnings: Vec<CssWarning>,
}

impl Scan<'_> {
    fn body(&mut self, input: &mut Parser<'_>) {
        for _ in RuleBodyParser::new(input, self) {}
    }
}

impl<'i> DeclarationParser<'i> for Scan<'_> {
    type Declaration = ();
    type Error = ();

    fn parse_value(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
        start: &ParserState,
    ) -> Result<(), ParseError<()>> {
        let value_start = input.position();
        while input.next_including_whitespace_and_comments().is_ok() {}
        let value = input.slice_from(value_start).trim();
        let property = name.to_ascii_lowercase();
        if let Some(consumer) = ignored(&property, value) {
            let location = start.source_location();
            self.warnings.push(CssWarning {
                stylesheet: self.url.clone(),
                inline_owner: self.inline_owner,
                style_attribute: self.style_attribute,
                line: location.line + 1,
                column: location.column,
                property,
                value: value.to_owned(),
                consumer,
            });
        }
        Ok(())
    }
}

impl<'i> QualifiedRuleParser<'i> for Scan<'_> {
    type Prelude = ();
    type QualifiedRule = ();
    type Error = ();

    fn parse_prelude(&mut self, input: &mut Parser<'i>) -> Result<(), ParseError<()>> {
        let location = input.current_source_location();
        let start = input.position();
        while input.next().is_ok() {}
        let selector = input.slice_from(start).trim();
        let lowercase = selector.to_ascii_lowercase();
        if DROPPED_SELECTORS
            .iter()
            .any(|dropped| lowercase.contains(dropped))
        {
            self.warnings.push(CssWarning {
                stylesheet: self.url.clone(),
                inline_owner: self.inline_owner,
                style_attribute: self.style_attribute,
                line: location.line + 1,
                column: location.column,
                property: selector.to_owned(),
                value: String::new(),
                consumer: Consumer::Style,
            });
        }
        Ok(())
    }

    fn parse_block(
        &mut self,
        _: (),
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<(), ParseError<()>> {
        self.body(input);
        Ok(())
    }
}

impl<'i> AtRuleParser<'i> for Scan<'_> {
    type Prelude = bool;
    type AtRule = ();
    type Error = ();

    fn parse_prelude(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
    ) -> Result<bool, ParseError<()>> {
        while input.next().is_ok() {}
        Ok(matches!(
            name.to_ascii_lowercase().as_str(),
            "media" | "layer" | "supports" | "scope" | "container" | "starting-style" | "keyframes"
        ))
    }

    fn parse_block(
        &mut self,
        rules: bool,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<(), ParseError<()>> {
        if rules {
            self.body(input);
        }
        Ok(())
    }
}

impl RuleBodyItemParser<'_, (), ()> for Scan<'_> {
    fn parse_declarations(&self) -> bool {
        true
    }
    fn parse_qualified(&self) -> bool {
        true
    }
}

/// Selectors Stylo cannot parse. One drops the whole rule, the other
/// selectors in its list included.
pub const DROPPED_SELECTORS: &[&str] = &["::-webkit-scrollbar-track-piece"];

/// The values of a property that a [`Gap`] covers, compared lowercased and
/// without `!important`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Values {
    /// Every value but the ones that ask for what the engine does anyway
    /// ([`PropertySupport::no_ops`]).
    All,
    /// Exactly one of these keywords.
    Keywords(&'static [&'static str]),
    /// Every value but these keywords.
    Except(&'static [&'static str]),
    /// Any value that contains one of these tokens.
    Containing(&'static [&'static str]),
}

impl Values {
    fn matches(self, value: &str) -> bool {
        match self {
            Self::All => true,
            Self::Keywords(keywords) => keywords.contains(&value),
            Self::Except(keywords) => !keywords.contains(&value),
            Self::Containing(tokens) => tokens.iter().any(|token| value.contains(token)),
        }
    }
}

/// Declarations Stylo computes but layout or paint ignore. The dev build
/// warns about each, and the support table lists them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Gap {
    pub properties: &'static [&'static str],
    pub values: Values,
    pub consumer: Consumer,
}

const fn gap(properties: &'static [&'static str], values: Values, consumer: Consumer) -> Gap {
    Gap {
        properties,
        values,
        consumer,
    }
}

/// Checked in order; the first gap that matches a declaration names its
/// consumer.
pub const GAPS: &[Gap] = &[
    gap(
        &[
            "float",
            "clear",
            "shape-outside",
            "shape-margin",
            "shape-image-threshold",
            "container",
            "container-type",
            "container-name",
            "anchor-name",
            "position-anchor",
            "position-area",
            "column-width",
            "column-count",
            "columns",
            "scrollbar-gutter",
            "scrollbar-width",
            "column-fill",
            "column-span",
            "hyphens",
            "-webkit-line-clamp",
            "line-clamp",
        ],
        Values::All,
        Consumer::Layout,
    ),
    gap(
        &["tab-size", "-moz-tab-size"],
        Values::All,
        Consumer::Layout,
    ),
    gap(&["scrollbar-color"], Values::All, Consumer::Paint),
    gap(&["writing-mode"], Values::All, Consumer::Layout),
    // Layout builds tables, but not their captions or column widths.
    gap(
        &["display"],
        Values::Keywords(&["table-caption", "table-column", "table-column-group"]),
        Consumer::Layout,
    ),
    gap(
        &["display"],
        Values::Containing(&["ruby"]),
        Consumer::Layout,
    ),
    gap(
        &[
            "grid-template",
            "grid-template-columns",
            "grid-template-rows",
        ],
        Values::Containing(&["subgrid"]),
        Consumer::Layout,
    ),
    gap(
        &["text-wrap", "text-wrap-style"],
        Values::Keywords(&["balance", "pretty", "stable"]),
        Consumer::Layout,
    ),
    gap(
        &["background-attachment"],
        Values::Except(&["scroll"]),
        Consumer::Paint,
    ),
    gap(
        &["background-clip"],
        Values::Keywords(&["text"]),
        Consumer::Paint,
    ),
    gap(
        &["background-blend-mode"],
        Values::Except(&["normal"]),
        Consumer::Paint,
    ),
    gap(
        &[
            "mask",
            "mask-image",
            "mask-position",
            "mask-repeat",
            "mask-size",
            "border-image",
            "border-image-source",
            "border-image-slice",
            "border-image-width",
            "backface-visibility",
            "transform-box",
            "clip",
        ],
        Values::All,
        Consumer::Paint,
    ),
    gap(
        &["filter", "backdrop-filter"],
        Values::Containing(&["url("]),
        Consumer::Paint,
    ),
    gap(
        &["clip-path"],
        Values::Containing(&["url(", "path(", "shape(", "margin-box"]),
        Consumer::Paint,
    ),
];

/// Values that ask for what the engine does anyway, so leaving them out
/// changes nothing: the keyword that turns an unsupported feature off, or
/// its initial value.
const NO_OPS: &[(&[&str], &[&str])] = &[
    (&["hyphens"], &["none", "manual"]),
    (&["column-width", "column-count", "columns"], &["auto"]),
    (
        &[
            "clip",
            "scrollbar-gutter",
            "scrollbar-width",
            "scrollbar-color",
        ],
        &["auto"],
    ),
    (&["transform-box"], &["border-box"]),
    (&["backface-visibility"], &["visible"]),
    (&["writing-mode"], &["horizontal-tb"]),
    (&["text-orientation"], &["mixed"]),
    (&["zoom"], &["1", "100%"]),
    (&["tab-size", "-moz-tab-size"], &["8"]),
    (
        &[
            "float",
            "clear",
            "shape-outside",
            "container-type",
            "container-name",
            "container",
        ],
        &["none", "normal"],
    ),
    (
        &["mask", "mask-image", "border-image", "border-image-source"],
        &["none"],
    ),
];

/// Values of a property Stylo drops that usually name its initial value, so
/// dropping them changes nothing.
const DROPPED_NO_OPS: &[&str] = &["none", "auto", "normal"];

fn ignored(property: &str, value: &str) -> Option<Consumer> {
    let value = value.to_ascii_lowercase();
    let value = value
        .split_once('!')
        .map_or(value.as_str(), |(value, _)| value)
        .trim();
    if matches!(
        value,
        "" | "initial" | "inherit" | "unset" | "revert" | "revert-layer"
    ) {
        return None;
    }
    if property.starts_with("--") || matches_engine(property, value) {
        return None;
    }
    if dropped_by_style(property) {
        return Some(Consumer::Style);
    }
    let property = unaliased(property);
    GAPS.iter()
        .find(|gap| gap.properties.contains(&property) && gap.values.matches(value))
        .map(|gap| gap.consumer)
}

/// Whether a supports-condition declaration such as `float: left` names a
/// value layout or paint ignores. Stylo parses those, but answering yes
/// would send an app down the path for a browser that has the feature.
fn ignores_declaration(declaration: &str) -> bool {
    let Some((property, value)) = declaration.split_once(':') else {
        return false;
    };
    let property = property.trim().to_ascii_lowercase();
    matches!(
        ignored(&property, value),
        Some(Consumer::Layout | Consumer::Paint)
    )
}

fn names_ignored_declaration(condition: &SupportsCondition) -> bool {
    match condition {
        SupportsCondition::Not(inner) | SupportsCondition::Parenthesized(inner) => {
            names_ignored_declaration(inner)
        }
        SupportsCondition::And(all) | SupportsCondition::Or(all) => {
            all.iter().any(names_ignored_declaration)
        }
        SupportsCondition::Declaration(declaration) => ignores_declaration(&declaration.0),
        _ => false,
    }
}

/// What `CSS.supports()` and `@supports` answer: Stylo's verdict, except that
/// a declaration layout or paint ignores is not supported.
pub(crate) fn condition_holds(condition: &SupportsCondition, context: &mut ParserContext) -> bool {
    match condition {
        SupportsCondition::Not(inner) => !condition_holds(inner, context),
        SupportsCondition::Parenthesized(inner) => condition_holds(inner, context),
        SupportsCondition::And(all) => all.iter().all(|inner| condition_holds(inner, context)),
        SupportsCondition::Or(any) => any.iter().any(|inner| condition_holds(inner, context)),
        SupportsCondition::Declaration(declaration) => {
            declaration.eval(context) && !ignores_declaration(&declaration.0)
        }
        other => other.eval(context),
    }
}

/// Re-judges the `@supports` rules of a freshly parsed sheet whose condition
/// names an ignored declaration, so each applies exactly when
/// `CSS.supports()` says its condition holds. Stylo judged them while
/// parsing, from its parser alone.
pub(crate) fn judge_supports_rules(sheet: &Stylesheet) {
    let lock = &sheet.shared_lock;
    let (rules, url_data, quirks_mode) = {
        let guard = lock.read();
        let contents = sheet.contents.read_with(&guard);
        (
            contents.rules.clone(),
            contents.url_data.clone(),
            contents.quirks_mode,
        )
    };
    let mut context = supports_context(&url_data, quirks_mode);
    let mut guard = lock.write();
    judge_rules(&rules, &mut context, &mut guard);
}

/// The context Stylo evaluates supports conditions in: one that allows
/// declarations, as a style rule's body does.
pub(crate) fn supports_context(
    url_data: &UrlExtraData,
    quirks_mode: QuirksMode,
) -> ParserContext<'_> {
    ParserContext::new(
        Origin::Author,
        url_data,
        Some(CssRuleType::Style),
        ParsingMode::DEFAULT,
        quirks_mode,
        Default::default(),
        None,
        None,
        Default::default(),
    )
}

fn judge_rules(
    rules: &Arc<Locked<CssRules>>,
    context: &mut ParserContext,
    guard: &mut SharedRwLockWriteGuard,
) {
    let mut nested = Vec::new();
    let mut style_rules = Vec::new();
    for rule in &mut rules.write_with(guard).0 {
        if let CssRule::Supports(supports) = rule
            && names_ignored_declaration(&supports.condition)
        {
            let enabled = condition_holds(&supports.condition, context);
            if enabled != supports.enabled {
                *rule = CssRule::Supports(Arc::new(SupportsRule {
                    condition: supports.condition.clone(),
                    rules: supports.rules.clone(),
                    enabled,
                    source_location: supports.source_location,
                }));
            }
        }
        match rule {
            CssRule::Supports(rule) => nested.push(rule.rules.clone()),
            CssRule::Media(rule) => nested.push(rule.rules.clone()),
            CssRule::Container(rule) => nested.push(rule.rules.clone()),
            CssRule::Document(rule) => nested.push(rule.rules.clone()),
            CssRule::LayerBlock(rule) => nested.push(rule.rules.clone()),
            CssRule::Scope(rule) => nested.push(rule.rules.clone()),
            CssRule::StartingStyle(rule) => nested.push(rule.rules.clone()),
            CssRule::AppearanceBase(rule) => nested.push(rule.rules.clone()),
            CssRule::Style(rule) => style_rules.push(rule.clone()),
            _ => {}
        }
    }
    for rule in style_rules {
        if let Some(rules) = rule.write_with(guard).rules.clone() {
            nested.push(rules);
        }
    }
    for rules in nested {
        judge_rules(&rules, context, guard);
    }
}

fn matches_engine(property: &str, value: &str) -> bool {
    let named = unaliased(property);
    NO_OPS
        .iter()
        .any(|(properties, values)| properties.contains(&named) && values.contains(&value))
        || dropped_by_style(property) && DROPPED_NO_OPS.contains(&value)
}

/// The property an alias such as `-webkit-background-clip` names, which the
/// gaps list. Other names, known or not, stay as they are.
fn unaliased(property: &str) -> &str {
    style::properties::PropertyId::parse_unchecked(property, None)
        .ok()
        .and_then(|id| id.non_custom_id())
        .map_or(property, |id| id.unaliased().name())
}

/// Whether Stylo knows the property but drops it because its preference is
/// off. Properties the Servo build lacks altogether are dropped too, but
/// as silently as browsers drop unknown properties.
fn dropped_by_style(property: &str) -> bool {
    style::properties::PropertyId::parse_unchecked(property, None)
        .is_ok_and(|id| !id.enabled_for_all_content())
}

/// How far the engine supports a property, as the dev-build warnings judge
/// its declarations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Support {
    /// Style computes it and neither layout nor paint is known to skip it.
    Supported,
    /// Supported, but layout or paint ignores the values these gaps cover.
    Exceptions(Vec<Gap>),
    /// Layout or paint ignores every value but the no-ops.
    Ignored(Consumer),
    /// Stylo knows the property but drops it because its preference is off.
    Dropped,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PropertyKind {
    Longhand,
    Shorthand,
    /// Another name for the property it names.
    Alias(&'static str),
}

/// One property Stylo's Servo build knows.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PropertySupport {
    pub name: &'static str,
    pub kind: PropertyKind,
    pub support: Support,
    /// Values that ask for what the engine does anyway, so no warning
    /// names them.
    pub no_ops: Vec<&'static str>,
    /// What `CSS.supports` answers for the property with a value other
    /// than a CSS-wide keyword or a no-op: false when Stylo drops it or
    /// layout or paint ignores every value.
    pub css_supports: bool,
}

/// The support of a property, from the same tables the warnings use.
pub fn support(property: &str) -> Support {
    crate::enable_preferences();
    if dropped_by_style(property) {
        return Support::Dropped;
    }
    let property = unaliased(property);
    let gaps: Vec<Gap> = GAPS
        .iter()
        .filter(|gap| gap.properties.contains(&property))
        .copied()
        .collect();
    if let Some(gap) = gaps.iter().find(|gap| gap.values == Values::All) {
        Support::Ignored(gap.consumer)
    } else if gaps.is_empty() {
        Support::Supported
    } else {
        Support::Exceptions(gaps)
    }
}

/// Every property Stylo's Servo build knows, in name order, with the
/// support the warnings judge it by.
pub fn properties() -> Vec<PropertySupport> {
    use style::properties::NonCustomPropertyId;
    crate::enable_preferences();
    let mut properties: Vec<_> = NonCustomPropertyId::iter()
        .map(|id| {
            let name = id.name();
            let kind = if id.as_alias().is_some() {
                PropertyKind::Alias(id.unaliased().name())
            } else if id.as_shorthand().is_some() {
                PropertyKind::Shorthand
            } else {
                PropertyKind::Longhand
            };
            let mut no_ops: Vec<&'static str> = NO_OPS
                .iter()
                .filter(|(properties, _)| properties.contains(&unaliased(name)))
                .flat_map(|(_, values)| values.iter().copied())
                .collect();
            if dropped_by_style(name) {
                for value in DROPPED_NO_OPS {
                    if !no_ops.contains(value) {
                        no_ops.push(value);
                    }
                }
            }
            let support = support(name);
            let css_supports = !matches!(support, Support::Ignored(_))
                && crate::evaluate_supports(
                    &format!("{name}: inherit"),
                    &table_url(),
                    QuirksMode::NoQuirks,
                );
            PropertySupport {
                name,
                kind,
                support,
                no_ops,
                css_supports,
            }
        })
        .collect();
    properties.sort_by_key(|property| property.name);
    properties
}

/// The document the support table judges declarations and rules in.
fn table_url() -> Url {
    Url::parse("https://app.invalid/").expect("static URL")
}

/// Whether Stylo keeps an at-rule in an author stylesheet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AtRuleSupport {
    pub name: &'static str,
    /// The rule this was judged by.
    pub example: &'static str,
    pub kept: bool,
}

/// One rule per at-rule, each valid where a browser supports it.
const AT_RULES: &[(&str, &str)] = &[
    ("@import", "@import url(other.css);"),
    (
        "@namespace",
        "@namespace svg url(http://www.w3.org/2000/svg);",
    ),
    ("@media", "@media (min-width: 1px) { a { color: red } }"),
    ("@supports", "@supports (color: red) { a { color: red } }"),
    ("@layer", "@layer base { a { color: red } }"),
    (
        "@container",
        "@container (min-width: 1px) { a { color: red } }",
    ),
    ("@scope", "@scope (.card) { a { color: red } }"),
    ("@starting-style", "@starting-style { a { opacity: 0 } }"),
    ("@keyframes", "@keyframes fade { from { opacity: 0 } }"),
    (
        "@-webkit-keyframes",
        "@-webkit-keyframes fade { from { opacity: 0 } }",
    ),
    (
        "@property",
        "@property --size { syntax: '<length>'; inherits: false; initial-value: 0px }",
    ),
    (
        "@font-face",
        "@font-face { font-family: Demo; src: url(demo.woff2) }",
    ),
    (
        "@font-feature-values",
        "@font-feature-values Demo { @styleset { fancy: 1 } }",
    ),
    (
        "@font-palette-values",
        "@font-palette-values --warm { font-family: Demo }",
    ),
    (
        "@counter-style",
        "@counter-style thumbs { system: cyclic; symbols: x; suffix: ' ' }",
    ),
    ("@page", "@page { margin: 1cm }"),
    (
        "@position-try",
        "@position-try --below { top: anchor(bottom) }",
    ),
    ("@view-transition", "@view-transition { navigation: auto }"),
    ("@custom-media", "@custom-media --narrow (max-width: 30em);"),
];

/// Which at-rules Stylo keeps when it parses an author stylesheet the way the
/// cascade does.
pub fn at_rules() -> Vec<AtRuleSupport> {
    crate::enable_preferences();
    AT_RULES
        .iter()
        .map(|&(name, example)| AtRuleSupport {
            name,
            example,
            kept: crate::author_rule_count(example, table_url()) > 0,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_declaration_positions_inside_rules_and_skips_supported_values() {
        crate::enable_preferences();
        let url = Url::parse("https://example.test/css/limited.css").unwrap();
        let css = "\
@font-face { font-family: Demo; src: url(font.woff2); }
@media screen {
  .fixture {
    float: left !important;
    background: linear-gradient(red, blue);
    background-clip: text;
    --test: 'column-count: 2';
    & > b { writing-mode: vertical-rl; }
  }
}
p { clear: none; writing-mode: horizontal-tb; }
.code { tab-size: 4; text-shadow: 0 1px red; contain: strict; scroll-behavior: auto; }
.list { scroll-behavior: smooth; scrollbar-width: thin; scrollbar-color: red blue;
  mask-image: url(fade.svg); overscroll-behavior: contain; }
.list, .list::-webkit-scrollbar-track-piece { background: gray; }";
        let warnings = stylesheet(css, &url, None);
        let actual: Vec<_> = warnings
            .iter()
            .map(|warning| {
                assert_eq!(warning.stylesheet, url);
                (
                    warning.property.as_str(),
                    warning.value.as_str(),
                    warning.line,
                    warning.column,
                    warning.consumer,
                )
            })
            .collect();
        // Stylo drops the properties whose preference is off, and the whole
        // rule for a selector it cannot parse. Text shadows paint, and
        // containment lays out.
        assert_eq!(
            actual,
            [
                ("float", "left !important", 4, 5, Consumer::Layout),
                ("background-clip", "text", 6, 5, Consumer::Paint),
                ("writing-mode", "vertical-rl", 8, 13, Consumer::Style),
                ("tab-size", "4", 12, 9, Consumer::Layout),
                ("scroll-behavior", "smooth", 13, 9, Consumer::Style),
                ("scrollbar-width", "thin", 13, 34, Consumer::Layout),
                ("scrollbar-color", "red blue", 13, 57, Consumer::Paint),
                ("mask-image", "url(fade.svg)", 14, 3, Consumer::Style),
                (
                    ".list, .list::-webkit-scrollbar-track-piece",
                    "",
                    15,
                    1,
                    Consumer::Style
                ),
            ]
        );
        assert_eq!(
            warnings.last().unwrap().to_string(),
            "https://example.test/css/limited.css:15:1: style drops the rule \
             `.list, .list::-webkit-scrollbar-track-piece { … }`"
        );
    }

    #[test]
    fn reports_only_the_table_displays_layout_ignores() {
        let url = Url::parse("https://example.test/css/tables.css").unwrap();
        let css = "\
.t { display: inline-table } .g { display: table-row-group } .r { display: table-row }
.c { display: table-cell } .h { display: table-header-group } .f { display: table-footer-group }
.k { display: table-caption } .o { display: table-column } .p { display: table-column-group }";
        let warnings: Vec<_> = stylesheet(css, &url, None)
            .iter()
            .map(|warning| (warning.value.clone(), warning.consumer))
            .collect();
        assert_eq!(
            warnings,
            ["table-caption", "table-column", "table-column-group"]
                .map(|value| (value.to_owned(), Consumer::Layout))
        );
    }

    fn property(name: &str) -> PropertySupport {
        properties()
            .into_iter()
            .find(|property| property.name == name)
            .unwrap_or_else(|| panic!("Stylo's Servo build knows {name}"))
    }

    #[test]
    fn classifies_known_properties_as_the_warnings_judge_them() {
        let float = property("float");
        assert_eq!(float.support, Support::Ignored(Consumer::Layout));
        assert_eq!(float.no_ops, ["none", "normal"]);
        assert!(!float.css_supports);
        assert_eq!(ignored("float", "left"), Some(Consumer::Layout));
        assert_eq!(ignored("float", "none"), None);

        // Stylo keeps masking behind a preference, so the cascade never
        // sees it and `CSS.supports` says no.
        let mask = property("mask-image");
        assert_eq!(mask.support, Support::Dropped);
        assert!(!mask.css_supports);
        assert_eq!(
            ignored("mask-image", "url(fade.svg)"),
            Some(Consumer::Style)
        );
        assert_eq!(ignored("mask-image", "none"), None);

        let color = property("color");
        assert_eq!(color.support, Support::Supported);
        assert!(color.css_supports);
        assert_eq!(ignored("color", "red"), None);

        let display = property("display");
        let Support::Exceptions(gaps) = &display.support else {
            panic!("display has exceptions, not {:?}", display.support);
        };
        assert!(gaps.contains(&Gap {
            properties: &["display"],
            values: Values::Keywords(&["table-caption", "table-column", "table-column-group"]),
            consumer: Consumer::Layout,
        }));
        assert_eq!(ignored("display", "table-caption"), Some(Consumer::Layout));
        assert_eq!(ignored("display", "flex"), None);

        // An alias is judged as the property it names.
        let clip = property("-webkit-background-clip");
        assert_eq!(clip.kind, PropertyKind::Alias("background-clip"));
        assert_eq!(clip.support, property("background-clip").support);
        assert_eq!(
            ignored("-webkit-background-clip", "text"),
            Some(Consumer::Paint)
        );
        assert_eq!(
            property("-webkit-backface-visibility").support,
            Support::Ignored(Consumer::Paint)
        );
        assert_eq!(ignored("-webkit-backface-visibility", "visible"), None);

        assert_eq!(property("columns").kind, PropertyKind::Shorthand);
        assert_eq!(
            property("word-wrap").kind,
            PropertyKind::Alias("overflow-wrap")
        );
    }

    #[test]
    fn every_class_agrees_with_the_warnings() {
        // A value no gap and no no-op names stands for any value.
        let any = "x-any-value";
        for property in properties() {
            let name = property.name;
            match &property.support {
                Support::Supported => assert_eq!(ignored(name, any), None, "{name}"),
                Support::Ignored(consumer) => {
                    assert_eq!(ignored(name, any), Some(*consumer), "{name}")
                }
                Support::Dropped => assert_eq!(ignored(name, any), Some(Consumer::Style), "{name}"),
                Support::Exceptions(gaps) => {
                    for gap in gaps {
                        let example = match gap.values {
                            Values::Keywords(values) | Values::Containing(values) => values[0],
                            Values::Except(_) => any,
                            Values::All => unreachable!("{name} would be ignored"),
                        };
                        assert_eq!(ignored(name, example), Some(gap.consumer), "{name}");
                    }
                }
            }
            for value in &property.no_ops {
                assert_eq!(ignored(name, value), None, "{name}: {value}");
            }
            // `CSS.supports` denies what Stylo drops and what layout or
            // paint ignores whatever the value.
            assert_eq!(
                property.css_supports,
                matches!(
                    property.support,
                    Support::Supported | Support::Exceptions(_)
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn at_rules_follow_the_servo_build_and_its_preferences() {
        let kept = |name: &str| {
            at_rules()
                .into_iter()
                .find(|rule| rule.name == name)
                .unwrap()
                .kept
        };
        assert!(kept("@media"));
        assert!(kept("@layer"));
        assert!(kept("@property"));
        assert!(kept("@keyframes"));
        // The cascade parses author sheets without loading imports.
        assert!(!kept("@import"));
        // Only Gecko builds parse container rules.
        assert!(!kept("@container"));
    }
}
