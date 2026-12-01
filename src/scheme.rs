//
// SPDX-License-Identifier: MIT
// Copyright © Josep Bigorra <jjbigorra@gmail.com>

//! The value tree a settings file is read into.
//!
//! This is the boundary between "a settings language" and "a settings reader",
//! and it is deliberately a plain Rust enum with no interpreter behind it: the
//! reader in [`crate::settings`] is a pure function over these values, so it can
//! be tested without starting Guile, and a build without the `guile` feature
//! still knows what a settings file is — it just has no producer for it.
//!
//! The walk stops at these shapes on purpose: a settings file is user input, and
//! a decoder that reads everything through this enum cannot reach an object the
//! reader does not understand.

/// One value from a settings file, as far as the reader may need it.
#[derive(Debug, Clone, PartialEq)]
pub enum SchemeValue {
    Bool(bool),
    Integer(i64),
    Number(f64),
    Text(String),
    Symbol(String),
    List(Vec<SchemeValue>),
    Alist(Vec<(String, SchemeValue)>),
    Other,
}

/// A short description of a value, for a warning that names what it was.
pub fn describe(value: &SchemeValue) -> &'static str {
    match value {
        SchemeValue::Bool(_) => "a boolean",
        SchemeValue::Integer(_) | SchemeValue::Number(_) => "a number",
        SchemeValue::Text(_) => "a string",
        SchemeValue::Symbol(_) => "a symbol",
        SchemeValue::List(_) => "a list",
        SchemeValue::Alist(_) => "an alist",
        SchemeValue::Other => "an unsupported value",
    }
}
