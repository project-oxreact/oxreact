// SPDX-License-Identifier: MIT
//! The JavaScript values a compiled root can hold, with the ECMAScript
//! conversions its operators need. Only primitives, arrays and plain data
//! objects exist: no getters, prototypes, proxies or host objects, which is
//! what makes every operation here free of user-defined effects.

use std::fmt::Write as _;
use std::rc::Rc;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug)]
pub enum Value {
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(Rc<str>),
    /// Arrays and objects carry identity: `Rc::ptr_eq` is `Object.is`.
    Array(Rc<Vec<Value>>),
    Object(Rc<Vec<(String, Value)>>),
}

/// A portable literal: the IR's constants and initial states. Loading one
/// allocates fresh identities, once per program instance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", content = "v", rename_all = "lowercase")]
pub enum Lit {
    Undefined,
    Null,
    Bool(bool),
    /// Non-finite numbers and -0 serialize as strings: "NaN", "Infinity",
    /// "-Infinity" and "-0".
    Num(#[serde(with = "num")] f64),
    Str(String),
    Array(Vec<Lit>),
    Object(Vec<(String, Lit)>),
}

mod num {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
        if v.is_nan() {
            s.serialize_str("NaN")
        } else if v.is_infinite() {
            s.serialize_str(if *v > 0.0 { "Infinity" } else { "-Infinity" })
        } else if *v == 0.0 && v.is_sign_negative() {
            s.serialize_str("-0")
        } else {
            s.serialize_f64(*v)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Repr {
            N(f64),
            S(String),
        }
        match Repr::deserialize(d)? {
            Repr::N(n) => Ok(n),
            Repr::S(s) => match s.as_str() {
                "NaN" => Ok(f64::NAN),
                "Infinity" => Ok(f64::INFINITY),
                "-Infinity" => Ok(f64::NEG_INFINITY),
                "-0" => Ok(-0.0),
                _ => Err(serde::de::Error::custom("unknown number spelling")),
            },
        }
    }
}

impl Lit {
    pub fn to_value(&self) -> Value {
        match self {
            Lit::Undefined => Value::Undefined,
            Lit::Null => Value::Null,
            Lit::Bool(b) => Value::Bool(*b),
            Lit::Num(n) => Value::Num(*n),
            Lit::Str(s) => Value::Str(s.as_str().into()),
            Lit::Array(items) => Value::Array(Rc::new(items.iter().map(Lit::to_value).collect())),
            Lit::Object(props) => Value::Object(Rc::new(
                props
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_value()))
                    .collect(),
            )),
        }
    }

    pub fn depth(&self) -> usize {
        match self {
            Lit::Array(items) => 1 + items.iter().map(Lit::depth).max().unwrap_or(0),
            Lit::Object(props) => 1 + props.iter().map(|(_, v)| v.depth()).max().unwrap_or(0),
            _ => 0,
        }
    }
}

impl Value {
    pub fn str(text: &str) -> Value {
        Value::Str(text.into())
    }

    /// Converts back to a literal; used for compile-time constant folding.
    pub fn to_lit(&self) -> Lit {
        match self {
            Value::Undefined => Lit::Undefined,
            Value::Null => Lit::Null,
            Value::Bool(b) => Lit::Bool(*b),
            Value::Num(n) => Lit::Num(*n),
            Value::Str(s) => Lit::Str(s.to_string()),
            Value::Array(items) => Lit::Array(items.iter().map(Value::to_lit).collect()),
            Value::Object(props) => {
                Lit::Object(props.iter().map(|(k, v)| (k.clone(), v.to_lit())).collect())
            }
        }
    }

    pub fn truthy(&self) -> bool {
        match self {
            Value::Undefined | Value::Null => false,
            Value::Bool(b) => *b,
            Value::Num(n) => !(*n == 0.0 || n.is_nan()),
            Value::Str(s) => !s.is_empty(),
            Value::Array(_) | Value::Object(_) => true,
        }
    }

    pub fn is_nullish(&self) -> bool {
        matches!(self, Value::Undefined | Value::Null)
    }

