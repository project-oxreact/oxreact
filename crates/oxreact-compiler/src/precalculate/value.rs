// SPDX-License-Identifier: MIT
//! ECMAScript primitive values and the abstract operations the evaluator
//! folds. Every function here is total over primitives and never runs user
//! code: objects never reach this module. Where the specification depends on
//! something this module does not model exactly, the function returns `None`
//! and the caller keeps the original expression.

use std::cmp::Ordering;

/// A primitive the precalculator can prove. BigInt and Symbol are absent on
/// purpose; strings with lone surrogates never get here.
#[derive(Clone, Debug)]
pub(crate) enum Value {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
}

impl Value {
    pub(crate) fn type_name(&self) -> &'static str {
        match self {
            Value::Undefined => "undefined",
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
        }
    }

    /// `typeof` for a primitive.
    pub(crate) fn type_of(&self) -> &'static str {
        match self {
            Value::Null => "object",
            other => other.type_name(),
        }
    }

    /// Identity used by the constant pool: SameValue (NaN equals NaN, +0 and
    /// -0 differ), keyed so it can be ordered deterministically.
    pub(crate) fn pool_key(&self) -> (u8, u64, String) {
        match self {
            Value::Undefined => (0, 0, String::new()),
            Value::Null => (1, 0, String::new()),
            Value::Bool(b) => (2, u64::from(*b), String::new()),
            // Canonicalize NaN payloads: JavaScript cannot observe them.
            Value::Number(n) if n.is_nan() => (3, f64::NAN.to_bits(), String::new()),
            Value::Number(n) => (3, n.to_bits(), String::new()),
            Value::String(s) => (4, 0, s.clone()),
        }
    }
}

pub(crate) fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// ToBoolean.
pub(crate) fn to_boolean(v: &Value) -> bool {
    match v {
        Value::Undefined | Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => !(n.is_nan() || *n == 0.0),
        Value::String(s) => !s.is_empty(),
    }
}

/// ToNumber. `None` when the string form is outside what this module parses
/// exactly (very long non-decimal literals).
pub(crate) fn to_number(v: &Value) -> Option<f64> {
    match v {
        Value::Undefined => Some(f64::NAN),
        Value::Null => Some(0.0),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => Some(*n),
        Value::String(s) => string_to_number(s),
    }
}

/// ToString.
pub(crate) fn to_js_string(v: &Value) -> String {
    match v {
        Value::Undefined => "undefined".into(),
        Value::Null => "null".into(),
        Value::Bool(b) => if *b { "true" } else { "false" }.into(),
        Value::Number(n) => number_to_string(*n),
        Value::String(s) => s.clone(),
    }
}

/// The WhiteSpace and LineTerminator code points that StringToNumber trims.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}' | '\u{A}' | '\u{B}' | '\u{C}' | '\u{D}' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// StringToNumber (ECMA-262 7.1.4.1.1).
pub(crate) fn string_to_number(s: &str) -> Option<f64> {
    let t = s.trim_matches(is_js_space);
    if t.is_empty() {
        return Some(0.0);
    }
    let bytes = t.as_bytes();
    if bytes.len() > 2 && bytes[0] == b'0' {
        let radix: u32 = match bytes[1] {
            b'x' | b'X' => 16,
            b'o' | b'O' => 8,
            b'b' | b'B' => 2,
            _ => 0,
        };
        if radix != 0 {
            // Digits beyond 128 bits need correctly rounded big-number
            // parsing, which this module does not do: check before parsing.
            let bits = t[2..].trim_start_matches('0').len() * (radix.trailing_zeros() as usize);
            return (bits <= 128).then(|| radix_to_number(&t[2..], radix).unwrap_or(f64::NAN));
        }
    }
    let (negative, body) = match bytes[0] {
        b'+' => (false, &t[1..]),
        b'-' => (true, &t[1..]),
        _ => (false, t),
    };
    let magnitude = if body == "Infinity" {
        f64::INFINITY
    } else if is_decimal_literal(body) {
        // Rust's parser rounds correctly for any length of input; the grammar
        // check above rejects its extensions ("inf", "nan", "_").
        body.parse::<f64>().ok()?
    } else {
        return Some(f64::NAN);
    };
    Some(if negative { -magnitude } else { magnitude })
}

fn radix_to_number(digits: &str, radix: u32) -> Option<f64> {
    if digits.is_empty() {
        return None;
    }
    let mut value: u128 = 0;
    for c in digits.chars() {
        let d = c.to_digit(radix)?;
        value = value
            .checked_mul(u128::from(radix))?
            .checked_add(u128::from(d))?;
    }
    // `as` rounds to nearest, ties to even, as the specification requires.
    #[allow(clippy::cast_precision_loss)]
    Some(value as f64)
}

/// StrUnsignedDecimalLiteral without `Infinity`.
fn is_decimal_literal(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i - int_start;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        digits += i - frac_start;
    }
    if digits == 0 {
        return false;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }
    i == b.len()
}

