//! `cron { ... }` blocks inside `pipeline!`.
//!
//! Each block declares a scheduled pipeline: Buildkite schedule metadata plus the
//! steps to upload when the schedule fires. A block without a `schedule` has no
//! Buildkite schedule; when it runs is up to the consumer. The block expands to a
//! `CronRegistration` submitted to `inventory`, so consumers can list every cron
//! without calling the function that contains the `pipeline!`.
//!
//! - this module parses the block;
//! - `schedule` validates cronlines;
//! - `fields` holds the generic `name: value` field-list parsing;
//! - `codegen` emits the registration.

mod codegen;
mod fields;
mod schedule;

use std::collections::HashSet;

use proc_macro2::TokenStream as TokenStream2;
use syn::parse::{ParseStream, Parser};
use syn::{Error, Ident, LitBool, LitStr, Token, braced, bracketed};

use crate::pipeline::parse_steps;
use crate::step_def::StepDef;
use fields::FieldSet;

/// A parsed `cron { ... }` block.
pub(crate) struct CronDef {
    key: LitStr,
    schedule: Option<LitStr>,
    branch: Option<LitStr>,
    enabled: bool,
    owner: Option<LitStr>,
    pub(crate) steps: Vec<StepDef>,
}

impl CronDef {
    fn parse_body(
        keyword: &Ident,
        content: ParseStream,
        custom_verbs: &[String],
    ) -> syn::Result<Self> {
        let mut builder = CronBuilder::new(custom_verbs);
        fields::parse_fields(content, &mut builder)?;
        builder.build(keyword)
    }
}

/// A `cron { ... }` block read but not yet parsed. Bodies are parsed once the whole
/// `pipeline!` is read, so `custom_verbs` declared after a block still apply to it.
pub(crate) struct UnparsedCron {
    keyword: Ident,
    body: TokenStream2,
}

impl UnparsedCron {
    /// Reads what follows the `cron` keyword: a braced block, not `cron: ...`.
    pub(crate) fn read(keyword: Ident, input: ParseStream) -> syn::Result<Self> {
        reject_colon(&keyword, input)?;
        let content;
        braced!(content in input);
        let body = content.parse()?;
        Ok(Self { keyword, body })
    }

    pub(crate) fn parse_all(
        crons: Vec<Self>,
        custom_verbs: &[String],
    ) -> syn::Result<Vec<CronDef>> {
        crons
            .into_iter()
            .map(|cron| cron.parse(custom_verbs))
            .collect()
    }

    fn parse(self, custom_verbs: &[String]) -> syn::Result<CronDef> {
        let keyword = &self.keyword;
        let parser = |content: ParseStream| CronDef::parse_body(keyword, content, custom_verbs);
        parser.parse2(self.body)
    }
}

fn reject_colon(keyword: &Ident, input: ParseStream) -> syn::Result<()> {
    if !input.peek(Token![:]) {
        return Ok(());
    }
    let message = "write `cron { ... }` without a colon; repeat the block for each schedule";
    Err(Error::new(keyword.span(), message))
}

/// Cron keys must be unique within one `pipeline!`.
pub(crate) fn reject_duplicate_keys(crons: &[CronDef]) -> syn::Result<()> {
    let mut keys = HashSet::new();
    match crons.iter().find(|cron| !keys.insert(cron.key.value())) {
        Some(cron) => Err(Error::new(
            cron.key.span(),
            format!("duplicate cron key: '{}'", cron.key.value()),
        )),
        None => Ok(()),
    }
}

/// Collects the fields of a `cron { ... }` block.
#[derive(Default)]
struct CronBuilder<'a> {
    custom_verbs: &'a [String],
    key: Option<LitStr>,
    schedule: Option<LitStr>,
    branch: Option<LitStr>,
    enabled: Option<bool>,
    owner: Option<LitStr>,
    steps: Option<Vec<StepDef>>,
}

impl FieldSet for CronBuilder<'_> {
    const KIND: &'static str = "cron";
    const FIELDS: &'static [&'static str] =
        &["key", "schedule", "branch", "enabled", "owner", "steps"];

    fn set(&mut self, field: &Ident, input: ParseStream) -> syn::Result<()> {
        match field.to_string().as_str() {
            "key" => self.key = Some(parse_key(input)?),
            "schedule" => self.schedule = Some(schedule::parse(input)?),
            "branch" => self.branch = Some(fields::parse_single_token(input, "branch")?),
            "enabled" => self.enabled = Some(input.parse::<LitBool>()?.value),
            "owner" => self.owner = Some(fields::parse_non_empty(input, "owner")?),
            "steps" => self.steps = Some(self.parse_step_list(input)?),
            _ => return Err(Self::unknown(field)),
        }
        Ok(())
    }
}

impl<'a> CronBuilder<'a> {
    fn new(custom_verbs: &'a [String]) -> Self {
        Self {
            custom_verbs,
            ..Self::default()
        }
    }

