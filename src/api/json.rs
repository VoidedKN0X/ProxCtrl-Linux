// SPDX-License-Identifier: GPL-3.0-only
//! Lenient readers for API answers (Json.kt). Every field is optional: a missing or oddly typed field
//! reads as None (or empty), never as a crash, so newer or older server versions keep working.

use serde_json::Value;

static NULL: Value = Value::Null;

pub trait J {
    /// A non-empty string (numbers and booleans as text too).
    fn s(&self, key: &str) -> Option<String>;
    /// A whole number (also from a decimal or a numeric string).
    fn i(&self, key: &str) -> Option<i64>;
    fn f(&self, key: &str) -> Option<f64>;
    fn b(&self, key: &str) -> Option<bool>;
    /// The object at `key`, or Null.
    fn o(&self, key: &str) -> &Value;
    /// The array at `key`, or empty.
    fn a(&self, key: &str) -> &[Value];
    /// This value's elements when it's an array (or empty).
    fn items(&self) -> &[Value];
}

fn as_s(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn as_i(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok().or_else(|| s.trim().parse::<f64>().ok().map(|f| f as i64)),
        _ => None,
    }
}

fn as_f(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

impl J for Value {
    fn s(&self, key: &str) -> Option<String> {
        self.get(key).and_then(as_s)
    }
    fn i(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(as_i)
    }
    fn f(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(as_f)
    }
    fn b(&self, key: &str) -> Option<bool> {
        match self.get(key)? {
            Value::Bool(b) => Some(*b),
            Value::String(s) => match s.to_lowercase().as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            },
            _ => None,
        }
    }
    fn o(&self, key: &str) -> &Value {
        match self.get(key) {
            Some(v @ Value::Object(_)) => v,
            _ => &NULL,
        }
    }
    fn a(&self, key: &str) -> &[Value] {
        match self.get(key) {
            Some(Value::Array(a)) => a,
            _ => &[],
        }
    }
    fn items(&self) -> &[Value] {
        match self {
            Value::Array(a) => a,
            _ => &[],
        }
    }
}