/// Number::toString(10) (ECMA-262 6.1.6.1.20). Rust's shortest round-trip
/// digits are the digits the specification selects; only the layout differs.
pub(crate) fn number_to_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n == 0.0 {
        return "0".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    let sign = if n < 0.0 { "-" } else { "" };
    let sci = format!("{:e}", n.abs());
    let (mantissa, exponent) = sci
        .split_once('e')
        .expect("LowerExp always has an exponent");
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let exponent: i32 = exponent.parse().expect("LowerExp exponent is an integer");
    let k = i32::try_from(digits.len()).expect("at most 17 digits");
    let n_exp = exponent + 1;
    let body = if k <= n_exp && n_exp <= 21 {
        format!("{digits}{}", "0".repeat((n_exp - k) as usize))
    } else if 0 < n_exp && n_exp <= 21 {
        let (a, b) = digits.split_at(n_exp as usize);
        format!("{a}.{b}")
    } else if -6 < n_exp && n_exp <= 0 {
        format!("0.{}{digits}", "0".repeat((-n_exp) as usize))
    } else {
        let e = n_exp - 1;
        let e_sign = if e < 0 { '-' } else { '+' };
        if k == 1 {
            format!("{digits}e{e_sign}{}", e.abs())
        } else {
            let (a, b) = digits.split_at(1);
            format!("{a}.{b}e{e_sign}{}", e.abs())
        }
    };
    format!("{sign}{body}")
}

/// ToInt32.
pub(crate) fn to_int32(n: f64) -> i32 {
    to_uint32(n) as i32
}

/// ToUint32.
pub(crate) fn to_uint32(n: f64) -> u32 {
    if !n.is_finite() || n == 0.0 {
        return 0;
    }
    // `trunc` and `rem_euclid` are exact here: the operands are integers
    // below 2^53 after reduction, or already multiples of 2^32.
    let m = n.trunc().rem_euclid(4_294_967_296.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let r = m as u32;
    r
}

/// IsStrictlyEqual for primitives.
pub(crate) fn strict_equals(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        _ => false,
    }
}

/// IsLooselyEqual for primitives.
pub(crate) fn loose_equals(a: &Value, b: &Value) -> Option<bool> {
    if std::mem::discriminant(a) == std::mem::discriminant(b) {
        return Some(strict_equals(a, b));
    }
    match (a, b) {
        (Value::Null | Value::Undefined, Value::Null | Value::Undefined) => Some(true),
        (Value::Null | Value::Undefined, _) | (_, Value::Null | Value::Undefined) => Some(false),
        (Value::Number(x), Value::String(_)) => Some(*x == to_number(b)?),
        (Value::String(_), Value::Number(y)) => Some(to_number(a)? == *y),
        (Value::Bool(_), _) => loose_equals(&Value::Number(to_number(a)?), b),
        (_, Value::Bool(_)) => loose_equals(a, &Value::Number(to_number(b)?)),
        _ => None,
    }
}

/// IsLessThan with LeftFirst already applied (primitives have no
/// ToPrimitive side effects). `Ok(None)` is the specification's `undefined`.
pub(crate) fn less_than(a: &Value, b: &Value) -> Option<Option<bool>> {
    if let (Value::String(x), Value::String(y)) = (a, b) {
        return Some(Some(
            x.encode_utf16().cmp(y.encode_utf16()) == Ordering::Less,
        ));
    }
    let (x, y) = (to_number(a)?, to_number(b)?);
    if x.is_nan() || y.is_nan() {
        return Some(None);
    }
    Some(Some(x < y))
}

