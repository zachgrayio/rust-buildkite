//! Generic parsing of `name: value` field lists, such as a `cron { ... }` block.

use std::collections::HashSet;

use proc_macro2::Span;
use syn::parse::ParseStream;
use syn::{Error, Ident, LitStr, Token};

/// A block of comma-separated `name: value` fields, filled one field at a time.
pub(super) trait FieldSet {
    /// Block name used in error messages, e.g. `cron`.
    const KIND: &'static str;
    /// Accepted field names, listed when a field is unknown.
    const FIELDS: &'static [&'static str];

    /// Parses the value of `field` from `input`.
    fn set(&mut self, field: &Ident, input: ParseStream) -> syn::Result<()>;

    fn unknown(field: &Ident) -> Error {
        Error::new(
            field.span(),
            format!(
                "unknown {} field: {field}, expected one of: {}",
                Self::KIND,
                Self::FIELDS.join(", ")
            ),
        )
    }
}

/// Parses every field of `input` into `block`, rejecting repeated names.
pub(super) fn parse_fields<B: FieldSet>(input: ParseStream, block: &mut B) -> syn::Result<()> {
    let mut seen = HashSet::new();
    while !input.is_empty() {
        let field: Ident = input.parse()?;
        input.parse::<Token![:]>()?;
        reject_repeated::<B>(&mut seen, &field)?;
        block.set(&field, input)?;
        skip_comma(input)?;
    }
    Ok(())
}

fn reject_repeated<B: FieldSet>(seen: &mut HashSet<String>, field: &Ident) -> syn::Result<()> {
    if seen.insert(field.to_string()) {
        return Ok(());
    }
    Err(Error::new(
        field.span(),
        format!("duplicate {} field: {field}", B::KIND),
    ))
}

pub(super) fn skip_comma(input: ParseStream) -> syn::Result<()> {
    if input.peek(Token![,]) {
        input.parse::<Token![,]>()?;
    }
    Ok(())
}

/// Error for a required field that is absent from `block`.
pub(super) fn missing(span: Span, block: &str, field: &str) -> Error {
    Error::new(span, format!("{block} requires `{field}`"))
}

/// Parses a string literal, rejecting it with `message(value)` unless `valid(value)`.
pub(super) fn parse_checked(
    input: ParseStream,
    valid: impl Fn(&str) -> bool,
    message: impl FnOnce(&str) -> String,
) -> syn::Result<LitStr> {
    let lit: LitStr = input.parse()?;
    let value = lit.value();
    if valid(&value) {
        return Ok(lit);
    }
    Err(Error::new(lit.span(), message(&value)))
}

pub(super) fn parse_non_empty(input: ParseStream, field: &str) -> syn::Result<LitStr> {
    parse_checked(
        input,
        |value| !value.trim().is_empty(),
        |_| format!("`{field}` must not be empty"),
    )
}

pub(super) fn parse_single_token(input: ParseStream, field: &str) -> syn::Result<LitStr> {
    parse_checked(
        input,
        |value| !value.is_empty() && !value.contains(char::is_whitespace),
        |_| format!("`{field}` must be non-empty and contain no whitespace"),
    )
}