    fn parse_step_list(&self, input: ParseStream) -> syn::Result<Vec<StepDef>> {
        let content;
        bracketed!(content in input);
        parse_steps(&content, self.custom_verbs)
    }

    fn build(self, keyword: &Ident) -> syn::Result<CronDef> {
        let missing = |field| fields::missing(keyword.span(), "cron block", field);
        Ok(CronDef {
            key: self.key.ok_or_else(|| missing("key"))?,
            schedule: self.schedule,
            branch: self.branch,
            enabled: self.enabled.unwrap_or(true),
            owner: self.owner,
            steps: require_steps(keyword, self.steps)?,
        })
    }
}

fn require_steps(keyword: &Ident, steps: Option<Vec<StepDef>>) -> syn::Result<Vec<StepDef>> {
    let steps = steps.ok_or_else(|| fields::missing(keyword.span(), "cron block", "steps"))?;
    if steps.is_empty() {
        return Err(Error::new(
            keyword.span(),
            "cron block requires at least one step",
        ));
    }
    Ok(steps)
}

/// Keys end up in schedule labels and environment variables, so keep them simple.
fn parse_key(input: ParseStream) -> syn::Result<LitStr> {
    fields::parse_checked(input, is_simple_key, |key| {
        format!(
            "cron key `{key}` must start with a lowercase letter or digit and contain only lowercase letters, digits, `_` and `-`"
        )
    })
}

fn is_simple_key(key: &str) -> bool {
    let alphanumeric = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    key.starts_with(alphanumeric) && key.chars().all(|c| alphanumeric(c) || c == '_' || c == '-')
}

#[cfg(test)]
mod tests {
    use proc_macro2::{Span, TokenStream as TokenStream2};
    use quote::quote;
    use syn::Ident;
    use syn::parse::{ParseStream, Parser};

    use super::{CronDef, UnparsedCron};

    fn parse(body: TokenStream2) -> syn::Result<CronDef> {
        let cron = Ident::new("cron", Span::call_site());
        let read = |input: ParseStream| UnparsedCron::read(cron, input);
        read.parse2(quote! { { #body } })?.parse(&[])
    }

    #[test]
    fn parses_defaults() {
        let cron = parse(quote! {
            key: "nightly-1",
            schedule: " @daily ",
            steps: [command(cmd!("echo hi"))],
        })
        .unwrap();
        assert_eq!(cron.key.value(), "nightly-1");
        assert!(cron.enabled);
        assert!(cron.branch.is_none());
        assert!(cron.owner.is_none());
        assert_eq!(cron.steps.len(), 1);
        let registration = cron.registration(&quote! {}).to_string();
        assert!(
            registration.contains("schedule : Some (\"@daily\")"),
            "{registration}"
        );
    }

    #[test]
    fn schedule_is_optional() {
        let cron = parse(quote! { key: "on-commit", steps: [command(cmd!("echo hi"))] }).unwrap();
        let registration = cron.registration(&quote! {}).to_string();
        assert!(registration.contains("schedule : None"), "{registration}");
    }

    #[test]
    fn rejects_invalid_blocks() {
        let step = quote! { steps: [command(cmd!("echo hi"))] };
        for (body, expected) in [
            (
                quote! { schedule: "@daily", #step },
                "cron block requires `key`",
            ),
            (
                quote! { key: "a", schedule: "@daily" },
                "cron block requires `steps`",
            ),
            (
                quote! { key: "a", schedule: "@daily", steps: [] },
                "at least one step",
            ),
            (
                quote! { key: "a", key: "b", schedule: "@daily", #step },
                "duplicate cron field: key",
            ),
            (
                quote! { key: "a", schedule: "@daily", timezone: "UTC", #step },
                "unknown cron field: timezone",
            ),
            (
                quote! { key: "Nightly", schedule: "@daily", #step },
                "cron key `Nightly` must start",
            ),
            (
                quote! { key: "-a", schedule: "@daily", #step },
                "cron key `-a` must start",
            ),
            (
                quote! { key: "a", schedule: "*/5 * * * *", #step },
                "under 10 minutes",
            ),
            (
                quote! { key: "a", schedule: "@daily", branch: "", #step },
                "`branch` must be non-empty",
            ),
            (
                quote! { key: "a", schedule: "@daily", branch: "my branch", #step },
                "no whitespace",
            ),
            (
                quote! { key: "a", schedule: "@daily", owner: " ", #step },
                "`owner` must not be empty",
            ),
            (
                quote! { key: "a", schedule: "@daily", enabled: "no", #step },
                "expected boolean literal",
            ),
        ] {
            let error = parse(body)
                .err()
                .expect("expected a parse error")
                .to_string();
            assert!(
                error.contains(expected),
                "expected `{expected}`, got `{error}`"
            );
        }
    }
}