/// `base ** exponent`, only where every conforming engine must agree: the
/// specification's special cases and exactly representable integer results.
/// Engines may round other results differently (libm versus fdlibm).
pub(crate) fn exponentiate(base: f64, exponent: f64) -> Option<f64> {
    if exponent.is_nan() {
        return Some(f64::NAN);
    }
    if exponent == 0.0 {
        return Some(1.0);
    }
    if base.is_nan() {
        return Some(f64::NAN);
    }
    if base.abs() == 1.0 && exponent.is_infinite() {
        return Some(f64::NAN);
    }
    if base.fract() != 0.0
        || exponent.fract() != 0.0
        || !(1.0..=64.0).contains(&exponent)
        || base.abs() > 9_007_199_254_740_992.0
    {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    let (b, e) = (base as i128, exponent as u32);
    let r = b.checked_pow(e)?;
    if r.unsigned_abs() > 1u128 << 53 {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let out = r as f64;
    // -0 cannot arise: a zero base with a positive exponent gives +0 for an
    // even exponent and keeps the base's sign otherwise.
    Some(if out == 0.0 && base.is_sign_negative() && e % 2 == 1 {
        -0.0
    } else {
        out
    })
}

/// JavaScript source text that evaluates to `v` in any scope: it names no
/// binding (`undefined`, `NaN` and `Infinity` can be shadowed).
pub(crate) fn literal(v: &Value) -> String {
    match v {
        Value::Undefined => "(void 0)".into(),
        Value::Null => "null".into(),
        Value::Bool(b) => if *b { "true" } else { "false" }.into(),
        Value::Number(n) if n.is_nan() => "(0/0)".into(),
        Value::Number(n) if n.is_infinite() => if *n > 0.0 { "(1/0)" } else { "(-1/0)" }.into(),
        Value::Number(n) if *n == 0.0 && n.is_sign_negative() => "(-0)".into(),
        Value::Number(n) if *n < 0.0 => format!("(-{})", number_to_string(-n)),
        Value::Number(n) => number_to_string(*n),
        Value::String(s) => string_literal(s),
    }
}

/// A quoted string literal. Escapes line terminators, controls and the two
/// sequences that would end or confuse an inline `<script>`.
pub(crate) fn string_literal(s: &str) -> String {
    let doubles = s.matches('"').count();
    let singles = s.matches('\'').count();
    let quote = if doubles > singles { '\'' } else { '"' };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(quote);
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            '<' if matches!(chars.peek(), Some('/' | '!')) => out.push_str("\\x3C"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c == '\u{7F}' => {
                out.push_str(&format!("\\x{:02X}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_to_string_matches_ecmascript_layout() {
        let cases: &[(f64, &str)] = &[
            (0.0, "0"),
            (-0.0, "0"),
            (1.0, "1"),
            (-1.5, "-1.5"),
            (0.1, "0.1"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e21, "1e+21"),
            (1e20, "100000000000000000000"),
            (123e-7, "0.0000123"),
            (1e-7, "1e-7"),
            (1.5e-7, "1.5e-7"),
            (5e-324, "5e-324"),
            (f64::MAX, "1.7976931348623157e+308"),
            (2f64.powi(53), "9007199254740992"),
            (f64::NAN, "NaN"),
            (f64::NEG_INFINITY, "-Infinity"),
            (1.0 / 3.0, "0.3333333333333333"),
        ];
        for (n, s) in cases {
            assert_eq!(number_to_string(*n), *s, "{n:e}");
        }
    }

    #[test]
    fn string_to_number_follows_the_string_numeric_grammar() {
        let nan = |s: &str| string_to_number(s).is_some_and(f64::is_nan);
        assert_eq!(string_to_number(" \n\u{FEFF}12\u{3000}"), Some(12.0));
        assert_eq!(string_to_number(""), Some(0.0));
        assert_eq!(string_to_number("0x1F"), Some(31.0));
        assert_eq!(string_to_number("0b101"), Some(5.0));
        assert_eq!(string_to_number(".5"), Some(0.5));
        assert_eq!(string_to_number("5."), Some(5.0));
        assert_eq!(string_to_number("-Infinity"), Some(f64::NEG_INFINITY));
        assert!(string_to_number("-0").is_some_and(|n| n == 0.0 && n.is_sign_negative()));
        for s in [
            "inf",
            "nan",
            "1_000",
            "-0x10",
            "0x",
            "1e",
            ".",
            "+-1",
            "Infinityx",
            "12px",
        ] {
            assert!(nan(s), "{s}");
        }
    }

    #[test]
    fn integer_conversions_wrap() {
        assert_eq!(to_int32(4_294_967_296.0 + 5.0), 5);
        assert_eq!(to_int32(2_147_483_648.0), i32::MIN);
        assert_eq!(to_int32(-1.9), -1);
        assert_eq!(to_uint32(-1.0), u32::MAX);
        assert_eq!(to_int32(f64::INFINITY), 0);
    }

    #[test]
    fn exponentiation_folds_only_engine_independent_results() {
        assert_eq!(exponentiate(2.0, 10.0), Some(1024.0));
        assert!(exponentiate(1.0, f64::INFINITY).is_some_and(f64::is_nan));
        assert_eq!(exponentiate(f64::NAN, 0.0), Some(1.0));
        assert_eq!(exponentiate(10.0, 0.5), None);
        assert_eq!(exponentiate(10.0, 30.0), None);
        assert!(exponentiate(-0.0, 3.0).is_some_and(|n| n == 0.0 && n.is_sign_negative()));
    }

    #[test]
    fn literals_never_name_a_binding() {
        assert_eq!(literal(&Value::Undefined), "(void 0)");
        assert_eq!(literal(&Value::Number(f64::NAN)), "(0/0)");
        assert_eq!(literal(&Value::Number(-0.0)), "(-0)");
        assert_eq!(literal(&Value::Number(-2.5)), "(-2.5)");
        assert_eq!(
            literal(&Value::String("a\"b</script>\u{2028}".into())),
            "'a\"b\\x3C/script>\\u2028'"
        );
    }
}