    /// ECMAScript ToString. Arrays join with commas; objects have no
    /// user-defined toString in this value model.
    pub fn to_js_string(&self) -> String {
        match self {
            Value::Undefined => "undefined".into(),
            Value::Null => "null".into(),
            Value::Bool(b) => if *b { "true" } else { "false" }.into(),
            Value::Num(n) => number_to_string(*n),
            Value::Str(s) => s.to_string(),
            Value::Array(items) => {
                let mut out = String::new();
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    if !item.is_nullish() {
                        out.push_str(&item.to_js_string());
                    }
                }
                out
            }
            Value::Object(_) => "[object Object]".into(),
        }
    }

    /// ToPrimitive for this value model: arrays and objects become strings.
    fn to_primitive(&self) -> Value {
        match self {
            Value::Array(_) | Value::Object(_) => Value::Str(self.to_js_string().into()),
            other => other.clone(),
        }
    }

    pub fn to_number(&self) -> f64 {
        match self {
            Value::Undefined => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(b) => f64::from(u8::from(*b)),
            Value::Num(n) => *n,
            Value::Str(s) => string_to_number(s),
            Value::Array(_) | Value::Object(_) => self.to_primitive().to_number(),
        }
    }

    pub fn strict_equals(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Num(a), Value::Num(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Array(a), Value::Array(b)) => Rc::ptr_eq(a, b),
            (Value::Object(a), Value::Object(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// `Object.is`, which React uses to bail out of a state update.
    pub fn same_value(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Num(a), Value::Num(b)) => {
                (a.is_nan() && b.is_nan())
                    || (a == b && a.is_sign_negative() == b.is_sign_negative())
            }
            _ => self.strict_equals(other),
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Undefined => "undefined",
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Num(_) => "number",
            Value::Str(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        }
    }
}

/// `a + b`: string concatenation if either primitive is a string.
pub fn add(a: &Value, b: &Value) -> Value {
    let (a, b) = (a.to_primitive(), b.to_primitive());
    if matches!(a, Value::Str(_)) || matches!(b, Value::Str(_)) {
        let mut s = a.to_js_string();
        s.push_str(&b.to_js_string());
        Value::Str(s.into())
    } else {
        Value::Num(a.to_number() + b.to_number())
    }
}

/// The abstract relational comparison `a < b`; `None` is undefined (NaN).
pub fn less_than(a: &Value, b: &Value) -> Option<bool> {
    let (a, b) = (a.to_primitive(), b.to_primitive());
    if let (Value::Str(x), Value::Str(y)) = (&a, &b) {
        return Some(x.encode_utf16().lt(y.encode_utf16()));
    }
    let (x, y) = (a.to_number(), b.to_number());
    if x.is_nan() || y.is_nan() {
        None
    } else {
        Some(x < y)
    }
}

pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn is_js_whitespace(c: char) -> bool {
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

/// StringToNumber (ECMA-262 §7.1.4.1.1).
pub fn string_to_number(s: &str) -> f64 {
    let t = s.trim_matches(is_js_whitespace);
    if t.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = t.strip_prefix(prefix) {
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return f64::NAN;
            }
            return digits.chars().fold(0.0, |acc, c| {
                acc * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0))
            });
        }
    }
    let unsigned = t.strip_prefix(['+', '-']).unwrap_or(t);
    if unsigned == "Infinity" {
        return if t.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    // StrDecimalLiteral: digits [. digits] [e[+-]digits], or . digits.
    let bytes = unsigned.as_bytes();
    let mut i = 0;
    let int_digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    i += int_digits;
    let mut frac_digits = 0;
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        frac_digits = bytes[i..].iter().take_while(|b| b.is_ascii_digit()).count();
        i += frac_digits;
    }
    if int_digits + frac_digits == 0 {
        return f64::NAN;
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let exp_digits = bytes[i..].iter().take_while(|b| b.is_ascii_digit()).count();
        if exp_digits == 0 {
            return f64::NAN;
        }
        i += exp_digits;
    }
    if i != bytes.len() {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

/// Number::toString(10) (ECMA-262 §6.1.6.1.20), from Rust's shortest
/// round-trip digits.
pub fn number_to_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n == 0.0 {
        return "0".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if n < 0.0 {
        return format!("-{}", number_to_string(-n));
    }
    let sci = format!("{n:e}");
    let (mantissa, exp) = sci
        .split_once('e')
        .expect("LowerExp always has an exponent");
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let e: i32 = exp.parse().expect("LowerExp exponent is an integer");
    let k = digits.len() as i32;
    let n_exp = e + 1;
    let mut out = String::new();
    if k <= n_exp && n_exp <= 21 {
        out.push_str(&digits);
        out.extend(std::iter::repeat_n('0', (n_exp - k) as usize));
    } else if 0 < n_exp && n_exp <= 21 {
        out.push_str(&digits[..n_exp as usize]);
        out.push('.');
        out.push_str(&digits[n_exp as usize..]);
    } else if -6 < n_exp && n_exp <= 0 {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', (-n_exp) as usize));
        out.push_str(&digits);
    } else {
        out.push_str(&digits[..1]);
        if k > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let _ = write!(
            out,
            "e{}{}",
            if n_exp > 0 { '+' } else { '-' },
            (n_exp - 1).abs()
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_print_like_javascript() {
        let cases = [
            (0.0, "0"),
            (-0.0, "0"),
            (1.0, "1"),
            (-5.0, "-5"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1.0 / 3.0, "0.3333333333333333"),
            (123.456, "123.456"),
            (1e21, "1e+21"),
            (1e20, "100000000000000000000"),
            (123e-20, "1.23e-18"),
            (0.000001, "0.000001"),
            (0.0000001, "1e-7"),
            (f64::NAN, "NaN"),
            (f64::NEG_INFINITY, "-Infinity"),
            (2.5e-7, "2.5e-7"),
            (1.5e300, "1.5e+300"),
        ];
        for (n, s) in cases {
            assert_eq!(number_to_string(n), s, "{n:?}");
        }
    }

    #[test]
    fn strings_convert_like_javascript() {
        for (s, n) in [
            ("", 0.0),
            ("  12  ", 12.0),
            ("0x1F", 31.0),
            ("1e3", 1000.0),
            (".5", 0.5),
            ("5.", 5.0),
            ("-Infinity", f64::NEG_INFINITY),
        ] {
            assert_eq!(string_to_number(s), n, "{s:?}");
        }
        for s in [
            "abc", "1e", "infinity", "inf", "NaN", "0x", "+0x10", "1 2", "--1",
        ] {
            assert!(string_to_number(s).is_nan(), "{s:?}");
        }
    }

    #[test]
    fn plus_and_comparison_follow_coercion() {
        assert_eq!(add(&Value::Num(1.0), &Value::str("2")).to_js_string(), "12");
        assert_eq!(
            add(&Value::Bool(true), &Value::Num(1.0)).to_js_string(),
            "2"
        );
        assert_eq!(add(&Value::Null, &Value::Num(1.0)).to_js_string(), "1");
        assert!(
            add(&Value::Undefined, &Value::Num(1.0))
                .to_number()
                .is_nan()
        );
        let arr = Value::Array(Rc::new(vec![Value::Num(1.0), Value::Null, Value::str("x")]));
        assert_eq!(add(&arr, &Value::Num(1.0)).to_js_string(), "1,,x1");
        assert_eq!(less_than(&Value::str("10"), &Value::str("9")), Some(true));
        assert_eq!(less_than(&Value::str("10"), &Value::Num(9.0)), Some(false));
        assert_eq!(less_than(&Value::Num(f64::NAN), &Value::Num(1.0)), None);
    }

    #[test]
    fn same_value_distinguishes_zero_and_nan() {
        assert!(Value::Num(f64::NAN).same_value(&Value::Num(f64::NAN)));
        assert!(!Value::Num(0.0).same_value(&Value::Num(-0.0)));
        assert!(Value::Num(0.0).strict_equals(&Value::Num(-0.0)));
        let a = Value::Array(Rc::new(vec![]));
        assert!(a.same_value(&a.clone()));
        assert!(!a.same_value(&Value::Array(Rc::new(vec![]))));
    }

    #[test]
    fn literals_round_trip_through_json() {
        let lit = Lit::Array(vec![
            Lit::Num(-0.0),
            Lit::Num(f64::NAN),
            Lit::Num(1.5),
            Lit::Str("a".into()),
        ]);
        let json = serde_json::to_string(&lit).unwrap();
        let back: Lit = serde_json::from_str(&json).unwrap();
        match back {
            Lit::Array(items) => {
                assert!(matches!(items[0], Lit::Num(z) if z == 0.0 && z.is_sign_negative()));
                assert!(matches!(items[1], Lit::Num(n) if n.is_nan()));
            }
            _ => panic!("array expected"),
        }
    }
}
