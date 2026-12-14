//! Proc macros for type-safe Buildkite pipeline DSL
//!
//! This crate provides the `pipeline!` macro for declaratively defining
//! Buildkite pipelines with compile-time validation.
//!
//! Shell commands are validated using [bashrs](https://docs.rs/bashrs) for
//! proper parsing and linting at compile time.
//!
//! Bazel commands (with the `bazel` feature) are validated using Bazel's
//! Build Event Protocol (BEP) for target existence and verb-target
//! compatibility checks.
//!
//! Skipping Compile-Time Validation
//!
//! Set `BUILDKITE_SKIP_COMPTIME_VALIDATION=1` to skip all compile-time checks.
//! Runtime validation is still performed when the pipeline binary runs.

#![allow(clippy::unused_enumerate_index)]

#[cfg(feature = "bazel")]
mod bazel;

#[cfg(feature = "bazel")]
use rust_buildkite_bep as bep;

#[cfg(feature = "bazel")]
mod debug;

#[cfg(feature = "bazel")]
mod targets;

mod buildkite_conditional;
mod cron;

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{ToTokens, quote};
use std::collections::HashSet;
#[cfg(feature = "bazel")]
use std::sync::atomic::{AtomicBool, Ordering};
use syn::spanned::Spanned;
use syn::{
    Error, Ident, LitStr, Result, Token, braced, bracketed,
    parse::{Parse, ParseStream, Parser, discouraged::Speculative},
    parse_macro_input,
    punctuated::Punctuated,
};

#[cfg(feature = "bazel")]
static WARNED_NO_WORKSPACE: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "bazel")]
fn warn_no_workspace_once() {
    if !WARNED_NO_WORKSPACE.swap(true, Ordering::Relaxed) {
        eprintln!("warning: Bazel workspace not found, skipping compile-time validation.");
    }
}

/// Check if compile-time validation should be skipped.
/// Set BUILDKITE_SKIP_COMPTIME_VALIDATION=1 to skip all compile-time checks
/// while preserving runtime validation. Useful for Bazel builds where
/// file paths aren't available at compile time.
fn should_skip_comptime_validation() -> bool {
    std::env::var("BUILDKITE_SKIP_COMPTIME_VALIDATION").is_ok()
}

const SHELL_BUILTINS: &[&str] = &[
    // nb: POSIX builtins
    ".",
    ":",
    "[",
    "alias",
    "bg",
    "cd",
    "command",
    "eval",
    "exec",
    "exit",
    "export",
    "fc",
    "fg",
    "getopts",
    "hash",
    "jobs",
    "kill",
    "newgrp",
    "pwd",
    "read",
    "readonly",
    "return",
    "set",
    "shift",
    "source",
    "test",
    "times",
    "trap",
    "type",
    "ulimit",
    "umask",
    "unalias",
    "unset",
    "wait",
    // nb: bash builtins because we always force bash. need to extend this if
    // support for other shells is added.
    "bind",
    "builtin",
    "caller",
    "compgen",
    "complete",
    "compopt",
    "declare",
    "dirs",
    "disown",
    "enable",
    "help",
    "history",
    "let",
    "local",
    "logout",
    "mapfile",
    "popd",
    "printf",
    "pushd",
    "readarray",
    "shopt",
    "suspend",
    "typeset",
];

/// Expand known expect_env keywords to their literal values.
/// These are recognized by the macro and expanded inline.
fn expand_known_env_list(ident: &str) -> Option<&'static [&'static str]> {
    match ident {
        "SHELL_ENV" => Some(&[
            "HOME", "PATH", "USER", "SHELL", "PWD", "OLDPWD", "TERM", "HOSTNAME", "LANG", "LC_ALL",
            "TZ", "TMPDIR",
        ]),
        "BUILDKITE_ENV" => Some(&[
            "BUILDKITE",
            "BUILDKITE_AGENT_ID",
            "BUILDKITE_AGENT_NAME",
            "BUILDKITE_BRANCH",
            "BUILDKITE_BUILD_AUTHOR",
            "BUILDKITE_BUILD_AUTHOR_EMAIL",
            "BUILDKITE_BUILD_CHECKOUT_PATH",
            "BUILDKITE_BUILD_CREATOR",
            "BUILDKITE_BUILD_CREATOR_EMAIL",
            "BUILDKITE_BUILD_ID",
            "BUILDKITE_BUILD_NUMBER",
            "BUILDKITE_BUILD_URL",
            "BUILDKITE_COMMAND",
            "BUILDKITE_COMMAND_EXIT_STATUS",
            "BUILDKITE_COMMIT",
            "BUILDKITE_GROUP_ID",
            "BUILDKITE_GROUP_KEY",
            "BUILDKITE_GROUP_LABEL",
            "BUILDKITE_JOB_ID",
            "BUILDKITE_LABEL",
            "BUILDKITE_MESSAGE",
            "BUILDKITE_ORGANIZATION_ID",
            "BUILDKITE_ORGANIZATION_SLUG",
            "BUILDKITE_PARALLEL_JOB",
            "BUILDKITE_PARALLEL_JOB_COUNT",
            "BUILDKITE_PIPELINE_DEFAULT_BRANCH",
            "BUILDKITE_PIPELINE_ID",
            "BUILDKITE_PIPELINE_NAME",
            "BUILDKITE_PIPELINE_SLUG",
            "BUILDKITE_PULL_REQUEST",
            "BUILDKITE_PULL_REQUEST_BASE_BRANCH",
            "BUILDKITE_PULL_REQUEST_DRAFT",
            "BUILDKITE_PULL_REQUEST_REPO",
            "BUILDKITE_REBUILT_FROM_BUILD_ID",
            "BUILDKITE_REBUILT_FROM_BUILD_NUMBER",
            "BUILDKITE_REPO",
            "BUILDKITE_RETRY_COUNT",
            "BUILDKITE_SOURCE",
            "BUILDKITE_STEP_ID",
            "BUILDKITE_STEP_KEY",
            "BUILDKITE_TAG",
            "BUILDKITE_TIMEOUT",
            "BUILDKITE_TRIGGERED_FROM_BUILD_ID",
            "BUILDKITE_TRIGGERED_FROM_BUILD_NUMBER",
            "BUILDKITE_TRIGGERED_FROM_BUILD_PIPELINE_SLUG",
            "CI",
        ]),
        "CI_ENV" => Some(&["CI", "CI_BUILD_NUMBER", "CI_COMMIT_SHA", "CI_BRANCH"]),
        _ => None,
    }
}

/// Discover all environment variables on the host machine at compile time.
/// This provides the default expect_env list.
fn discover_host_env_vars() -> HashSet<String> {
    std::env::vars().map(|(k, _)| k).collect()
}

/// Discover all executable commands in the host machine's PATH at compile time,
/// plus shell builtins. This provides the default allowed_commands list.
fn discover_host_path_commands() -> HashSet<String> {
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    let mut commands = HashSet::new();
    for builtin in SHELL_BUILTINS {
        commands.insert((*builtin).to_string());
    }

    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(':') {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_file() {
                        #[cfg(unix)]
                        {
                            if let Ok(metadata) = path.metadata() {
                                let mode = metadata.permissions().mode();
                                if mode & 0o111 != 0
                                    && let Some(name) = path.file_name()
                                    && let Some(name_str) = name.to_str()
                                {
                                    commands.insert(name_str.to_string());
                                }
                            }
                        }
                        #[cfg(not(unix))]
                        {
                            if let Some(name) = path.file_name()
                                && let Some(name_str) = name.to_str()
                            {
                                commands.insert(name_str.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    commands
}

/// Strip the `r#` prefix from raw identifiers.
/// This allows users to write `r#if` or `r#async` to use Rust keywords as field names.
fn strip_raw_ident(s: &str) -> &str {
    s.strip_prefix("r#").unwrap_or(s)
}

/// Represents a nested value that can be a literal, object, or array.
/// Used for parsing complex fields like retry, plugins, build, etc.
#[derive(Clone)]
enum NestedValue {
    String(String),
    Int(i64),
    Bool(bool),
    Object(Vec<(String, NestedValue)>),
    Array(Vec<NestedValue>),
}

/// Grammar shared by every "arbitrary nested value" type in this DSL -> NestedValue (fully
/// generic values used for env, retry, build, etc.) and PluginConfigValue (the same
/// grammar, plus one extra production for embedded Buildkite steps; see its doc comment).
trait ValueGrammar: Sized {
    fn from_string(s: String) -> Self;
    fn from_int(i: i64) -> Self;
    fn from_bool(b: bool) -> Self;
    fn from_object(pairs: Vec<(String, Self)>) -> Self;
    fn from_array(items: Vec<Self>) -> Self;
    fn try_parse_extension(input: ParseStream) -> Result<Option<Self>> {
        let _ = input;
        Ok(None)
    }
}

fn parse_value<T: ValueGrammar>(input: ParseStream) -> Result<T> {
    if let Some(value) = T::try_parse_extension(input)? {
        return Ok(value);
    }
    if input.peek(syn::token::Brace) {
        let content;
        braced!(content in input);
        let mut pairs = Vec::new();
        while !content.is_empty() {
            let key = if content.peek(LitStr) {
                let lit: LitStr = content.parse()?;
                lit.value()
            } else {
                let ident: Ident = content.parse()?;
                // Strip r# prefix for raw identifiers (e.g., r#if -> if)
                strip_raw_ident(&ident.to_string()).to_string()
            };
            content.parse::<Token![:]>()?;
            let value = parse_value::<T>(&content)?;
            pairs.push((key, value));
            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        }
        Ok(T::from_object(pairs))
    } else if input.peek(syn::token::Bracket) {
        let content;
        bracketed!(content in input);
        let mut items = Vec::new();
        while !content.is_empty() {
            items.push(parse_value::<T>(&content)?);
            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        }
        Ok(T::from_array(items))
    } else if input.peek(LitStr) {
        let lit: LitStr = input.parse()?;
        Ok(T::from_string(lit.value()))
    } else if input.peek(syn::LitInt) {
        let lit: syn::LitInt = input.parse()?;
        Ok(T::from_int(lit.base10_parse()?))
    } else if input.peek(syn::LitBool) {
        let lit: syn::LitBool = input.parse()?;
        Ok(T::from_bool(lit.value()))
    } else if input.peek(Ident) {
        let ident: Ident = input.parse()?;
        match ident.to_string().as_str() {
            "true" => Ok(T::from_bool(true)),
            "false" => Ok(T::from_bool(false)),
            other => Ok(T::from_string(other.to_string())),
        }
    } else {
        Err(Error::new(
            input.span(),
            "expected value (string, number, bool, object, or array)",
        ))
    }
}

impl ValueGrammar for NestedValue {
    fn from_string(s: String) -> Self {
        NestedValue::String(s)
    }
    fn from_int(i: i64) -> Self {
        NestedValue::Int(i)
    }
    fn from_bool(b: bool) -> Self {
        NestedValue::Bool(b)
    }
    fn from_object(pairs: Vec<(String, Self)>) -> Self {
        NestedValue::Object(pairs)
    }
    fn from_array(items: Vec<Self>) -> Self {
        NestedValue::Array(items)
    }
}

impl NestedValue {
    /// Parse a nested value from a ParseStream
    fn parse(input: ParseStream) -> Result<Self> {
        parse_value(input)
    }

    /// Convert to a serde_json::Value TokenStream
    fn to_json_tokens(&self) -> TokenStream2 {
        match self {
            NestedValue::String(s) => {
                quote! { ::rust_buildkite::serde_json::Value::String(#s.to_string()) }
            }
            NestedValue::Int(i) => {
                quote! { ::rust_buildkite::serde_json::Value::Number(::rust_buildkite::serde_json::Number::from(#i)) }
            }
            NestedValue::Bool(b) => {
                quote! { ::rust_buildkite::serde_json::Value::Bool(#b) }
            }
            NestedValue::Object(pairs) => {
                let inserts: Vec<TokenStream2> = pairs
                    .iter()
                    .map(|(k, v)| {
                        let value_tokens = v.to_json_tokens();
                        quote! { __obj.insert(#k.to_string(), #value_tokens); }
                    })
                    .collect();
                quote! {
                    {
                        let mut __obj = ::rust_buildkite::serde_json::Map::new();
                        #(#inserts)*
                        ::rust_buildkite::serde_json::Value::Object(__obj)
                    }
                }
            }
            NestedValue::Array(items) => {
                let item_tokens: Vec<TokenStream2> =
                    items.iter().map(|v| v.to_json_tokens()).collect();
                quote! {
                    ::rust_buildkite::serde_json::Value::Array(vec![#(#item_tokens),*])
                }
            }
        }
    }
}

enum PluginConfigValue {
    String(String),
    Int(i64),
    Bool(bool),
    Object(Vec<(String, PluginConfigValue)>),
    Array(Vec<PluginConfigValue>),
    Step(Box<CommandStepDef>),
    Spread(Box<syn::Expr>),
}

impl ValueGrammar for PluginConfigValue {
    fn from_string(s: String) -> Self {
        PluginConfigValue::String(s)
    }
    fn from_int(i: i64) -> Self {
        PluginConfigValue::Int(i)
    }
    fn from_bool(b: bool) -> Self {
        PluginConfigValue::Bool(b)
    }
    fn from_object(pairs: Vec<(String, Self)>) -> Self {
        PluginConfigValue::Object(pairs)
    }
    fn from_array(items: Vec<Self>) -> Self {
        PluginConfigValue::Array(items)
    }

    /// Tries to parse a non-empty { ... } as an embedded `CommandStepDef`.
    /// If it does not fully match a command step, the input is left untouched and
    /// parsed as a regular plugin config object.
    fn try_parse_extension(input: ParseStream) -> Result<Option<Self>> {
        if !input.peek(syn::token::Brace) {
            return Ok(None);
        }
        let is_non_empty = {
            let fork = input.fork();
            let content;
            braced!(content in fork);
            !content.is_empty()
        };
        if !is_non_empty {
            return Ok(None);
        }
        let fork = input.fork();
        match StepDef::parse_command_object_literal(&fork, &[]) {
            Ok(StepDef::Command(cmd_step_def)) if !cmd_step_def.commands.is_empty() => {
                input.advance_to(&fork);
                Ok(Some(PluginConfigValue::Step(Box::new(cmd_step_def))))
            }
            Ok(_) | Err(_) => Ok(None),
        }
    }
}

impl PluginConfigValue {
    /// Parses a plugin config value using the shared value grammar.
    fn parse(input: ParseStream) -> Result<Self> {
        parse_value(input)
    }

    /// Parses a plugin list item: either `..expr` (spread) or a regular plugin config value.
    fn parse_list_item(input: ParseStream) -> Result<Self> {
        if input.peek(Token![..]) {
            input.parse::<Token![..]>()?;
            let expr: syn::Expr = input.parse()?;
            Ok(PluginConfigValue::Spread(Box::new(expr)))
        } else {
            Self::parse(input)
        }
    }

    /// Emits statements pushing this plugin (or extending from a spread) into `__plugins_array`.
    fn to_push_tokens(
        &self,
        default_plugins: &[PluginConfigValue],
        #[cfg_attr(not(feature = "bazel"), allow(unused_variables))]
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        match self {
            PluginConfigValue::Spread(expr) => quote! {
                __plugins_array.extend(
                    (#expr).into_iter().map(|__p| {
                        ::rust_buildkite::serde_json::to_value(__p).expect("invalid plugin")
                    })
                );
            },
            other => {
                let val = other.to_json_tokens(default_plugins, bazel_config);
                quote! { __plugins_array.push(#val); }
            }
        }
    }

    /// Converts the plugin config value to JSON tokens.
    fn to_json_tokens(
        &self,
        default_plugins: &[PluginConfigValue],
        #[cfg_attr(not(feature = "bazel"), allow(unused_variables))]
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        match self {
            PluginConfigValue::String(s) => {
                quote! { ::rust_buildkite::serde_json::Value::String(#s.to_string()) }
            }
            PluginConfigValue::Int(i) => {
                quote! { ::rust_buildkite::serde_json::Value::Number(::rust_buildkite::serde_json::Number::from(#i)) }
            }
            PluginConfigValue::Bool(b) => {
                quote! { ::rust_buildkite::serde_json::Value::Bool(#b) }
            }
            PluginConfigValue::Object(pairs) => {
                let inserts: Vec<TokenStream2> = pairs
                    .iter()
                    .map(|(k, v)| {
                        let value_tokens = v.to_json_tokens(default_plugins, bazel_config);
                        quote! { __obj.insert(#k.to_string(), #value_tokens); }
                    })
                    .collect();
                quote! {
                    {
                        let mut __obj = ::rust_buildkite::serde_json::Map::new();
                        #(#inserts)*
                        ::rust_buildkite::serde_json::Value::Object(__obj)
                    }
                }
            }
            PluginConfigValue::Array(items) => {
                let item_tokens: Vec<TokenStream2> = items
                    .iter()
                    .map(|v| v.to_json_tokens(default_plugins, bazel_config))
                    .collect();
                quote! {
                    ::rust_buildkite::serde_json::Value::Array(vec![#(#item_tokens),*])
                }
            }
            PluginConfigValue::Step(step) => {
                step.to_embedded_json_tokens(default_plugins, bazel_config)
            }
            PluginConfigValue::Spread(_) => {
                unreachable!("PluginConfigValue::Spread is only valid as a plugin list item")
            }
        }
    }
}

/// A declarative macro for building type-safe Buildkite pipelines.
///
/// # Example
///
/// ```ignore
/// use rust_buildkite::pipeline;
///
/// let p = pipeline! {
///     env: { CI: "true" },
///     expect_env: [SHELL_ENV, BUILDKITE_ENV],
///     steps: [
///         command(cmd!("echo hello")).label("Say Hello").key("hello"),
///         command(cmd!("npm test")).label("Tests").key("tests").depends_on("hello"),
///         wait,
///         block("Deploy to Production?"),
///         command(cmd!("./deploy.sh")).depends_on("tests")
///     ]
/// };
/// ```
///
/// # Scheduled pipelines
///
/// Each `cron { ... }` block (no colon, repeatable) registers a
/// `rust_buildkite::CronRegistration`. Its pipeline runs the block's steps with the
/// top-level settings (`env`, `agents`, `notify`, ...). The steps aren't added to the
/// returned pipeline. Cron steps take `env` and are checked against `env` and
/// `expect_env` like any other step.
///
/// ```ignore
/// let p = pipeline! {
///     cron {
///         key: "nightly",
///         schedule: "0 3 * * * Europe/Bucharest",
///         steps: [command(cmd!("./nightly.sh"))],
///     },
///     steps: [command(cmd!("echo hello"))]
/// };
/// ```
fn allow_internal_json(tokens: TokenStream2) -> TokenStream {
    quote! {
        {
            #[allow(clippy::disallowed_types, clippy::disallowed_macros)]
            {
                #tokens
            }
        }
    }
    .into()
}

#[proc_macro]
pub fn pipeline(input: TokenStream) -> TokenStream {
    let pipeline_def = parse_macro_input!(input as PipelineDef);

    match pipeline_def.generate() {
        Ok(tokens) => allow_internal_json(tokens),
        Err(err) => err.to_compile_error().into(),
    }
}

/// Like [`pipeline!`], but skips static `depends_on` key validation so an uploaded fragment can
/// depend on steps defined in the outer pipeline.
#[proc_macro]
pub fn pipeline_fragment(input: TokenStream) -> TokenStream {
    let pipeline_def = parse_macro_input!(input as PipelineDef);

    match pipeline_def.generate_fragment() {
        Ok(tokens) => allow_internal_json(tokens),
        Err(err) => err.to_compile_error().into(),
    }
}

/// Declaratively builds a `rust_buildkite::InlineUpload` for mid-build dynamic uploads.
///
/// Accepts all [`pipeline!`] fields (skipping static `depends_on` key checks so uploaded steps
/// can depend on steps in the outer pipeline), plus optional inline-upload fields:
/// - `group: <expr>` — folds uploaded steps into an existing keyless Buildkite group
/// - `when: { command: <expr>, status: <expr>, reuse_step?: <expr>, on_reuse_failure?: <expr>, on_upload_failure?: <expr>, check_label?: <expr> }` — gates the upload on a command's exit status and optional step reuse
#[proc_macro]
pub fn inline_upload(input: TokenStream) -> TokenStream {
    let pipeline_def = parse_macro_input!(input as PipelineDef);

    match pipeline_def.generate_inline_upload() {
        Ok(tokens) => allow_internal_json(tokens),
        Err(err) => err.to_compile_error().into(),
    }
}

/// Composable step fragment macro returning `Vec<rust_buildkite::Step>`.
///
/// Accepts either a bare list of step items (`command { ... }`, `group { ... }`, `if ... { ... }`,
/// `for ... { ... }`, `..splice`) or `pipeline!`-style header fields (`default_plugins`,
/// `allowed_commands`, `additional_commands`, `expect_env`, `expect_paths`, `env`, `steps: [...]`).
/// Runs the same compile-time `cmd!`, `bazel!`, `r#if`, path, and env validation as `pipeline!`.
#[proc_macro]
pub fn steps(input: TokenStream) -> TokenStream {
    let fragment = parse_macro_input!(input as StepsFragmentDef);
    match fragment.generate() {
        Ok(tokens) => allow_internal_json(tokens),
        Err(err) => err.to_compile_error().into(),
    }
}

/// Declaratively builds a single `rust_buildkite::Step`.
///
/// Accepts either a single step item (`command { ... }`, `group { ... }`, `block { ... }`,
/// `wait`, `input { ... }`, `trigger { ... }`) or `pipeline!`-style header fields
/// (`default_plugins`, `allowed_commands`, `additional_commands`, `expect_env`, `expect_paths`,
/// `env`) followed by a single step item.
#[proc_macro]
pub fn step(input: TokenStream) -> TokenStream {
    let single = parse_macro_input!(input as SingleStepDef);
    match single.generate() {
        Ok(tokens) => allow_internal_json(tokens),
        Err(err) => err.to_compile_error().into(),
    }
}

/// Declaratively builds a single `rust_buildkite::FieldsItem` (`select { ... }` or `text { ... }`).
#[proc_macro]
pub fn field(input: TokenStream) -> TokenStream {
    let field_def = parse_macro_input!(input as SingleFieldDef);
    match field_def.generate() {
        Ok(tokens) => tokens.into(),
        Err(err) => err.to_compile_error().into(),
    }
}

struct SingleFieldDef(FieldDef);

impl Parse for SingleFieldDef {
    fn parse(input: ParseStream) -> Result<Self> {
        let span = input.span();
        let field = FieldDef::parse(input)?;
        if input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
        }
        if !input.is_empty() {
            return Err(
                input.error("`field!` expects a single `text { ... }` or `select { ... }` field")
            );
        }
        if matches!(field, FieldDef::Spread(_)) {
            return Err(Error::new(
                span,
                "`field!` expects a concrete `text { ... }` or `select { ... }` field, not `..spread`",
            ));
        }
        Ok(Self(field))
    }
}

impl SingleFieldDef {
    fn generate(&self) -> Result<TokenStream2> {
        Ok(self.0.to_tokens_inner())
    }
}

struct SingleStepDef(PipelineDef);

impl Parse for SingleStepDef {
    fn parse(input: ParseStream) -> Result<Self> {
        Ok(Self(PipelineDef::parse_inner(input, true)?))
    }
}

impl SingleStepDef {
    fn generate(&self) -> Result<TokenStream2> {
        let def = &self.0;
        def.reject_upload_only_fields()?;
        let steps = &def.steps;
        if steps.len() != 1 {
            return Err(Error::new(
                proc_macro2::Span::call_site(),
                format!("`step!` expects exactly one step, found {}", steps.len()),
            ));
        }
        let step = &steps[0];
        if matches!(
            step,
            StepDef::Splice(_) | StepDef::Conditional { .. } | StepDef::ForLoop { .. }
        ) {
            return Err(Error::new(
                proc_macro2::Span::call_site(),
                "`step!` expects a single concrete step, not a splice, `if`, or `for`",
            ));
        }

        let names = def.allowed_command_names();
        let allowed: HashSet<&str> = names.iter().map(String::as_str).collect();

        let mut keys = HashSet::new();
        PipelineDef::collect_static_keys(steps, &mut keys)?;

        let allow_missing: Vec<&str> = def.expect_paths.iter().map(|s| s.as_str()).collect();
        PipelineDef::validate_paths(steps, &allow_missing)?;
        PipelineDef::validate_commands(steps, &allowed)?;
        def.validate_env_vars(steps)?;

        let step_tokens = step.to_tokens_with_default_plugins_and_bazel_config(
            &def.default_plugins,
            def.bazel_codegen_config,
        );
        let path_validations: Vec<TokenStream2> = def
            .expect_paths
            .iter()
            .map(|p| quote! { ::rust_buildkite::validation::validate_path(#p); })
            .collect();
        let used_env_vars = def.collect_used_env_vars(steps);
        let env_validations: Vec<TokenStream2> = used_env_vars
            .iter()
            .map(|var| quote! { ::rust_buildkite::validation::validate_env_var(#var); })
            .collect();

        Ok(quote! {
            {
                ::rust_buildkite::validation::init();
                #(#path_validations)*
                #(#env_validations)*
                #step_tokens
            }
        })
    }
}

struct StepsFragmentDef(PipelineDef);

impl Parse for StepsFragmentDef {
    fn parse(input: ParseStream) -> Result<Self> {
        let fork = input.fork();
        let is_header_syntax = if let Ok(ident) = fork.parse::<Ident>() {
            matches!(
                ident.to_string().as_str(),
                "allowed_commands"
                    | "additional_commands"
                    | "expect_paths"
                    | "expect_env"
                    | "custom_verbs"
                    | "env"
                    | "default_plugins"
                    | "steps"
            ) && fork.peek(Token![:])
        } else {
            false
        };

        if is_header_syntax {
            Ok(Self(input.parse::<PipelineDef>()?))
        } else {
            let steps = parse_steps(input, &[])?;
            Ok(Self(PipelineDef {
                allowed_commands: None,
                additional_commands: Vec::new(),
                expect_paths: Vec::new(),
                expect_env: None,
                #[cfg(feature = "bazel")]
                custom_verbs: Vec::new(),
                env: None,
                steps,
                crons: Vec::new(),
                agents: Vec::new(),
                notify: Vec::new(),
                image: None,
                secrets: None,
                priority: None,
                default_plugins: Vec::new(),
                bazel_codegen_config: BazelCodegenConfig::DEFAULT,
                upload_group: None,
                upload_gate: None,
            }))
        }
    }
}

struct UploadGateDef {
    span: proc_macro2::Span,
    command: syn::Expr,
    status: syn::Expr,
    reuse_step: Option<syn::Expr>,
    on_reuse_failure: Option<syn::Expr>,
    on_upload_failure: Option<syn::Expr>,
    check_label: Option<syn::Expr>,
}

impl UploadGateDef {
    fn parse_braced(span: proc_macro2::Span, input: ParseStream) -> Result<Self> {
        let content;
        braced!(content in input);
        let mut command = None;
        let mut status = None;
        let mut reuse_step = None;
        let mut on_reuse_failure = None;
        let mut on_upload_failure = None;
        let mut check_label = None;

        while !content.is_empty() {
            let key: Ident = content.parse()?;
            content.parse::<Token![:]>()?;
            match key.to_string().as_str() {
                "command" => command = Some(content.parse::<syn::Expr>()?),
                "status" => status = Some(content.parse::<syn::Expr>()?),
                "reuse_step" => reuse_step = Some(content.parse::<syn::Expr>()?),
                "on_reuse_failure" => on_reuse_failure = Some(content.parse::<syn::Expr>()?),
                "on_upload_failure" => on_upload_failure = Some(content.parse::<syn::Expr>()?),
                "check_label" => check_label = Some(content.parse::<syn::Expr>()?),
                other => {
                    return Err(Error::new(
                        key.span(),
                        format!(
                            "unknown field `{other}` in `when`; expected `command`, `status`, \
                             `reuse_step`, `on_reuse_failure`, `on_upload_failure`, or `check_label`"
                        ),
                    ));
                }
            }
            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        }

        let command =
            command.ok_or_else(|| Error::new(span, "`when` requires `command: <expr>`"))?;
        let status = status.ok_or_else(|| Error::new(span, "`when` requires `status: <expr>`"))?;

        Ok(Self {
            span,
            command,
            status,
            reuse_step,
            on_reuse_failure,
            on_upload_failure,
            check_label,
        })
    }

    fn to_tokens(&self) -> TokenStream2 {
        let command = &self.command;
        let status = &self.status;
        let mut chain = quote! { ::rust_buildkite::UploadGate::on_exit(#command, #status) };
        if let Some(step) = &self.reuse_step {
            chain = quote! { #chain.reuse_step(#step) };
        }
        if let Some(cmd) = &self.on_reuse_failure {
            chain = quote! { #chain.on_reuse_failure(#cmd) };
        }
        if let Some(cmd) = &self.on_upload_failure {
            chain = quote! { #chain.on_upload_failure(#cmd) };
        }
        if let Some(label) = &self.check_label {
            chain = quote! { #chain.check_label(#label) };
        }
        chain
    }
}

impl StepsFragmentDef {
    fn generate(&self) -> Result<TokenStream2> {
        let def = &self.0;
        def.reject_upload_only_fields()?;
        let names = def.allowed_command_names();
        let allowed: HashSet<&str> = names.iter().map(String::as_str).collect();
        let steps = &def.steps;

        let mut keys = HashSet::new();
        PipelineDef::collect_static_keys(steps, &mut keys)?;

        let allow_missing: Vec<&str> = def.expect_paths.iter().map(|s| s.as_str()).collect();
        PipelineDef::validate_paths(steps, &allow_missing)?;
        PipelineDef::validate_commands(steps, &allowed)?;
        def.validate_env_vars(steps)?;

        let push_stmts: Vec<TokenStream2> = steps
            .iter()
            .map(|s| {
                s.to_push_tokens_with_default_plugins_and_bazel_config(
                    &def.default_plugins,
                    def.bazel_codegen_config,
                )
            })
            .collect();

        let path_validations: Vec<TokenStream2> = def
            .expect_paths
            .iter()
            .map(|p| quote! { ::rust_buildkite::validation::validate_path(#p); })
            .collect();
        let used_env_vars = def.collect_used_env_vars(steps);
        let env_validations: Vec<TokenStream2> = used_env_vars
            .iter()
            .map(|var| quote! { ::rust_buildkite::validation::validate_env_var(#var); })
            .collect();

        let item_ty = quote! { ::rust_buildkite::PipelineStepsItem };

        Ok(quote! {
            {
                ::rust_buildkite::validation::init();
                #(#path_validations)*
                #(#env_validations)*
                let mut __steps: ::std::vec::Vec<#item_ty> = ::std::vec::Vec::new();
                #(#push_stmts)*
                __steps
            }
        })
    }
}

enum ExpectEnvItem {
    Literal(String),
    ConstRef(syn::Path),
}

#[derive(Clone)]
enum NotifyValue {
    Slack {
        channel: String,
        if_: Option<String>,
    },
    Email {
        email: String,
        if_: Option<String>,
    },
    Webhook {
        url: String,
        if_: Option<String>,
    },
    Pagerduty {
        service: String,
        if_: Option<String>,
    },
    GithubCommitStatus {
        context: Option<String>,
        if_: Option<String>,
    },
    GithubCheck,
    Basecamp {
        url: String,
        if_: Option<String>,
    },
}

impl NotifyValue {
    fn parse(input: ParseStream) -> Result<Self> {
        let content;
        braced!(content in input);

        let first_key: Ident = content.parse()?;
        content.parse::<Token![:]>()?;

        match strip_raw_ident(&first_key.to_string()) {
            "slack" => {
                let channel: LitStr = content.parse()?;
                let if_ = Self::parse_optional_if(&content)?;
                Ok(NotifyValue::Slack {
                    channel: channel.value(),
                    if_,
                })
            }
            "email" => {
                let email: LitStr = content.parse()?;
                let if_ = Self::parse_optional_if(&content)?;
                Ok(NotifyValue::Email {
                    email: email.value(),
                    if_,
                })
            }
            "webhook" => {
                let url: LitStr = content.parse()?;
                let if_ = Self::parse_optional_if(&content)?;
                Ok(NotifyValue::Webhook {
                    url: url.value(),
                    if_,
                })
            }
            "pagerduty_change_event" => {
                let service: LitStr = content.parse()?;
                let if_ = Self::parse_optional_if(&content)?;
                Ok(NotifyValue::Pagerduty {
                    service: service.value(),
                    if_,
                })
            }
            "github_commit_status" => {
                let nested = NestedValue::parse(&content)?;
                let context = if let NestedValue::Object(pairs) = nested {
                    pairs
                        .iter()
                        .find(|(k, _)| k == "context")
                        .and_then(|(_, v)| {
                            if let NestedValue::String(s) = v {
                                Some(s.clone())
                            } else {
                                None
                            }
                        })
                } else {
                    None
                };
                let if_ = Self::parse_optional_if(&content)?;
                Ok(NotifyValue::GithubCommitStatus { context, if_ })
            }
            "github_check" => {
                let _ = NestedValue::parse(&content)?;
                Ok(NotifyValue::GithubCheck)
            }
            "basecamp_campfire" => {
                let url: LitStr = content.parse()?;
                let if_ = Self::parse_optional_if(&content)?;
                Ok(NotifyValue::Basecamp {
                    url: url.value(),
                    if_,
                })
            }
            other => Err(Error::new(
                first_key.span(),
                format!("unknown notify type: {}", other),
            )),
        }
    }

    fn parse_optional_if(content: ParseStream) -> Result<Option<String>> {
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
            if content.peek(Ident) {
                let key: Ident = content.parse()?;
                if strip_raw_ident(&key.to_string()) == "if" {
                    content.parse::<Token![:]>()?;
                    let val: LitStr = content.parse()?;
                    if content.peek(Token![,]) {
                        content.parse::<Token![,]>()?;
                    }
                    return Ok(Some(val.value()));
                }
            }
        }
        Ok(None)
    }

    fn to_tokens(&self) -> TokenStream2 {
        match self {
            NotifyValue::Slack { channel, if_ } => {
                let if_tokens = match if_ {
                    Some(c) => quote! { Some(::rust_buildkite::If(#c.to_string())) },
                    None => quote! { None },
                };
                quote! {
                    ::rust_buildkite::BuildNotifyItem::Slack(::rust_buildkite::NotifySlack {
                        slack: Some(::rust_buildkite::NotifySlackSlack::String(#channel.to_string())),
                        if_: #if_tokens,
                    })
                }
            }
            NotifyValue::Email { email, if_ } => {
                let if_tokens = match if_ {
                    Some(c) => quote! { Some(::rust_buildkite::If(#c.to_string())) },
                    None => quote! { None },
                };
                quote! {
                    ::rust_buildkite::BuildNotifyItem::Email(::rust_buildkite::NotifyEmail {
                        email: Some(#email.to_string()),
                        if_: #if_tokens,
                    })
                }
            }
            NotifyValue::Webhook { url, if_ } => {
                let if_tokens = match if_ {
                    Some(c) => quote! { Some(::rust_buildkite::If(#c.to_string())) },
                    None => quote! { None },
                };
                quote! {
                    ::rust_buildkite::BuildNotifyItem::Webhook(::rust_buildkite::NotifyWebhook {
                        webhook: Some(#url.to_string()),
                        if_: #if_tokens,
                    })
                }
            }
            NotifyValue::Pagerduty { service, if_ } => {
                let if_tokens = match if_ {
                    Some(c) => quote! { Some(::rust_buildkite::If(#c.to_string())) },
                    None => quote! { None },
                };
                quote! {
                    ::rust_buildkite::BuildNotifyItem::Pagerduty(::rust_buildkite::NotifyPagerduty {
                        pagerduty_change_event: Some(#service.to_string()),
                        if_: #if_tokens,
                    })
                }
            }
            NotifyValue::GithubCommitStatus { context, if_ } => {
                let if_tokens = match if_ {
                    Some(c) => quote! { Some(::rust_buildkite::If(#c.to_string())) },
                    None => quote! { None },
                };
                let context_tokens = match context {
                    Some(c) => {
                        quote! { Some(::rust_buildkite::NotifyGithubCommitStatusGithubCommitStatus { context: Some(#c.to_string()) }) }
                    }
                    None => quote! { None },
                };
                quote! {
                    ::rust_buildkite::BuildNotifyItem::GithubCommitStatus(::rust_buildkite::NotifyGithubCommitStatus {
                        github_commit_status: #context_tokens,
                        if_: #if_tokens,
                    })
                }
            }
            NotifyValue::GithubCheck => {
                quote! {
                    ::rust_buildkite::BuildNotifyItem::GithubCheck(::rust_buildkite::NotifyGithubCheck {
                        github_check: None,
                    })
                }
            }
            NotifyValue::Basecamp { url, if_ } => {
                let if_tokens = match if_ {
                    Some(c) => quote! { Some(::rust_buildkite::If(#c.to_string())) },
                    None => quote! { None },
                };
                quote! {
                    ::rust_buildkite::BuildNotifyItem::Basecamp(::rust_buildkite::NotifyBasecamp {
                        basecamp_campfire: Some(#url.to_string()),
                        if_: #if_tokens,
                    })
                }
            }
        }
    }
}

#[derive(Clone)]
enum SecretsValue {
    Array(Vec<String>),
    Object(Vec<(String, String)>),
}

struct PipelineDef {
    allowed_commands: Option<Vec<(String, proc_macro2::Span)>>,
    additional_commands: Vec<String>,
    expect_paths: Vec<String>,
    expect_env: Option<Vec<ExpectEnvItem>>,
    /// Custom Bazel verbs to allow (enables bazel_<verb> shorthand macros)
    #[cfg(feature = "bazel")]
    #[allow(dead_code)]
    custom_verbs: Vec<String>,
    env: Option<Vec<(Ident, LitStr)>>,
    steps: Vec<StepDef>,
    crons: Vec<cron::CronDef>,
    agents: Vec<(String, String)>,
    notify: Vec<NotifyValue>,
    image: Option<String>,
    secrets: Option<SecretsValue>,
    priority: Option<i64>,
    default_plugins: Vec<PluginConfigValue>,
    bazel_codegen_config: BazelCodegenConfig,
    upload_group: Option<(proc_macro2::Span, syn::Expr)>,
    upload_gate: Option<UploadGateDef>,
}

/// Parses the contents of a `steps: [...]` list.
#[cfg(feature = "bazel")]
fn parse_steps(content: ParseStream, custom_verbs: &[String]) -> Result<Vec<StepDef>> {
    let mut steps = Vec::new();
    while !content.is_empty() {
        steps.push(StepDef::parse_with_custom_verbs(content, custom_verbs)?);
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(steps)
}

/// Parses the contents of a `steps: [...]` list. Custom verbs need the `bazel` feature.
#[cfg(not(feature = "bazel"))]
fn parse_steps(content: ParseStream, _custom_verbs: &[String]) -> Result<Vec<StepDef>> {
    let steps = Punctuated::<StepDef, Token![,]>::parse_terminated(content)?;
    Ok(steps.into_iter().collect())
}

impl Parse for PipelineDef {
    fn parse(input: ParseStream) -> Result<Self> {
        Self::parse_inner(input, false)
    }
}

impl PipelineDef {
    fn parse_inner(input: ParseStream, allow_bare_step: bool) -> Result<Self> {
        let mut allowed_commands = None;
        let mut additional_commands = Vec::new();
        let mut expect_paths = Vec::new();
        let mut expect_env = None;
        #[cfg(feature = "bazel")]
        let mut custom_verbs = Vec::new();
        #[cfg(not(feature = "bazel"))]
        let custom_verbs: Vec<String> = Vec::new();
        let mut env = None;
        let mut raw_steps: Vec<TokenStream2> = Vec::new();
        let mut presets: std::collections::HashMap<String, PresetDef> =
            std::collections::HashMap::new();
        let mut crons = Vec::new();
        let mut agents = Vec::new();
        let mut notify = Vec::new();
        let mut image = None;
        let mut secrets = None;
        let mut priority = None;
        let mut default_plugins = Vec::new();
        let mut bazel_codegen_config = BazelCodegenConfig::DEFAULT;
        let mut upload_group = None;
        let mut upload_gate = None;

        while !input.is_empty() {
            if allow_bare_step {
                let fork = input.fork();
                let is_header = fork.parse::<Ident>().is_ok() && fork.peek(Token![:]);
                if !is_header {
                    let rest: TokenStream2 = input.parse()?;
                    raw_steps.push(rest);
                    break;
                }
            }

            let key: Ident = input.parse()?;

            // `cron { ... }` repeats and takes no colon: each block is its own scheduled pipeline.
            if key == "cron" {
                crons.push(cron::UnparsedCron::read(key, input)?);
                if input.peek(Token![,]) {
                    input.parse::<Token![,]>()?;
                }
                continue;
            }

            input.parse::<Token![:]>()?;

            match key.to_string().as_str() {
                "expect_paths" => {
                    let content;
                    bracketed!(content in input);
                    while !content.is_empty() {
                        let lit: LitStr = content.parse()?;
                        expect_paths.push(lit.value());
                        if content.peek(Token![,]) {
                            content.parse::<Token![,]>()?;
                        }
                    }
                }
                "expect_env" => {
                    let content;
                    bracketed!(content in input);
                    let mut vars = Vec::new();
                    while !content.is_empty() {
                        if content.peek(LitStr) {
                            let lit: LitStr = content.parse()?;
                            vars.push(ExpectEnvItem::Literal(lit.value()));
                        } else {
                            let path: syn::Path = content.parse()?;
                            let ident_str = path.get_ident().map(|i| i.to_string());

                            if let Some(ref name) = ident_str {
                                if let Some(known_vars) = expand_known_env_list(name) {
                                    for var in known_vars {
                                        vars.push(ExpectEnvItem::Literal(var.to_string()));
                                    }
                                } else {
                                    vars.push(ExpectEnvItem::ConstRef(path));
                                }
                            } else {
                                vars.push(ExpectEnvItem::ConstRef(path));
                            }
                        }
                        if content.peek(Token![,]) {
                            content.parse::<Token![,]>()?;
                        }
                    }
                    expect_env = Some(vars);
                }
                #[cfg(feature = "bazel")]
                "custom_verbs" => {
                    let content;
                    bracketed!(content in input);
                    while !content.is_empty() {
                        let v: LitStr = content.parse()?;
                        custom_verbs.push(v.value());
                        if content.peek(Token![,]) {
                            content.parse::<Token![,]>()?;
                        }
                    }
                }
                "allowed_commands" => {
                    let content;
                    bracketed!(content in input);
                    let mut commands = Vec::new();
                    while !content.is_empty() {
                        let cmd_span = content.span();
                        if content.peek(LitStr) {
                            let lit: LitStr = content.parse()?;
                            commands.push((lit.value(), cmd_span));
                        } else {
                            let mut cmd_name = String::new();
                            while !content.is_empty() && !content.peek(Token![,]) {
                                if content.peek(Token![.]) {
                                    content.parse::<Token![.]>()?;
                                    cmd_name.push('.');
                                } else if content.peek(Token![/]) {
                                    content.parse::<Token![/]>()?;
                                    cmd_name.push('/');
                                } else if content.peek(Token![-]) {
                                    content.parse::<Token![-]>()?;
                                    cmd_name.push('-');
                                } else if content.peek(Token![_]) {
                                    content.parse::<Token![_]>()?;
                                    cmd_name.push('_');
                                } else if content.peek(Ident) {
                                    let ident: Ident = content.parse()?;
                                    cmd_name.push_str(&ident.to_string());
                                } else if content.peek(syn::LitInt) {
                                    let lit: syn::LitInt = content.parse()?;
                                    cmd_name.push_str(&lit.to_string());
                                } else {
                                    break;
                                }
                            }

                            if !cmd_name.is_empty() {
                                commands.push((cmd_name, cmd_span));
                            }
                        }

                        if content.peek(Token![,]) {
                            content.parse::<Token![,]>()?;
                        }
                    }
                    allowed_commands = Some(commands);
                }
                "additional_commands" => {
                    let content;
                    bracketed!(content in input);
                    while !content.is_empty() {
                        if content.peek(LitStr) {
                            let lit: LitStr = content.parse()?;
                            additional_commands.push(lit.value());
                        } else {
                            let mut cmd_name = String::new();
                            while !content.is_empty() && !content.peek(Token![,]) {
                                if content.peek(Token![.]) {
                                    content.parse::<Token![.]>()?;
                                    cmd_name.push('.');
                                } else if content.peek(Token![/]) {
                                    content.parse::<Token![/]>()?;
                                    cmd_name.push('/');
                                } else if content.peek(Token![-]) {
                                    content.parse::<Token![-]>()?;
                                    cmd_name.push('-');
                                } else if content.peek(Token![_]) {
                                    content.parse::<Token![_]>()?;
                                    cmd_name.push('_');
                                } else if content.peek(Ident) {
                                    let ident: Ident = content.parse()?;
                                    cmd_name.push_str(&ident.to_string());
                                } else if content.peek(syn::LitInt) {
                                    let lit: syn::LitInt = content.parse()?;
                                    cmd_name.push_str(&lit.to_string());
                                } else {
                                    break;
                                }
                            }
                            if !cmd_name.is_empty() {
                                additional_commands.push(cmd_name);
                            }
                        }
                        if content.peek(Token![,]) {
                            content.parse::<Token![,]>()?;
                        }
                    }
                }
                "env" => {
                    let content;
                    braced!(content in input);
                    let mut env_vars = Vec::new();
                    while !content.is_empty() {
                        let var_name: Ident = content.parse()?;
                        content.parse::<Token![:]>()?;
                        let var_value: LitStr = content.parse()?;
                        env_vars.push((var_name, var_value));
                        if content.peek(Token![,]) {
                            content.parse::<Token![,]>()?;
                        }
                    }
                    env = Some(env_vars);
                }
                "steps" => {
                    let content;
                    bracketed!(content in input);
                    raw_steps.push(content.parse()?);
                }
                "agents" => {
                    let content;
                    braced!(content in input);
                    while !content.is_empty() {
                        let k: Ident = content.parse()?;
                        content.parse::<Token![:]>()?;
                        let v: LitStr = content.parse()?;
                        agents.push((k.to_string(), v.value()));
                        if content.peek(Token![,]) {
                            content.parse::<Token![,]>()?;
                        }
                    }
                }
                "notify" => {
                    let content;
                    bracketed!(content in input);
                    while !content.is_empty() {
                        notify.push(NotifyValue::parse(&content)?);
                        if content.peek(Token![,]) {
                            content.parse::<Token![,]>()?;
                        }
                    }
                }
                "image" => {
                    let lit: LitStr = input.parse()?;
                    image = Some(lit.value());
                }
                "secrets" => {
                    if input.peek(syn::token::Bracket) {
                        let content;
                        bracketed!(content in input);
                        let mut items = Vec::new();
                        while !content.is_empty() {
                            let lit: LitStr = content.parse()?;
                            items.push(lit.value());
                            if content.peek(Token![,]) {
                                content.parse::<Token![,]>()?;
                            }
                        }
                        secrets = Some(SecretsValue::Array(items));
                    } else {
                        let content;
                        braced!(content in input);
                        let mut pairs = Vec::new();
                        while !content.is_empty() {
                            let k: Ident = content.parse()?;
                            content.parse::<Token![:]>()?;
                            let v: LitStr = content.parse()?;
                            pairs.push((k.to_string(), v.value()));
                            if content.peek(Token![,]) {
                                content.parse::<Token![,]>()?;
                            }
                        }
                        secrets = Some(SecretsValue::Object(pairs));
                    }
                }
                "priority" => {
                    let lit: syn::LitInt = input.parse()?;
                    priority = Some(lit.base10_parse()?);
                }
                "presets" => {
                    let content;
                    braced!(content in input);
                    while !content.is_empty() {
                        let name: Ident = content.parse()?;
                        content.parse::<Token![:]>()?;
                        let body;
                        braced!(body in content);
                        presets.insert(name.to_string(), PresetDef::parse(&body)?);
                        if content.peek(Token![,]) {
                            content.parse::<Token![,]>()?;
                        }
                    }
                }
                "default_plugins" => {
                    let content;
                    bracketed!(content in input);
                    while !content.is_empty() {
                        let plugin = PluginConfigValue::parse_list_item(&content)?;
                        default_plugins.push(plugin);
                        if content.peek(Token![,]) {
                            content.parse::<Token![,]>()?;
                        }
                    }
                }
                "use_buildkite_job_invocation_id" => {
                    let lit: syn::LitBool = input.parse()?;
                    bazel_codegen_config.use_buildkite_job_invocation_id = lit.value;
                }
                "set_build_event_binary_file_path" => {
                    let lit: syn::LitBool = input.parse()?;
                    bazel_codegen_config.set_build_event_binary_file_path = lit.value;
                }
                "set_execution_log_compact_file_path" => {
                    let lit: syn::LitBool = input.parse()?;
                    bazel_codegen_config.set_execution_log_compact_file_path = lit.value;
                }
                "group" => {
                    let expr: syn::Expr = input.parse()?;
                    upload_group = Some((key.span(), expr));
                }
                "when" => {
                    upload_gate = Some(UploadGateDef::parse_braced(key.span(), input)?);
                }
                other => {
                    return Err(Error::new(
                        key.span(),
                        format!("unknown pipeline field: {}", other),
                    ));
                }
            }

            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
        }

        // Parse `steps` and `cron` blocks after reading all fields so `custom_verbs` can appear in any order.
        let mut steps = Vec::new();
        for raw in raw_steps {
            let parsed =
                (|content: ParseStream| parse_steps(content, &custom_verbs)).parse2(raw)?;
            steps.extend(parsed);
        }

        // Resolution happens after the whole body is parsed, so `presets:` may be
        // declared before or after the `steps:` that reference it.
        for step in &mut steps {
            if let StepDef::Command(command) = step {
                resolve_preset(command, &presets)?;
            }
        }
        let crons = cron::UnparsedCron::parse_all(crons, &custom_verbs)?;
        Ok(PipelineDef {
            allowed_commands,
            additional_commands,
            expect_paths,
            expect_env,
            #[cfg(feature = "bazel")]
            custom_verbs,
            env,
            steps,
            crons,
            agents,
            notify,
            image,
            secrets,
            priority,
            default_plugins,
            bazel_codegen_config,
            upload_group,
            upload_gate,
        })
    }
}

/// Reusable per-step defaults, declared once at pipeline level and referenced by name from
/// a `command` step with `preset: "name"`.
///
/// A step's own attributes win: `env` merges key-wise (the step's value wins), and `cache`
/// / `timeout_in_minutes` are taken from the preset only when the step omits them.
#[derive(Clone, Default)]
struct PresetDef {
    env: Vec<(String, DynamicValue)>,
    cache: Option<CacheConfig>,
    timeout_in_minutes: Option<syn::LitInt>,
}

impl PresetDef {
    fn parse(input: ParseStream) -> Result<Self> {
        let mut preset = Self::default();
        while !input.is_empty() {
            let key: Ident = input.parse()?;
            input.parse::<Token![:]>()?;
            match key.to_string().as_str() {
                "env" => {
                    let content;
                    braced!(content in input);
                    while !content.is_empty() {
                        let name: Ident = content.parse()?;
                        content.parse::<Token![:]>()?;
                        let value = DynamicValue::parse(&content)?;
                        preset.env.push((name.to_string(), value));
                        if content.peek(Token![,]) {
                            content.parse::<Token![,]>()?;
                        }
                    }
                }
                "cache" => preset.cache = Some(CacheConfig::parse(input)?),
                "timeout_in_minutes" => preset.timeout_in_minutes = Some(input.parse()?),
                other => {
                    return Err(Error::new(
                        key.span(),
                        format!(
                            "unknown preset field `{other}`; expected `env`, `cache` or `timeout_in_minutes`"
                        ),
                    ));
                }
            }
            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
        }
        Ok(preset)
    }
}

fn resolve_preset(
    step: &mut CommandStepDef,
    presets: &std::collections::HashMap<String, PresetDef>,
) -> Result<()> {
    let Some(name) = step.preset.clone() else {
        return Ok(());
    };
    let Some(preset) = presets.get(&name.value()) else {
        let mut available: Vec<&str> = presets.keys().map(String::as_str).collect();
        available.sort_unstable();
        return Err(Error::new(
            name.span(),
            format!(
                "unknown step preset `{}`; available presets: {}",
                name.value(),
                available.join(", ")
            ),
        ));
    };
    if step.cache.is_none() {
        step.cache = preset.cache.clone();
    }
    if step.timeout_in_minutes.is_none() {
        step.timeout_in_minutes = preset.timeout_in_minutes.clone().map(TimeoutValue::Literal);
    }
    let mut merged: Vec<(String, DynamicValue)> = preset
        .env
        .iter()
        .filter(|(key, _)| !step.env.iter().any(|(step_key, _)| step_key == key))
        .cloned()
        .collect();
    merged.append(&mut step.env);
    step.env = merged;
    Ok(())
}

impl PipelineDef {
    fn reject_upload_only_fields(&self) -> Result<()> {
        if let Some((span, _)) = &self.upload_group {
            return Err(Error::new(
                *span,
                "`group:` at top level is only valid inside `inline_upload!`",
            ));
        }
        if let Some(gate) = &self.upload_gate {
            return Err(Error::new(
                gate.span,
                "`when:` at top level is only valid inside `inline_upload!`",
            ));
        }
        Ok(())
    }

    fn generate(&self) -> Result<TokenStream2> {
        self.reject_upload_only_fields()?;
        let names = self.allowed_command_names();
        let allowed: HashSet<&str> = names.iter().map(String::as_str).collect();
        let pipeline = self.generate_pipeline(&self.steps, &allowed, true)?;
        if self.crons.is_empty() {
            return Ok(pipeline);
        }
        let registrations = self.cron_registrations(&allowed)?;
        Ok(quote! { { #(#registrations)* #pipeline } })
    }

    fn generate_fragment(&self) -> Result<TokenStream2> {
        self.reject_upload_only_fields()?;
        let names = self.allowed_command_names();
        let allowed: HashSet<&str> = names.iter().map(String::as_str).collect();
        self.generate_pipeline(&self.steps, &allowed, false)
    }

    fn generate_inline_upload(&self) -> Result<TokenStream2> {
        let names = self.allowed_command_names();
        let allowed: HashSet<&str> = names.iter().map(String::as_str).collect();
        let pipeline = self.generate_pipeline(&self.steps, &allowed, false)?;
        let mut expr = quote! { ::rust_buildkite::InlineUpload::new(#pipeline) };
        if let Some((_, group)) = &self.upload_group {
            expr = quote! { #expr.in_group(#group) };
        }
        if let Some(gate) = &self.upload_gate {
            let gate_tokens = gate.to_tokens();
            expr = quote! { #expr.on_exit(#gate_tokens) };
        }
        Ok(expr)
    }

    /// Commands steps may run, shared by the pipeline and its crons. Skips the `$PATH`
    /// scan when compile-time validation is off, since nothing reads the result.
    fn allowed_command_names(&self) -> HashSet<String> {
        if should_skip_comptime_validation() {
            return HashSet::new();
        }
        let mut names = match &self.allowed_commands {
            Some(allowed) => allowed.iter().map(|(name, _)| name.clone()).collect(),
            None => discover_host_path_commands(),
        };
        names.extend(self.additional_commands.iter().cloned());
        names
    }

    /// A cron runs as its own build: this pipeline's settings with the cron's steps.
    fn cron_registrations(&self, allowed: &HashSet<&str>) -> Result<Vec<TokenStream2>> {
        cron::reject_duplicate_keys(&self.crons)?;
        self.crons
            .iter()
            .map(|cron| {
                Ok(cron.registration(&self.generate_pipeline(&cron.steps, allowed, true)?))
            })
            .collect()
    }

    fn collect_static_keys(steps: &[StepDef], keys: &mut HashSet<String>) -> Result<()> {
        for step in steps {
            if let Some((key, span)) = step.get_key()
                && !keys.insert(key.clone())
            {
                return Err(Error::new(span, format!("duplicate step key: '{}'", key)));
            }
            match step {
                StepDef::Conditional {
                    then_steps,
                    else_steps,
                    ..
                } => {
                    let mut then_keys = keys.clone();
                    Self::collect_static_keys(then_steps, &mut then_keys)?;
                    let mut else_keys = keys.clone();
                    Self::collect_static_keys(else_steps, &mut else_keys)?;
                    keys.extend(then_keys);
                    keys.extend(else_keys);
                }
                StepDef::ForLoop { body, .. } => {
                    Self::collect_static_keys(body, keys)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn has_splice(steps: &[StepDef]) -> bool {
        steps.iter().any(|step| match step {
            StepDef::Splice(_) => true,
            StepDef::Group(g) => Self::has_splice(&g.steps),
            StepDef::Conditional {
                then_steps,
                else_steps,
                ..
            } => Self::has_splice(then_steps) || Self::has_splice(else_steps),
            StepDef::ForLoop { body, .. } => Self::has_splice(body),
            _ => false,
        })
    }

    fn validate_static_depends_on(steps: &[StepDef], keys: &HashSet<String>) -> Result<()> {
        for step in steps {
            for (dep, span) in step.get_depends_on() {
                if !keys.contains(&dep) {
                    let available: Vec<_> = keys.iter().collect();
                    return Err(Error::new(
                        span,
                        format!(
                            "unknown step key '{}' in depends_on. Available keys: {:?}",
                            dep, available
                        ),
                    ));
                }
            }
            match step {
                StepDef::Conditional {
                    then_steps,
                    else_steps,
                    ..
                } => {
                    Self::validate_static_depends_on(then_steps, keys)?;
                    Self::validate_static_depends_on(else_steps, keys)?;
                }
                StepDef::ForLoop { body, .. } => {
                    Self::validate_static_depends_on(body, keys)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn generate_pipeline(
        &self,
        steps: &[StepDef],
        allowed: &HashSet<&str>,
        validate_depends_on: bool,
    ) -> Result<TokenStream2> {
        let mut keys: HashSet<String> = HashSet::new();
        Self::collect_static_keys(steps, &mut keys)?;
        let has_splice = Self::has_splice(steps);
        if validate_depends_on && !has_splice {
            Self::validate_static_depends_on(steps, &keys)?;
        }
        let allow_missing: Vec<&str> = self.expect_paths.iter().map(|s| s.as_str()).collect();
        Self::validate_paths(steps, &allow_missing)?;
        Self::validate_commands(steps, allowed)?;
        self.validate_env_vars(steps)?;

        let step_push_stmts: Vec<TokenStream2> = steps
            .iter()
            .map(|s| {
                s.to_push_tokens_with_default_plugins_and_bazel_config(
                    &self.default_plugins,
                    self.bazel_codegen_config,
                )
            })
            .collect();
        let env_tokens = if let Some(env_vars) = &self.env {
            let env_inserts: Vec<TokenStream2> = env_vars
                .iter()
                .map(|(k, v)| {
                    let key_str = k.to_string();
                    quote! {
                        __env_map.insert(
                            #key_str.to_string(),
                            ::rust_buildkite::serde_json::Value::String(#v.to_string())
                        );
                    }
                })
                .collect();

            quote! {
                {
                    let mut __env_map = ::rust_buildkite::serde_json::Map::new();
                    #(#env_inserts)*
                    Some(::rust_buildkite::Env(__env_map))
                }
            }
        } else {
            quote! { None }
        };

        // nb: code to "use" any const refs to suppress unused import warnings
        let const_ref_uses: Vec<TokenStream2> = if let Some(expect_env) = &self.expect_env {
            expect_env
                .iter()
                .filter_map(|item| {
                    if let ExpectEnvItem::ConstRef(path) = item {
                        Some(quote! { let _ = #path; })
                    } else {
                        None
                    }
                })
                .collect()
        } else {
            Vec::new()
        };

        let agents_tokens = if !self.agents.is_empty() {
            let inserts: Vec<TokenStream2> = self.agents.iter().map(|(k, v)| {
                quote! { __agents_map.insert(#k.to_string(), ::rust_buildkite::serde_json::Value::String(#v.to_string())); }
            }).collect();
            quote! {
                .agents({
                    let mut __agents_map = ::rust_buildkite::serde_json::Map::new();
                    #(#inserts)*
                    Some(::rust_buildkite::Agents::Object(::rust_buildkite::AgentsObject(__agents_map)))
                })
            }
        } else {
            quote! {}
        };

        let notify_tokens = if !self.notify.is_empty() {
            let items: Vec<TokenStream2> = self.notify.iter().map(|n| n.to_tokens()).collect();
            quote! {
                .notify(Some(::rust_buildkite::BuildNotify(vec![#(#items),*])))
            }
        } else {
            quote! {}
        };

        let image_tokens = match &self.image {
            Some(i) => quote! { .image(Some(::rust_buildkite::Image(#i.to_string()))) },
            None => quote! {},
        };

        let secrets_tokens = match &self.secrets {
            Some(SecretsValue::Array(items)) => {
                quote! {
                    .secrets(Some(::rust_buildkite::Secrets::Array(vec![#(#items.to_string()),*])))
                }
            }
            Some(SecretsValue::Object(pairs)) => {
                let inserts: Vec<TokenStream2> = pairs
                    .iter()
                    .map(|(k, v)| {
                        quote! { __secrets_map.insert(#k.to_string(), #v.to_string()); }
                    })
                    .collect();
                quote! {
                    .secrets({
                        let mut __secrets_map = ::std::collections::HashMap::new();
                        #(#inserts)*
                        Some(::rust_buildkite::Secrets::Object(__secrets_map))
                    })
                }
            }
            None => quote! {},
        };

        let priority_tokens = match &self.priority {
            Some(p) => quote! { .priority(Some(::rust_buildkite::Priority(#p))) },
            None => quote! {},
        };

        let path_validations: Vec<TokenStream2> = self
            .expect_paths
            .iter()
            .map(|p| quote! { ::rust_buildkite::validation::validate_path(#p); })
            .collect();

        let used_env_vars = self.collect_used_env_vars(steps);
        let env_validations: Vec<TokenStream2> = used_env_vars
            .iter()
            .map(|var| quote! { ::rust_buildkite::validation::validate_env_var(#var); })
            .collect();

        let graph_validation = if has_splice {
            quote! {
                if let Err(__errors) = ::rust_buildkite::validate_graph_structure(&__result) {
                    panic!("invalid pipeline graph: {__errors:?}");
                }
            }
        } else {
            quote! {}
        };

        Ok(quote! {
            {
                ::rust_buildkite::validation::init();
                #(#path_validations)*
                #(#env_validations)*
                #(#const_ref_uses)*

                let __result: ::rust_buildkite::JsonSchemaForBuildkitePipelineConfigurationFiles =
                    ::rust_buildkite::JsonSchemaForBuildkitePipelineConfigurationFiles::builder()
                        .steps(::rust_buildkite::PipelineSteps({
                            let mut __steps = ::std::vec::Vec::new();
                            #(#step_push_stmts)*
                            __steps
                        }))
                        .env(#env_tokens)
                        #agents_tokens
                        #notify_tokens
                        #image_tokens
                        #secrets_tokens
                        #priority_tokens
                        .try_into()
                        .expect("pipeline construction failed");
                #graph_validation
                __result
            }
        })
    }

    /// Validate all command steps against the allowed commands list.
    /// When allowed_commands is set, the command name must be in the allowed list.
    /// Note: Raw strings are already rejected at parse time - cmd!() is always required.
    /// Note: Path-based commands (./script, /path/to/cmd, relative/path) bypass allowlist -
    ///       they're validated separately by validate_paths() for existence.
    fn validate_commands(steps: &[StepDef], allowed: &HashSet<&str>) -> Result<()> {
        if should_skip_comptime_validation() {
            return Ok(());
        }
        for step in steps {
            match step {
                StepDef::Command(cmd_step) => {
                    for (cmd_name, span) in cmd_step.get_command_names() {
                        // Skip path-based commands - they're validated by validate_paths()
                        // Paths start with /, ./ or contain / (relative paths like dir/script.sh)
                        if cmd_name.starts_with('/')
                            || cmd_name.starts_with("./")
                            || cmd_name.contains('/')
                        {
                            continue;
                        }

                        if !allowed.contains(cmd_name.as_str()) {
                            let mut available: Vec<_> = allowed.iter().copied().collect();
                            available.sort();
                            return Err(Error::new(
                                span,
                                format!(
                                    "Command '{}' is not in allowed_commands list.\n\
                                     Available commands: {:?}\n\
                                     Add '{}' to allowed_commands or use a different command.",
                                    cmd_name, available, cmd_name
                                ),
                            ));
                        }
                    }
                }
                StepDef::Group(group) => {
                    Self::validate_commands(&group.steps, allowed)?;
                }
                StepDef::Conditional {
                    then_steps,
                    else_steps,
                    ..
                } => {
                    Self::validate_commands(then_steps, allowed)?;
                    Self::validate_commands(else_steps, allowed)?;
                }
                StepDef::ForLoop { body, .. } => {
                    Self::validate_commands(body, allowed)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Validate that path-based commands (./script.sh, /usr/bin/env, dir/script.sh) exist at compile time.
    /// Paths in allow_missing are skipped (for runtime-only paths).
    fn validate_paths(steps: &[StepDef], allow_missing: &[&str]) -> Result<()> {
        if should_skip_comptime_validation() {
            return Ok(());
        }
        for step in steps {
            match step {
                StepDef::Command(cmd_step) => {
                    for (cmd_name, span) in cmd_step.get_command_names() {
                        // Check paths: absolute (/path), explicit relative (./path), or implicit relative (dir/path)
                        if (cmd_name.starts_with('/')
                            || cmd_name.starts_with("./")
                            || cmd_name.contains('/'))
                            && let Err(e) = CmdExpr::validate_path_exists(&cmd_name, allow_missing)
                        {
                            return Err(Error::new(span, e));
                        }
                    }
                }
                StepDef::Group(group) => {
                    Self::validate_paths(&group.steps, allow_missing)?;
                }
                StepDef::Conditional {
                    then_steps,
                    else_steps,
                    ..
                } => {
                    Self::validate_paths(then_steps, allow_missing)?;
                    Self::validate_paths(else_steps, allow_missing)?;
                }
                StepDef::ForLoop { body, .. } => {
                    Self::validate_paths(body, allow_missing)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Validate that environment variables used in commands are defined.
    /// Variables must be explicitly defined in: pipeline env block, step env, or expect_env list.
    /// If expect_env is not specified, defaults to host environment variables.
    fn validate_env_vars(&self, steps: &[StepDef]) -> Result<()> {
        if should_skip_comptime_validation() {
            return Ok(());
        }
        let mut has_const_refs = false;

        let mut allowed_vars: HashSet<String> = HashSet::new();
        if let Some(env_vars) = &self.env {
            for (name, _) in env_vars {
                allowed_vars.insert(name.to_string());
            }
        }

        if let Some(expect_env) = &self.expect_env {
            for item in expect_env {
                match item {
                    ExpectEnvItem::Literal(name) => {
                        allowed_vars.insert(name.clone());
                    }
                    ExpectEnvItem::ConstRef(_) => {
                        has_const_refs = true;
                    }
                }
            }
        } else {
            allowed_vars.extend(discover_host_env_vars());
        }

        if has_const_refs {
            return Ok(());
        }

        Self::validate_env_vars_in_steps(steps, &allowed_vars)
    }

    fn validate_env_vars_in_steps(steps: &[StepDef], allowed: &HashSet<String>) -> Result<()> {
        for step in steps {
            match step {
                StepDef::Command(cmd_step) => {
                    let mut step_allowed = allowed.clone();
                    for (name, _) in &cmd_step.env {
                        step_allowed.insert(name.clone());
                    }

                    for cmd_value in &cmd_step.commands {
                        let span = cmd_value.span();
                        let undefined_vars = cmd_value.get_undefined_vars();

                        for var in undefined_vars {
                            if !step_allowed.contains(var) {
                                return Err(Error::new(
                                    span,
                                    format!(
                                        "Environment variable '{}' is not defined.\n\
                                         Add it to pipeline env: env: {{ {}: \"value\" }}\n\
                                         Or allow it: expect_env: [\"{}\"]",
                                        var, var, var
                                    ),
                                ));
                            }
                        }
                    }
                }
                StepDef::Group(group) => {
                    Self::validate_env_vars_in_steps(&group.steps, allowed)?;
                }
                StepDef::Conditional {
                    then_steps,
                    else_steps,
                    ..
                } => {
                    Self::validate_env_vars_in_steps(then_steps, allowed)?;
                    Self::validate_env_vars_in_steps(else_steps, allowed)?;
                }
                StepDef::ForLoop { body, .. } => {
                    Self::validate_env_vars_in_steps(body, allowed)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn collect_used_env_vars(&self, steps: &[StepDef]) -> HashSet<String> {
        let mut allowed: HashSet<String> = HashSet::new();
        if let Some(env_vars) = &self.env {
            for (name, _) in env_vars {
                allowed.insert(name.to_string());
            }
        }

        let mut used = HashSet::new();
        Self::collect_used_env_vars_from_steps(steps, &allowed, &mut used);
        used
    }

    fn collect_used_env_vars_from_steps(
        steps: &[StepDef],
        allowed: &HashSet<String>,
        used: &mut HashSet<String>,
    ) {
        for step in steps {
            match step {
                StepDef::Command(cmd_step) => {
                    let mut step_allowed = allowed.clone();
                    for (name, _) in &cmd_step.env {
                        step_allowed.insert(name.clone());
                    }
                    for cmd_value in &cmd_step.commands {
                        for var in cmd_value.get_undefined_vars() {
                            if !step_allowed.contains(var) {
                                used.insert(var.clone());
                            }
                        }
                    }
                }
                StepDef::Group(group) => {
                    Self::collect_used_env_vars_from_steps(&group.steps, allowed, used);
                }
                StepDef::Conditional {
                    then_steps,
                    else_steps,
                    ..
                } => {
                    Self::collect_used_env_vars_from_steps(then_steps, allowed, used);
                    Self::collect_used_env_vars_from_steps(else_steps, allowed, used);
                }
                StepDef::ForLoop { body, .. } => {
                    Self::collect_used_env_vars_from_steps(body, allowed, used);
                }
                _ => {}
            }
        }
    }
}

/// Individual step definition
#[allow(clippy::large_enum_variant)]
enum StepDef {
    Command(CommandStepDef),
    Wait(WaitStepDef),
    Block(BlockStepDef),
    Input(InputStepDef),
    Trigger(TriggerStepDef),
    Group(GroupStepDef),
    /// `..expr` — splices any `IntoIterator<Item = Step>` (or `GroupStepItem` inside a group).
    Splice(Box<syn::Expr>),
    /// `if cond { ... } [else { ... }]` — declarative conditional steps.
    Conditional {
        cond: Box<syn::Expr>,
        then_steps: Vec<StepDef>,
        else_steps: Vec<StepDef>,
    },
    /// `for pat in iter { ... }` — declarative loop over steps.
    ForLoop {
        pat: Box<syn::Pat>,
        iter: Box<syn::Expr>,
        body: Vec<StepDef>,
    },
}

impl Parse for StepDef {
    fn parse(input: ParseStream) -> Result<Self> {
        Self::parse_with_custom_verbs(input, &[])
    }
}

impl StepDef {
    fn parse_control_or_splice(
        input: ParseStream,
        custom_verbs: &[String],
    ) -> Result<Option<Self>> {
        if input.peek(Token![..]) {
            input.parse::<Token![..]>()?;
            let expr: syn::Expr = input.parse()?;
            return Ok(Some(StepDef::Splice(Box::new(expr))));
        }
        if input.peek(Token![if]) {
            input.parse::<Token![if]>()?;
            let cond = syn::Expr::parse_without_eager_brace(input)?;
            let then_content;
            braced!(then_content in input);
            let then_steps = parse_steps(&then_content, custom_verbs)?;
            let else_steps = if input.peek(Token![else]) {
                input.parse::<Token![else]>()?;
                if input.peek(Token![if]) {
                    vec![Self::parse_control_or_splice(input, custom_verbs)?.unwrap()]
                } else {
                    let else_content;
                    braced!(else_content in input);
                    parse_steps(&else_content, custom_verbs)?
                }
            } else {
                Vec::new()
            };
            return Ok(Some(StepDef::Conditional {
                cond: Box::new(cond),
                then_steps,
                else_steps,
            }));
        }
        if input.peek(Token![for]) {
            input.parse::<Token![for]>()?;
            let pat = syn::Pat::parse_multi_with_leading_vert(input)?;
            input.parse::<Token![in]>()?;
            let iter = syn::Expr::parse_without_eager_brace(input)?;
            let body_content;
            braced!(body_content in input);
            let body = parse_steps(&body_content, custom_verbs)?;
            return Ok(Some(StepDef::ForLoop {
                pat: Box::new(pat),
                iter: Box::new(iter),
                body,
            }));
        }
        Ok(None)
    }

    #[cfg(feature = "bazel")]
    fn parse_with_custom_verbs(input: ParseStream, custom_verbs: &[String]) -> Result<Self> {
        if let Some(step) = Self::parse_control_or_splice(input, custom_verbs)? {
            return Ok(step);
        }
        let ident: Ident = input.parse()?;
        let ident_str = ident.to_string();

        match ident_str.as_str() {
            "command" => {
                if input.peek(syn::token::Brace) {
                    Self::parse_command_object_literal(input, custom_verbs)
                } else if input.peek(syn::token::Paren) {
                    Self::parse_command_fluent(input)
                } else {
                    Err(Error::new(
                        ident.span(),
                        "expected '(' or '{' after 'command'",
                    ))
                }
            }
            "wait" => {
                if input.peek(syn::token::Brace) {
                    Self::parse_wait_object_literal(input)
                } else {
                    Ok(StepDef::Wait(WaitStepDef::default()))
                }
            }
            "block" => {
                if input.peek(syn::token::Brace) {
                    Self::parse_block_object_literal(input)
                } else if input.peek(syn::token::Paren) {
                    Self::parse_block_fluent(input)
                } else {
                    Err(Error::new(
                        ident.span(),
                        "expected '(' or '{' after 'block'",
                    ))
                }
            }
            "input" => {
                if input.peek(syn::token::Brace) {
                    Self::parse_input_object_literal(input)
                } else if input.peek(syn::token::Paren) {
                    Self::parse_input_fluent(input)
                } else {
                    Err(Error::new(
                        ident.span(),
                        "expected '(' or '{' after 'input'",
                    ))
                }
            }
            "trigger" => {
                if input.peek(syn::token::Brace) {
                    Self::parse_trigger_object_literal(input)
                } else if input.peek(syn::token::Paren) {
                    Self::parse_trigger_fluent(input)
                } else {
                    Err(Error::new(
                        ident.span(),
                        "expected '(' or '{' after 'trigger'",
                    ))
                }
            }
            "group" => {
                if input.peek(syn::token::Brace) {
                    Self::parse_group_object_literal(input)
                } else if input.peek(syn::token::Paren) {
                    Self::parse_group_fluent(input)
                } else {
                    Err(Error::new(
                        ident.span(),
                        "expected '(' or '{' after 'group'",
                    ))
                }
            }
            "bazel_command" => {
                Self::parse_bazel_command_step(input, None, ident.span(), custom_verbs)
            }
            "bazel_build" => {
                Self::parse_bazel_command_step(input, Some("build"), ident.span(), custom_verbs)
            }
            "bazel_test" => {
                Self::parse_bazel_command_step(input, Some("test"), ident.span(), custom_verbs)
            }
            "bazel_run" => {
                Self::parse_bazel_command_step(input, Some("run"), ident.span(), custom_verbs)
            }
            "bazel_query" => {
                Self::parse_bazel_command_step(input, Some("query"), ident.span(), custom_verbs)
            }
            "bazel_cquery" => {
                Self::parse_bazel_command_step(input, Some("cquery"), ident.span(), custom_verbs)
            }
            "bazel_aquery" => {
                Self::parse_bazel_command_step(input, Some("aquery"), ident.span(), custom_verbs)
            }
            "bazel_coverage" => {
                Self::parse_bazel_command_step(input, Some("coverage"), ident.span(), custom_verbs)
            }
            other if other.starts_with("bazel_") => {
                let verb = other.strip_prefix("bazel_").unwrap();
                if custom_verbs.iter().any(|v| v == verb) {
                    Self::parse_bazel_command_step(input, Some(verb), ident.span(), custom_verbs)
                } else {
                    Err(Error::new(
                        ident.span(),
                        format!(
                            "Unknown bazel verb '{}'. Add it to custom_verbs: [\"{}\"]",
                            verb, verb
                        ),
                    ))
                }
            }
            other => Err(Error::new(
                ident.span(),
                format!(
                    "unknown step type: '{}'. Expected: command, wait, block, input, trigger, group, bazel_command, bazel_build, bazel_test, bazel_run",
                    other
                ),
            )),
        }
    }

    #[cfg(not(feature = "bazel"))]
    fn parse_with_custom_verbs(input: ParseStream, _custom_verbs: &[String]) -> Result<Self> {
        if let Some(step) = Self::parse_control_or_splice(input, _custom_verbs)? {
            return Ok(step);
        }
        let ident: Ident = input.parse()?;
        let ident_str = ident.to_string();

        match ident_str.as_str() {
            "command" => {
                if input.peek(syn::token::Brace) {
                    Self::parse_command_object_literal(input, _custom_verbs)
                } else if input.peek(syn::token::Paren) {
                    Self::parse_command_fluent(input)
                } else {
                    Err(Error::new(
                        ident.span(),
                        "expected '(' or '{' after 'command'",
                    ))
                }
            }
            "wait" => {
                if input.peek(syn::token::Brace) {
                    Self::parse_wait_object_literal(input)
                } else {
                    Ok(StepDef::Wait(WaitStepDef::default()))
                }
            }
            "block" => {
                if input.peek(syn::token::Brace) {
                    Self::parse_block_object_literal(input)
                } else if input.peek(syn::token::Paren) {
                    Self::parse_block_fluent(input)
                } else {
                    Err(Error::new(
                        ident.span(),
                        "expected '(' or '{' after 'block'",
                    ))
                }
            }
            "input" => {
                if input.peek(syn::token::Brace) {
                    Self::parse_input_object_literal(input)
                } else if input.peek(syn::token::Paren) {
                    Self::parse_input_fluent(input)
                } else {
                    Err(Error::new(
                        ident.span(),
                        "expected '(' or '{' after 'input'",
                    ))
                }
            }
            "trigger" => {
                if input.peek(syn::token::Brace) {
                    Self::parse_trigger_object_literal(input)
                } else if input.peek(syn::token::Paren) {
                    Self::parse_trigger_fluent(input)
                } else {
                    Err(Error::new(
                        ident.span(),
                        "expected '(' or '{' after 'trigger'",
                    ))
                }
            }
            "group" => {
                if input.peek(syn::token::Brace) {
                    Self::parse_group_object_literal(input)
                } else if input.peek(syn::token::Paren) {
                    Self::parse_group_fluent(input)
                } else {
                    Err(Error::new(
                        ident.span(),
                        "expected '(' or '{' after 'group'",
                    ))
                }
            }
            other => Err(Error::new(
                ident.span(),
                format!(
                    "unknown step type: '{}'. Expected: command, wait, block, input, trigger, group",
                    other
                ),
            )),
        }
    }

    fn get_key(&self) -> Option<(String, proc_macro2::Span)> {
        let key_value = match self {
            StepDef::Command(c) => c.key.as_ref(),
            StepDef::Block(b) => b.key.as_ref(),
            StepDef::Input(i) => i.key.as_ref(),
            StepDef::Trigger(t) => t.key.as_ref(),
            StepDef::Group(g) => g.key.as_ref(),
            StepDef::Wait(_)
            | StepDef::Splice(_)
            | StepDef::Conditional { .. }
            | StepDef::ForLoop { .. } => None,
        };
        key_value.and_then(|kv| kv.as_literal().map(|(s, span)| (s.to_string(), span)))
    }

    fn get_depends_on(&self) -> Vec<(String, proc_macro2::Span)> {
        match self {
            StepDef::Command(c) => c
                .depends_on
                .iter()
                .filter_map(|d| d.step().map(|s| (s.to_string(), d.span())))
                .collect(),
            StepDef::Block(b) => b
                .depends_on
                .iter()
                .filter_map(|d| d.step().map(|s| (s.to_string(), d.span())))
                .collect(),
            StepDef::Input(i) => i.depends_on.clone(),
            StepDef::Trigger(t) => t.depends_on.clone(),
            StepDef::Group(g) => g
                .depends_on
                .iter()
                .filter_map(|d| d.step().map(|s| (s.to_string(), d.span())))
                .collect(),
            StepDef::Wait(w) => w.depends_on.clone(),
            StepDef::Splice(_) | StepDef::Conditional { .. } | StepDef::ForLoop { .. } => {
                Vec::new()
            }
        }
    }

    /// Parse command step with fluent syntax: command(cmd!("...")).method()
    /// Raw strings are not allowed - must use cmd!() for bashrs validation.
    fn parse_command_fluent(input: ParseStream) -> Result<Self> {
        let content;
        syn::parenthesized!(content in input);
        let mut step = if content.peek(Ident) {
            let ident: Ident = content.parse()?;
            if ident == "cmd" || ident == "bazel" {
                content.parse::<Token![!]>()?;
                let cmd_content;
                syn::parenthesized!(cmd_content in content);
                if ident == "cmd" {
                    let parsed: CmdMacroInput = cmd_content.parse()?;
                    let cmd_expr = CmdExpr::from_lit_str(&parsed.command)?.with_env(parsed.env);
                    CommandStepDef::new_with_cmd(cmd_expr)
                } else {
                    #[cfg(feature = "bazel")]
                    {
                        let parsed = BazelMacroInput::parse_embedded(&cmd_content)?;
                        let bazel_expr = BazelExpr::from_lit_str(
                            &parsed.command,
                            parsed.validate_targets,
                            parsed.dry_run,
                            &parsed.custom_verbs,
                        )?
                        .with_env(parsed.env);
                        CommandStepDef::new_with_bazel(bazel_expr)
                    }
                    #[cfg(not(feature = "bazel"))]
                    {
                        return Err(Error::new(
                            ident.span(),
                            "bazel! requires the 'bazel' feature. Add `features = [\"bazel\"]` to your dependency.",
                        ));
                    }
                }
            } else {
                return Err(Error::new(
                    ident.span(),
                    format!("expected cmd!(\"...\") or bazel!(\"...\"), got '{}'", ident),
                ));
            }
        } else if content.peek(LitStr) {
            let lit: LitStr = content.parse()?;
            return Err(Error::new(
                lit.span(),
                "Raw string commands are not allowed. Use cmd!(\"...\") for shell validation.\n\
                 Change: command(\"...\") to command(cmd!(\"...\"))",
            ));
        } else {
            return Err(Error::new(content.span(), "expected cmd!(\"...\")"));
        };

        while input.peek(Token![.]) {
            input.parse::<Token![.]>()?;
            let method: Ident = input.parse()?;
            let args;
            syn::parenthesized!(args in input);

            match strip_raw_ident(&method.to_string()) {
                "label" => {
                    step.label = Some(args.parse()?);
                }
                "key" => {
                    step.key = Some(KeyValue::parse(&args)?);
                }
                "depends_on" => {
                    step.depends_on.push(DependsOnEntry::parse(&args)?);
                }
                "env" => {
                    let var_name: Ident = args.parse()?;
                    args.parse::<Token![,]>()?;
                    let var_value = DynamicValue::parse(&args)?;
                    step.env.push((var_name.to_string(), var_value));
                }
                "command" => {
                    // Add another command to the step
                    let ident: Ident = args.parse()?;
                    if ident == "cmd" || ident == "bazel" {
                        args.parse::<Token![!]>()?;
                        let cmd_content;
                        syn::parenthesized!(cmd_content in args);
                        if ident == "cmd" {
                            let parsed: CmdMacroInput = cmd_content.parse()?;
                            let cmd_expr =
                                CmdExpr::from_lit_str(&parsed.command)?.with_env(parsed.env);
                            step.commands.push(CommandValue::from_cmd(cmd_expr));
                        } else {
                            #[cfg(feature = "bazel")]
                            {
                                let parsed = BazelMacroInput::parse_embedded(&cmd_content)?;
                                let bazel_expr = BazelExpr::from_lit_str(
                                    &parsed.command,
                                    parsed.validate_targets,
                                    parsed.dry_run,
                                    &parsed.custom_verbs,
                                )?
                                .with_env(parsed.env);
                                step.commands.push(CommandValue::from_bazel(bazel_expr));
                            }
                            #[cfg(not(feature = "bazel"))]
                            {
                                return Err(Error::new(
                                    ident.span(),
                                    "bazel! requires the 'bazel' feature",
                                ));
                            }
                        }
                    } else {
                        return Err(Error::new(
                            ident.span(),
                            format!("expected cmd!(\"...\") or bazel!(\"...\"), got '{}'", ident),
                        ));
                    }
                }
                "timeout_in_minutes" => {
                    step.timeout_in_minutes = Some(TimeoutValue::parse(&args)?);
                }
                "soft_fail" => {
                    step.soft_fail = SoftFailDef::Bool(true);
                }
                "parallelism" => {
                    let p: syn::LitInt = args.parse()?;
                    step.parallelism = Some(p);
                }
                "artifact_paths" => {
                    let path: LitStr = args.parse()?;
                    step.artifact_paths.push(ArtifactPathEntry::Literal(path));
                }
                "agents" => {
                    if args.peek(syn::token::Brace) {
                        let agents_content;
                        braced!(agents_content in args);
                        while !agents_content.is_empty() {
                            let agent_key: Ident = agents_content.parse()?;
                            agents_content.parse::<Token![:]>()?;
                            let agent_value = DynamicValue::parse(&agents_content)?;
                            step.agents.push((agent_key.to_string(), agent_value));
                            if agents_content.peek(Token![,]) {
                                agents_content.parse::<Token![,]>()?;
                            }
                        }
                    } else {
                        let agent_key: Ident = args.parse()?;
                        args.parse::<Token![,]>()?;
                        let agent_value = DynamicValue::parse(&args)?;
                        step.agents.push((agent_key.to_string(), agent_value));
                    }
                }
                "branches" => {
                    let branch: LitStr = args.parse()?;
                    step.branches.push(branch);
                }
                "if" => {
                    let condition: LitStr = args.parse()?;
                    if let Err(errors) =
                        buildkite_conditional::validate_condition(&condition.value())
                    {
                        return Err(Error::new(
                            condition.span(),
                            format!("Invalid Buildkite conditional: {}", errors.join("; ")),
                        ));
                    }
                    step.if_condition = Some(DynamicValue::Literal(condition.value()));
                }
                "cache" => {
                    let path: LitStr = args.parse()?;
                    match &mut step.cache {
                        None => step.cache = Some(CacheConfig::Array(vec![path])),
                        Some(CacheConfig::Array(paths))
                        | Some(CacheConfig::Object { paths, .. }) => paths.push(path),
                        Some(CacheConfig::String(prev)) => {
                            let prev = prev.clone();
                            step.cache = Some(CacheConfig::Array(vec![prev, path]));
                        }
                    }
                }
                "retry" => {
                    let retry_value = NestedValue::parse(&args)?;
                    if let NestedValue::Object(pairs) = retry_value {
                        let mut config = RetryConfig::default();
                        for (k, v) in pairs {
                            match k.as_str() {
                                "automatic" => config.automatic = Some(v),
                                "manual" => config.manual = Some(v),
                                _ => {}
                            }
                        }
                        step.retry = Some(config);
                    }
                }
                "retry_automatic" => {
                    let limit: syn::LitInt = args.parse()?;
                    let limit_val: i64 = limit.base10_parse()?;
                    let config = RetryConfig {
                        automatic: Some(NestedValue::Object(vec![(
                            "limit".to_string(),
                            NestedValue::Int(limit_val),
                        )])),
                        manual: None,
                    };
                    step.retry = Some(config);
                }
                "plugin" => {
                    let name: LitStr = args.parse()?;
                    args.parse::<Token![,]>()?;
                    let config = PluginConfigValue::parse(&args)?;
                    step.plugins
                        .push(PluginConfigValue::Object(vec![(name.value(), config)]));
                }
                "notify_slack" => {
                    let channel: LitStr = args.parse()?;
                    step.notify.push(NestedValue::Object(vec![(
                        "slack".to_string(),
                        NestedValue::String(channel.value()),
                    )]));
                }
                "matrix" => {
                    let matrix_value = NestedValue::parse(&args)?;
                    step.matrix = Some(matrix_value);
                }
                "concurrency" => {
                    step.concurrency = Some(ConcurrencyValue::parse(&args)?);
                }
                "concurrency_group" => {
                    let group: LitStr = args.parse()?;
                    step.concurrency_group = Some(DynamicValue::Literal(group.value()));
                }
                "skip" => {
                    if args.is_empty() {
                        step.skip = Some(SkipValue::Bool(true));
                    } else {
                        let reason: LitStr = args.parse()?;
                        step.skip = Some(SkipValue::Reason(reason.value()));
                    }
                }
                "priority" => {
                    let p: syn::LitInt = args.parse()?;
                    step.priority = Some(p);
                }
                "allow_dependency_failure" => {
                    step.allow_dependency_failure = true;
                }
                other => {
                    return Err(Error::new(
                        method.span(),
                        format!("unknown command step method: {}", other),
                    ));
                }
            }
        }

        Ok(StepDef::Command(step))
    }

    /// Parse command step with object-literal syntax: command { command: "...", label: "..." }
    fn parse_command_object_literal(
        input: ParseStream,
        #[allow(unused_variables)] pipeline_custom_verbs: &[String],
    ) -> Result<Self> {
        let content;
        braced!(content in input);

        let mut step = CommandStepDef::new_empty();
        #[cfg(feature = "bazel")]
        let mut step_custom_verbs: Vec<String> = Vec::new();
        #[cfg(feature = "bazel")]
        let mut validate_targets = true;
        #[cfg(feature = "bazel")]
        let mut dry_run = false;

        while !content.is_empty() {
            let field: Ident = content.parse()?;
            content.parse::<Token![:]>()?;

            match strip_raw_ident(&field.to_string()) {
                "command" => {
                    if content.peek(Ident) {
                        let ident: Ident = content.parse()?;
                        if ident == "cmd" || ident == "bazel" {
                            content.parse::<Token![!]>()?;
                            let cmd_content;
                            syn::parenthesized!(cmd_content in content);
                            if ident == "cmd" {
                                let parsed: CmdMacroInput = cmd_content.parse()?;
                                let cmd_expr =
                                    CmdExpr::from_lit_str(&parsed.command)?.with_env(parsed.env);
                                step.commands.push(CommandValue::from_cmd(cmd_expr));
                            } else {
                                #[cfg(feature = "bazel")]
                                {
                                    let parsed = BazelMacroInput::parse_embedded(&cmd_content)?;
                                    let bazel_expr = BazelExpr::from_lit_str(
                                        &parsed.command,
                                        parsed.validate_targets,
                                        parsed.dry_run,
                                        &parsed.custom_verbs,
                                    )?
                                    .with_env(parsed.env);
                                    step.commands.push(CommandValue::from_bazel(bazel_expr));
                                }
                                #[cfg(not(feature = "bazel"))]
                                {
                                    return Err(Error::new(
                                        ident.span(),
                                        "bazel! requires the 'bazel' feature. Add `features = [\"bazel\"]` to your dependency.",
                                    ));
                                }
                            }
                        } else if ident == "runtime" {
                            content.parse::<Token![!]>()?;
                            let rt_content;
                            syn::parenthesized!(rt_content in content);
                            let expr: syn::Expr = rt_content.parse()?;
                            step.commands.push(CommandValue::from_runtime(expr));
                        } else {
                            return Err(Error::new(
                                ident.span(),
                                format!(
                                    "expected cmd!(\"...\"), bazel!(\"...\"), or runtime!(...), got '{}'",
                                    ident
                                ),
                            ));
                        }
                    } else if content.peek(LitStr) {
                        let lit: LitStr = content.parse()?;
                        return Err(Error::new(
                            lit.span(),
                            "Raw string commands are not allowed. Use cmd!(\"...\") for shell validation.\n\
                             Change: command: \"...\" to command: cmd!(\"...\")",
                        ));
                    } else {
                        return Err(Error::new(content.span(), "expected cmd!(\"...\")"));
                    }
                }
                "commands" => {
                    if content.peek(Ident) {
                        let ident: Ident = content.parse()?;
                        if ident == "runtime" {
                            content.parse::<Token![!]>()?;
                            let rt_content;
                            syn::parenthesized!(rt_content in content);
                            let expr: syn::Expr = rt_content.parse()?;
                            step.runtime_commands = Some(expr);
                        } else {
                            return Err(Error::new(
                                ident.span(),
                                format!("expected [...] or runtime!(...), got '{}'", ident),
                            ));
                        }
                    } else {
                        let cmds_content;
                        bracketed!(cmds_content in content);
                        while !cmds_content.is_empty() {
                            if cmds_content.peek(Token![..]) {
                                let dots: Token![..] = cmds_content.parse()?;
                                let expr: syn::Expr = cmds_content.parse()?;
                                step.commands
                                    .push(CommandValue::from_spread(expr, dots.spans[0]));
                            } else if cmds_content.peek(Ident) {
                                let ident: Ident = cmds_content.parse()?;
                                let ident_str = ident.to_string();
                                if ident_str == "cmd" || ident_str == "bazel" {
                                    cmds_content.parse::<Token![!]>()?;
                                    let cmd_content;
                                    syn::parenthesized!(cmd_content in cmds_content);
                                    if ident_str == "cmd" {
                                        let parsed: CmdMacroInput = cmd_content.parse()?;
                                        let cmd_expr = CmdExpr::from_lit_str(&parsed.command)?
                                            .with_env(parsed.env);
                                        step.commands.push(CommandValue::from_cmd(cmd_expr));
                                    } else {
                                        #[cfg(feature = "bazel")]
                                        {
                                            let parsed =
                                                BazelMacroInput::parse_embedded(&cmd_content)?;
                                            let bazel_expr = BazelExpr::from_lit_str(
                                                &parsed.command,
                                                parsed.validate_targets,
                                                parsed.dry_run,
                                                &parsed.custom_verbs,
                                            )?
                                            .with_env(parsed.env);
                                            step.commands
                                                .push(CommandValue::from_bazel(bazel_expr));
                                        }
                                        #[cfg(not(feature = "bazel"))]
                                        {
                                            return Err(Error::new(
                                                ident.span(),
                                                "bazel! requires the 'bazel' feature",
                                            ));
                                        }
                                    }
                                } else if ident_str == "runtime" {
                                    cmds_content.parse::<Token![!]>()?;
                                    let rt_content;
                                    syn::parenthesized!(rt_content in cmds_content);
                                    let expr: syn::Expr = rt_content.parse()?;
                                    step.commands.push(CommandValue::from_runtime(expr));
                                } else if ident_str.starts_with("bazel_")
                                    || ident_str == "bazel_command"
                                {
                                    #[cfg(feature = "bazel")]
                                    {
                                        let cmd_value = Self::parse_structured_bazel_in_commands(
                                            &cmds_content,
                                            &ident,
                                            ident.span(),
                                            validate_targets,
                                            dry_run,
                                            pipeline_custom_verbs,
                                            &step_custom_verbs,
                                        )?;
                                        step.commands.push(cmd_value);
                                    }
                                    #[cfg(not(feature = "bazel"))]
                                    {
                                        return Err(Error::new(
                                            ident.span(),
                                            "bazel_* commands require the 'bazel' feature. Add `features = [\"bazel\"]` to your dependency.",
                                        ));
                                    }
                                } else {
                                    return Err(Error::new(
                                        ident.span(),
                                        format!(
                                            "expected cmd!(\"...\"), bazel!(\"...\"), runtime!(...), or bazel_* {{ ... }}, got '{}'",
                                            ident_str
                                        ),
                                    ));
                                }
                            } else {
                                return Err(Error::new(
                                    cmds_content.span(),
                                    "expected cmd!(\"...\"), bazel!(\"...\"), runtime!(...), or bazel_* {{ ... }} in commands array",
                                ));
                            }
                            if cmds_content.peek(Token![,]) {
                                cmds_content.parse::<Token![,]>()?;
                            }
                        }
                    }
                }
                "label" => {
                    step.label = Some(content.parse()?);
                }
                "key" => {
                    step.key = Some(KeyValue::parse(&content)?);
                }
                "env" => {
                    let env_content;
                    braced!(env_content in content);
                    while !env_content.is_empty() {
                        let var_name: Ident = env_content.parse()?;
                        env_content.parse::<Token![:]>()?;
                        let var_value = DynamicValue::parse(&env_content)?;
                        step.env.push((var_name.to_string(), var_value));
                        if env_content.peek(Token![,]) {
                            env_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "depends_on" => {
                    DependsOnEntry::parse_field(
                        &content,
                        &mut step.depends_on,
                        &mut step.explicit_empty_depends_on,
                    )?;
                }
                "timeout_in_minutes" => {
                    step.timeout_in_minutes = Some(TimeoutValue::parse(&content)?);
                }
                "soft_fail" => {
                    step.soft_fail = SoftFailDef::parse(&content)?;
                }
                "parallelism" => {
                    let p: syn::LitInt = content.parse()?;
                    step.parallelism = Some(p);
                }
                "artifact_paths" => {
                    ArtifactPathEntry::parse_field(&content, &mut step.artifact_paths)?;
                }
                "agents" => {
                    let agents_content;
                    braced!(agents_content in content);
                    while !agents_content.is_empty() {
                        let agent_key: Ident = agents_content.parse()?;
                        agents_content.parse::<Token![:]>()?;
                        let agent_value = DynamicValue::parse(&agents_content)?;
                        step.agents.push((agent_key.to_string(), agent_value));
                        if agents_content.peek(Token![,]) {
                            agents_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "branches" => {
                    let branches_content;
                    bracketed!(branches_content in content);
                    while !branches_content.is_empty() {
                        let branch: LitStr = branches_content.parse()?;
                        step.branches.push(branch);
                        if branches_content.peek(Token![,]) {
                            branches_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "condition" | "if" => {
                    if content.peek(LitStr) {
                        let condition: LitStr = content.parse()?;
                        if let Err(errors) =
                            buildkite_conditional::validate_condition(&condition.value())
                        {
                            return Err(Error::new(
                                condition.span(),
                                format!("Invalid Buildkite conditional: {}", errors.join("; ")),
                            ));
                        }
                        step.if_condition = Some(DynamicValue::Literal(condition.value()));
                    } else {
                        step.if_condition = Some(DynamicValue::parse(&content)?);
                    }
                }
                "cache" => {
                    step.cache = Some(CacheConfig::parse(&content)?);
                }
                "retry" => {
                    let retry_value = NestedValue::parse(&content)?;
                    if let NestedValue::Object(pairs) = retry_value {
                        let mut config = RetryConfig::default();
                        for (k, v) in pairs {
                            match k.as_str() {
                                "automatic" => config.automatic = Some(v),
                                "manual" => config.manual = Some(v),
                                _ => {}
                            }
                        }
                        step.retry = Some(config);
                    }
                }
                "no_default_plugins" => {
                    let val: syn::LitBool = content.parse()?;
                    step.no_default_plugins = val.value();
                }
                "preset" => {
                    step.preset = Some(content.parse()?);
                }
                "if_changed" => {
                    step.if_changed = Some(IfChangedValue::parse(&content)?);
                }
                "plugins" => {
                    if !step.extra_plugins.is_empty() {
                        return Err(Error::new(
                            field.span(),
                            "cannot specify both `plugins` and `extra_plugins` on the same step",
                        ));
                    }
                    let plugins_content;
                    bracketed!(plugins_content in content);
                    while !plugins_content.is_empty() {
                        let plugin = PluginConfigValue::parse_list_item(&plugins_content)?;
                        step.plugins.push(plugin);
                        if plugins_content.peek(Token![,]) {
                            plugins_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "extra_plugins" => {
                    if !step.plugins.is_empty() {
                        return Err(Error::new(
                            field.span(),
                            "cannot specify both `plugins` and `extra_plugins` on the same step",
                        ));
                    }
                    let plugins_content;
                    bracketed!(plugins_content in content);
                    while !plugins_content.is_empty() {
                        let plugin = PluginConfigValue::parse_list_item(&plugins_content)?;
                        step.extra_plugins.push(plugin);
                        if plugins_content.peek(Token![,]) {
                            plugins_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "notify" => {
                    let notify_content;
                    bracketed!(notify_content in content);
                    while !notify_content.is_empty() {
                        let notification = NestedValue::parse(&notify_content)?;
                        step.notify.push(notification);
                        if notify_content.peek(Token![,]) {
                            notify_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "matrix" => {
                    let matrix_value = NestedValue::parse(&content)?;
                    step.matrix = Some(matrix_value);
                }
                "concurrency" => {
                    step.concurrency = Some(ConcurrencyValue::parse(&content)?);
                }
                "concurrency_group" => {
                    step.concurrency_group = Some(DynamicValue::parse(&content)?);
                }
                "skip" => {
                    if content.peek(syn::LitBool) {
                        let val: syn::LitBool = content.parse()?;
                        step.skip = Some(SkipValue::Bool(val.value()));
                    } else {
                        let reason: LitStr = content.parse()?;
                        step.skip = Some(SkipValue::Reason(reason.value()));
                    }
                }
                "priority" => {
                    let p: syn::LitInt = content.parse()?;
                    step.priority = Some(p);
                }
                "allow_dependency_failure" => {
                    let val: syn::LitBool = content.parse()?;
                    step.allow_dependency_failure = val.value();
                }
                #[cfg(feature = "bazel")]
                "custom_verbs" => {
                    let verbs_content;
                    bracketed!(verbs_content in content);
                    while !verbs_content.is_empty() {
                        let v: LitStr = verbs_content.parse()?;
                        step_custom_verbs.push(v.value());
                        if verbs_content.peek(Token![,]) {
                            verbs_content.parse::<Token![,]>()?;
                        }
                    }
                }
                #[cfg(feature = "bazel")]
                "validate_targets" => {
                    let val: syn::LitBool = content.parse()?;
                    validate_targets = val.value();
                }
                #[cfg(feature = "bazel")]
                "dry_run" => {
                    let val: syn::LitBool = content.parse()?;
                    dry_run = val.value();
                }
                other => {
                    return Err(Error::new(
                        field.span(),
                        format!("unknown command step field: {}", other),
                    ));
                }
            }
            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        }
        if step.commands.is_empty() && step.runtime_commands.is_none() {
            return Err(Error::new(
                input.span(),
                "command step requires 'command' or 'commands' field",
            ));
        }

        #[cfg(feature = "bazel")]
        Self::default_off_invocation_id_for_multi_bazel_steps(&mut step.commands);

        Ok(StepDef::Command(step))
    }

    #[cfg(feature = "bazel")]
    fn default_off_invocation_id_for_multi_bazel_steps(commands: &mut [CommandValue]) {
        let bazel_count = commands
            .iter()
            .filter(|c| {
                matches!(
                    &c.0,
                    CommandSource::Bazel(_) | CommandSource::DynamicBazel { .. }
                )
            })
            .count();
        if bazel_count <= 1 {
            return;
        }
        for cmd in commands.iter_mut() {
            match &mut cmd.0 {
                CommandSource::Bazel(bazel) => {
                    if bazel
                        .bep_overrides
                        .use_buildkite_job_invocation_id
                        .is_none()
                    {
                        bazel.bep_overrides.use_buildkite_job_invocation_id = Some(false);
                    }
                }
                CommandSource::DynamicBazel { bep_overrides, .. }
                    if bep_overrides.use_buildkite_job_invocation_id.is_none() =>
                {
                    bep_overrides.use_buildkite_job_invocation_id = Some(false);
                }
                _ => {}
            }
        }
    }

    #[cfg(feature = "bazel")]
    fn validate_target_patterns(pattern: &str) -> std::result::Result<(), String> {
        for part in pattern.split_whitespace() {
            let is_valid = part.starts_with("//")
                || part.starts_with("@")
                || part.starts_with(':')
                || part.starts_with("-//")
                || part.starts_with("-@")
                || part.starts_with("-:")
                || part == "...";

            if !is_valid {
                if part.starts_with('-') {
                    return Err(format!(
                        "Invalid target pattern '{}': flags belong in flags:, not target_patterns:",
                        part
                    ));
                }
                return Err(format!("Invalid target pattern: '{}'", part));
            }
        }
        Ok(())
    }

    #[cfg(feature = "bazel")]
    fn parse_bazel_command_step(
        input: ParseStream,
        fixed_verb: Option<&str>,
        step_span: proc_macro2::Span,
        pipeline_custom_verbs: &[String],
    ) -> Result<Self> {
        let content;
        braced!(content in input);

        let mut step = CommandStepDef::new_empty();
        let mut verb: Option<String> = fixed_verb.map(|s| s.to_string());
        let mut startup_flags: Vec<String> = Vec::new();
        let mut target_patterns: Option<DynamicValue> = None;
        let mut target_patterns_span: Option<proc_macro2::Span> = None;
        let mut flags_value: Option<DynamicValue> = None;
        let mut extra_flags: Vec<String> = Vec::new();
        let mut dynamic_flags: Vec<BazelFlagItem> = Vec::new();
        let mut args: Vec<BazelArgItem> = Vec::new();
        let mut validate_targets = true;
        let mut dry_run = false;
        let mut step_custom_verbs: Vec<String> = Vec::new();
        let mut bep_overrides = BazelBepOverrides::default();
        let mut cmd_env: Option<CmdEnvSpec> = None;

        while !content.is_empty() {
            let field: Ident = content.parse()?;
            content.parse::<Token![:]>()?;

            match strip_raw_ident(&field.to_string()) {
                "verb" => {
                    if fixed_verb.is_some() {
                        return Err(Error::new(
                            field.span(),
                            "verb cannot be specified when using bazel_build, bazel_test, etc.",
                        ));
                    }
                    let v: LitStr = content.parse()?;
                    verb = Some(v.value());
                }
                "startup_flags" => {
                    if content.peek(syn::token::Bracket) {
                        let sf_content;
                        bracketed!(sf_content in content);
                        while !sf_content.is_empty() {
                            let f: LitStr = sf_content.parse()?;
                            startup_flags.push(f.value());
                            if sf_content.peek(Token![,]) {
                                sf_content.parse::<Token![,]>()?;
                            }
                        }
                    } else {
                        let f: LitStr = content.parse()?;
                        startup_flags.push(f.value());
                    }
                }
                "cmd_env" => {
                    cmd_env = Some(CmdEnvSpec::parse(&content)?);
                }
                "target_patterns" => {
                    target_patterns_span = Some(field.span());
                    target_patterns = Some(DynamicValue::parse(&content)?);
                }
                "target_pattern_file" => {
                    let tpf = DynamicValue::parse(&content)?;
                    match tpf {
                        DynamicValue::Literal(s) => {
                            extra_flags.push(format!("--target_pattern_file={s}"));
                        }
                        other => {
                            let inner = other.to_tokens();
                            let expr: syn::Expr = syn::parse_quote! {
                                format!("--target_pattern_file={}", #inner)
                            };
                            dynamic_flags.push(BazelFlagItem::Value(DynamicValue::Runtime(expr)));
                        }
                    }
                }
                "flags" => {
                    if content.peek(syn::token::Bracket) {
                        let flags_content;
                        bracketed!(flags_content in content);
                        let mut parsed: Vec<BazelFlagItem> = Vec::new();
                        while !flags_content.is_empty() {
                            parsed.push(BazelFlagItem::parse(&flags_content)?);
                            if flags_content.peek(Token![,]) {
                                flags_content.parse::<Token![,]>()?;
                            }
                        }
                        let all_lit = parsed
                            .iter()
                            .all(|f| matches!(f, BazelFlagItem::Value(DynamicValue::Literal(_))));
                        if all_lit {
                            let joined: Vec<String> = parsed
                                .into_iter()
                                .filter_map(|f| match f {
                                    BazelFlagItem::Value(DynamicValue::Literal(s)) => Some(s),
                                    _ => None,
                                })
                                .collect();
                            flags_value = Some(DynamicValue::Literal(joined.join(" ")));
                        } else {
                            dynamic_flags.extend(parsed);
                        }
                    } else {
                        flags_value = Some(DynamicValue::parse(&content)?);
                    }
                }
                "config" => {
                    if content.peek(syn::token::Bracket) {
                        let configs_content;
                        bracketed!(configs_content in content);
                        while !configs_content.is_empty() {
                            let c: LitStr = configs_content.parse()?;
                            extra_flags.push(format!("--config={}", c.value()));
                            if configs_content.peek(Token![,]) {
                                configs_content.parse::<Token![,]>()?;
                            }
                        }
                    } else {
                        let c: LitStr = content.parse()?;
                        extra_flags.push(format!("--config={}", c.value()));
                    }
                }
                "compilation_mode" => {
                    let mode: LitStr = content.parse()?;
                    extra_flags.push(format!("--compilation_mode={}", mode.value()));
                }
                "build_tag_filters" => {
                    if content.peek(syn::token::Bracket) {
                        let filters_content;
                        bracketed!(filters_content in content);
                        let mut filters: Vec<String> = Vec::new();
                        while !filters_content.is_empty() {
                            let f: LitStr = filters_content.parse()?;
                            filters.push(f.value());
                            if filters_content.peek(Token![,]) {
                                filters_content.parse::<Token![,]>()?;
                            }
                        }
                        extra_flags.push(format!("--build_tag_filters={}", filters.join(",")));
                    } else {
                        let f: LitStr = content.parse()?;
                        extra_flags.push(format!("--build_tag_filters={}", f.value()));
                    }
                }
                "test_tag_filters" => {
                    if content.peek(syn::token::Bracket) {
                        let filters_content;
                        bracketed!(filters_content in content);
                        let mut filters: Vec<String> = Vec::new();
                        while !filters_content.is_empty() {
                            let f: LitStr = filters_content.parse()?;
                            filters.push(f.value());
                            if filters_content.peek(Token![,]) {
                                filters_content.parse::<Token![,]>()?;
                            }
                        }
                        extra_flags.push(format!("--test_tag_filters={}", filters.join(",")));
                    } else {
                        let f: LitStr = content.parse()?;
                        extra_flags.push(format!("--test_tag_filters={}", f.value()));
                    }
                }
                "validate_targets" => {
                    let val: syn::LitBool = content.parse()?;
                    validate_targets = val.value();
                }
                "dry_run" => {
                    let val: syn::LitBool = content.parse()?;
                    dry_run = val.value();
                }
                "use_buildkite_job_invocation_id" => {
                    let val: syn::LitBool = content.parse()?;
                    bep_overrides.use_buildkite_job_invocation_id = Some(val.value());
                }
                "set_build_event_binary_file_path" => {
                    let val: syn::LitBool = content.parse()?;
                    bep_overrides.set_build_event_binary_file_path = Some(val.value());
                }
                "set_execution_log_compact_file_path" => {
                    let val: syn::LitBool = content.parse()?;
                    bep_overrides.set_execution_log_compact_file_path = Some(val.value());
                }
                "args" => {
                    BazelArgItem::parse_field(&content, &mut args)?;
                }
                "custom_verbs" => {
                    let verbs_content;
                    bracketed!(verbs_content in content);
                    while !verbs_content.is_empty() {
                        let v: LitStr = verbs_content.parse()?;
                        step_custom_verbs.push(v.value());
                        if verbs_content.peek(Token![,]) {
                            verbs_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "label" => {
                    step.label = Some(content.parse()?);
                }
                "key" => {
                    step.key = Some(KeyValue::parse(&content)?);
                }
                "env" => {
                    let env_content;
                    braced!(env_content in content);
                    while !env_content.is_empty() {
                        let var_name: Ident = env_content.parse()?;
                        env_content.parse::<Token![:]>()?;
                        let var_value = DynamicValue::parse(&env_content)?;
                        step.env.push((var_name.to_string(), var_value));
                        if env_content.peek(Token![,]) {
                            env_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "depends_on" => {
                    DependsOnEntry::parse_field(
                        &content,
                        &mut step.depends_on,
                        &mut step.explicit_empty_depends_on,
                    )?;
                }
                "timeout_in_minutes" => {
                    step.timeout_in_minutes = Some(TimeoutValue::parse(&content)?);
                }
                "soft_fail" => {
                    step.soft_fail = SoftFailDef::parse(&content)?;
                }
                "parallelism" => {
                    let p: syn::LitInt = content.parse()?;
                    step.parallelism = Some(p);
                }
                "artifact_paths" => {
                    ArtifactPathEntry::parse_field(&content, &mut step.artifact_paths)?;
                }
                "agents" => {
                    let agents_content;
                    braced!(agents_content in content);
                    while !agents_content.is_empty() {
                        let agent_key: Ident = agents_content.parse()?;
                        agents_content.parse::<Token![:]>()?;
                        let agent_value = DynamicValue::parse(&agents_content)?;
                        step.agents.push((agent_key.to_string(), agent_value));
                        if agents_content.peek(Token![,]) {
                            agents_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "branches" => {
                    let branches_content;
                    bracketed!(branches_content in content);
                    while !branches_content.is_empty() {
                        let branch: LitStr = branches_content.parse()?;
                        step.branches.push(branch);
                        if branches_content.peek(Token![,]) {
                            branches_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "condition" | "if" => {
                    step.if_condition = Some(DynamicValue::parse(&content)?);
                }
                "retry" => {
                    let retry_value = NestedValue::parse(&content)?;
                    if let NestedValue::Object(pairs) = retry_value {
                        let mut config = RetryConfig::default();
                        for (k, v) in pairs {
                            match k.as_str() {
                                "automatic" => config.automatic = Some(v),
                                "manual" => config.manual = Some(v),
                                _ => {}
                            }
                        }
                        step.retry = Some(config);
                    }
                }
                "skip" => {
                    if content.peek(syn::LitBool) {
                        let val: syn::LitBool = content.parse()?;
                        step.skip = Some(SkipValue::Bool(val.value()));
                    } else {
                        let reason: LitStr = content.parse()?;
                        step.skip = Some(SkipValue::Reason(reason.value()));
                    }
                }
                "allow_dependency_failure" => {
                    let val: syn::LitBool = content.parse()?;
                    step.allow_dependency_failure = val.value();
                }
                "plugins" => {
                    if !step.extra_plugins.is_empty() {
                        return Err(Error::new(
                            field.span(),
                            "cannot specify both `plugins` and `extra_plugins` on the same step",
                        ));
                    }
                    let plugins_content;
                    bracketed!(plugins_content in content);
                    while !plugins_content.is_empty() {
                        let plugin = PluginConfigValue::parse_list_item(&plugins_content)?;
                        step.plugins.push(plugin);
                        if plugins_content.peek(Token![,]) {
                            plugins_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "extra_plugins" => {
                    if !step.plugins.is_empty() {
                        return Err(Error::new(
                            field.span(),
                            "cannot specify both `plugins` and `extra_plugins` on the same step",
                        ));
                    }
                    let plugins_content;
                    bracketed!(plugins_content in content);
                    while !plugins_content.is_empty() {
                        let plugin = PluginConfigValue::parse_list_item(&plugins_content)?;
                        step.extra_plugins.push(plugin);
                        if plugins_content.peek(Token![,]) {
                            plugins_content.parse::<Token![,]>()?;
                        }
                    }
                }
                other => {
                    return Err(Error::new(
                        field.span(),
                        format!("unknown bazel step field: {}", other),
                    ));
                }
            }
            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        }

        let verb =
            verb.ok_or_else(|| Error::new(step_span, "bazel_command requires 'verb' field"))?;

        let has_dynamic = !startup_flags.is_empty()
            || !dynamic_flags.is_empty()
            || target_patterns.as_ref().is_some_and(|t| t.is_dynamic())
            || flags_value.as_ref().is_some_and(|f| f.is_dynamic())
            || args.iter().any(|a| a.needs_dynamic());

        if has_dynamic {
            if let Some(t) = target_patterns.as_ref().and_then(|t| t.as_literal())
                && validate_targets
                && !t.is_empty()
            {
                if let Err(e) = Self::validate_target_patterns(t) {
                    return Err(Error::new(target_patterns_span.unwrap_or(step_span), e));
                }
                if let Ok((workspace, script_dir)) = bazel::find_bazel_workspace_and_script_dir() {
                    let current_pkg = targets::get_current_package(&workspace, &script_dir);
                    let target_args: Vec<&str> = t.split_whitespace().collect();
                    if let Err(e) = bazel::fast_validate_targets(
                        &target_args,
                        &workspace,
                        current_pkg.as_deref(),
                    ) {
                        return Err(Error::new(target_patterns_span.unwrap_or(step_span), e));
                    }
                }
            }
            step.commands
                .push(CommandValue::from_dynamic_bazel_with_overrides(
                    startup_flags,
                    verb.clone(),
                    flags_value,
                    extra_flags.clone(),
                    dynamic_flags,
                    target_patterns,
                    args,
                    bep_overrides,
                    cmd_env,
                    validate_targets,
                ));
        } else {
            let target_str = target_patterns
                .as_ref()
                .and_then(|t| t.as_literal())
                .map(|s| s.to_string());

            if let Some(ref t) = target_str
                && validate_targets
                && !t.is_empty()
                && let Err(e) = Self::validate_target_patterns(t)
            {
                return Err(Error::new(target_patterns_span.unwrap_or(step_span), e));
            }

            if validate_targets
                && let Some(ref t) = target_str
                && !t.is_empty()
                && let Ok((workspace, script_dir)) = bazel::find_bazel_workspace_and_script_dir()
            {
                let current_pkg = targets::get_current_package(&workspace, &script_dir);
                let target_args: Vec<&str> = t.split_whitespace().collect();
                if let Err(e) =
                    bazel::fast_validate_targets(&target_args, &workspace, current_pkg.as_deref())
                {
                    return Err(Error::new(target_patterns_span.unwrap_or(step_span), e));
                }
            }

            let has_subtraction = target_str.as_ref().is_some_and(|t| {
                t.split_whitespace()
                    .any(|p| p.starts_with("-//") || p.starts_with("-@") || p.starts_with("-:"))
            });

            let flags_have_separator = flags_value
                .as_ref()
                .and_then(|fv| fv.as_literal())
                .is_some_and(|s| s.split_whitespace().any(|f| f == "--"))
                || extra_flags.iter().any(|f| f == "--");

            let mut cmd_parts = vec![verb.clone()];

            if let Some(ref fv) = flags_value
                && let Some(flags_str) = fv.as_literal()
            {
                for flag in flags_str.split_whitespace() {
                    cmd_parts.push(flag.to_string());
                }
            }
            cmd_parts.extend(extra_flags.clone());

            if let Some(ref t) = target_str {
                if has_subtraction && !flags_have_separator {
                    cmd_parts.push("--".to_string());
                }
                cmd_parts.push(t.clone());
            }

            if !args.is_empty() {
                cmd_parts.push("--".to_string());
                cmd_parts.extend(
                    args.iter()
                        .filter_map(|a| a.as_literal().map(|s| s.to_string())),
                );
            }

            let bazel_cmd = cmd_parts.join(" ");

            let lit = LitStr::new(&bazel_cmd, step_span);
            let mut all_custom_verbs: Vec<String> = pipeline_custom_verbs.to_vec();
            all_custom_verbs.extend(step_custom_verbs);
            let bazel_expr =
                BazelExpr::from_lit_str(&lit, validate_targets, dry_run, &all_custom_verbs)?
                    .with_bep_overrides(bep_overrides)
                    .with_env(cmd_env);
            step.commands.push(CommandValue::from_bazel(bazel_expr));
        }

        Ok(StepDef::Command(step))
    }

    /// Parse a structured bazel command (`bazel_build { ... }`, etc.) from a commands array.
    #[cfg(feature = "bazel")]
    fn parse_structured_bazel_in_commands(
        cmds_content: ParseStream,
        cmd_ident: &Ident,
        step_span: proc_macro2::Span,
        validate_targets_default: bool,
        dry_run_default: bool,
        pipeline_custom_verbs: &[String],
        step_custom_verbs: &[String],
    ) -> Result<CommandValue> {
        let cmd_name = cmd_ident.to_string();

        let verb = if cmd_name == "bazel_command" {
            None
        } else if let Some(v) = cmd_name.strip_prefix("bazel_") {
            Some(v.to_string())
        } else {
            return Err(Error::new(
                cmd_ident.span(),
                format!("Expected bazel_build, bazel_test, etc. Got '{}'", cmd_name),
            ));
        };

        let cmd_content;
        braced!(cmd_content in cmds_content);

        let (cmd, _bep_index) = Self::parse_structured_bazel_body(
            &cmd_content,
            verb,
            cmd_ident.span(),
            step_span,
            validate_targets_default,
            dry_run_default,
            pipeline_custom_verbs,
            step_custom_verbs,
        )?;
        Ok(cmd)
    }

    #[cfg(feature = "bazel")]
    #[allow(clippy::too_many_arguments)]
    fn parse_structured_bazel_body(
        cmd_content: ParseStream,
        verb: Option<String>,
        ident_span: proc_macro2::Span,
        step_span: proc_macro2::Span,
        validate_targets_default: bool,
        dry_run_default: bool,
        pipeline_custom_verbs: &[String],
        step_custom_verbs: &[String],
    ) -> Result<(CommandValue, usize)> {
        let mut cmd_verb = verb;
        let mut startup_flags: Vec<String> = Vec::new();
        let mut target_patterns: Option<DynamicValue> = None;
        let mut target_patterns_span: Option<proc_macro2::Span> = None;
        let mut flags_value: Option<DynamicValue> = None;
        let mut extra_flags: Vec<String> = Vec::new();
        let mut dynamic_flags: Vec<BazelFlagItem> = Vec::new();
        let mut cmd_args: Vec<BazelArgItem> = Vec::new();
        let mut cmd_validate_targets = validate_targets_default;
        let mut cmd_dry_run = dry_run_default;
        let mut bep_overrides = BazelBepOverrides::default();
        let mut cmd_env: Option<CmdEnvSpec> = None;
        let mut bep_index: usize = 0;

        while !cmd_content.is_empty() {
            let cmd_field: Ident = cmd_content.parse()?;
            cmd_content.parse::<Token![:]>()?;

            match strip_raw_ident(&cmd_field.to_string()) {
                "verb" => {
                    if cmd_verb.is_some() {
                        return Err(Error::new(
                            cmd_field.span(),
                            "verb cannot be specified when using bazel_build, bazel_test, etc.",
                        ));
                    }
                    let v: LitStr = cmd_content.parse()?;
                    cmd_verb = Some(v.value());
                }
                "startup_flags" => {
                    if cmd_content.peek(syn::token::Bracket) {
                        let sf_content;
                        bracketed!(sf_content in cmd_content);
                        while !sf_content.is_empty() {
                            let f: LitStr = sf_content.parse()?;
                            startup_flags.push(f.value());
                            if sf_content.peek(Token![,]) {
                                sf_content.parse::<Token![,]>()?;
                            }
                        }
                    } else {
                        let f: LitStr = cmd_content.parse()?;
                        startup_flags.push(f.value());
                    }
                }
                "cmd_env" | "env" => {
                    cmd_env = Some(CmdEnvSpec::parse(&cmd_content)?);
                }
                "target_patterns" | "query" => {
                    target_patterns_span = Some(cmd_field.span());
                    target_patterns = Some(DynamicValue::parse(&cmd_content)?);
                }
                "target_pattern_file" => {
                    let tpf = DynamicValue::parse(&cmd_content)?;
                    match tpf {
                        DynamicValue::Literal(s) => {
                            extra_flags.push(format!("--target_pattern_file={s}"));
                        }
                        other => {
                            let inner = other.to_tokens();
                            let expr: syn::Expr = syn::parse_quote! {
                                format!("--target_pattern_file={}", #inner)
                            };
                            dynamic_flags.push(BazelFlagItem::Value(DynamicValue::Runtime(expr)));
                        }
                    }
                }
                "flags" => {
                    if cmd_content.peek(syn::token::Bracket) {
                        let flags_content;
                        bracketed!(flags_content in cmd_content);
                        let mut parsed: Vec<BazelFlagItem> = Vec::new();
                        while !flags_content.is_empty() {
                            parsed.push(BazelFlagItem::parse(&flags_content)?);
                            if flags_content.peek(Token![,]) {
                                flags_content.parse::<Token![,]>()?;
                            }
                        }
                        let all_lit = parsed
                            .iter()
                            .all(|f| matches!(f, BazelFlagItem::Value(DynamicValue::Literal(_))));
                        if all_lit {
                            let joined: Vec<String> = parsed
                                .into_iter()
                                .filter_map(|f| match f {
                                    BazelFlagItem::Value(DynamicValue::Literal(s)) => Some(s),
                                    _ => None,
                                })
                                .collect();
                            flags_value = Some(DynamicValue::Literal(joined.join(" ")));
                        } else {
                            dynamic_flags.extend(parsed);
                        }
                    } else {
                        flags_value = Some(DynamicValue::parse(&cmd_content)?);
                    }
                }
                "config" => {
                    if cmd_content.peek(syn::token::Bracket) {
                        let configs_content;
                        bracketed!(configs_content in cmd_content);
                        while !configs_content.is_empty() {
                            let c: LitStr = configs_content.parse()?;
                            extra_flags.push(format!("--config={}", c.value()));
                            if configs_content.peek(Token![,]) {
                                configs_content.parse::<Token![,]>()?;
                            }
                        }
                    } else {
                        let c: LitStr = cmd_content.parse()?;
                        extra_flags.push(format!("--config={}", c.value()));
                    }
                }
                "compilation_mode" => {
                    let mode: LitStr = cmd_content.parse()?;
                    extra_flags.push(format!("--compilation_mode={}", mode.value()));
                }
                "build_tag_filters" => {
                    if cmd_content.peek(syn::token::Bracket) {
                        let filters_content;
                        bracketed!(filters_content in cmd_content);
                        let mut filters: Vec<String> = Vec::new();
                        while !filters_content.is_empty() {
                            let f: LitStr = filters_content.parse()?;
                            filters.push(f.value());
                            if filters_content.peek(Token![,]) {
                                filters_content.parse::<Token![,]>()?;
                            }
                        }
                        extra_flags.push(format!("--build_tag_filters={}", filters.join(",")));
                    } else {
                        let f: LitStr = cmd_content.parse()?;
                        extra_flags.push(format!("--build_tag_filters={}", f.value()));
                    }
                }
                "test_tag_filters" => {
                    if cmd_content.peek(syn::token::Bracket) {
                        let filters_content;
                        bracketed!(filters_content in cmd_content);
                        let mut filters: Vec<String> = Vec::new();
                        while !filters_content.is_empty() {
                            let f: LitStr = filters_content.parse()?;
                            filters.push(f.value());
                            if filters_content.peek(Token![,]) {
                                filters_content.parse::<Token![,]>()?;
                            }
                        }
                        extra_flags.push(format!("--test_tag_filters={}", filters.join(",")));
                    } else {
                        let f: LitStr = cmd_content.parse()?;
                        extra_flags.push(format!("--test_tag_filters={}", f.value()));
                    }
                }
                "validate_targets" => {
                    let val: syn::LitBool = cmd_content.parse()?;
                    cmd_validate_targets = val.value();
                }
                "dry_run" => {
                    let val: syn::LitBool = cmd_content.parse()?;
                    cmd_dry_run = val.value();
                }
                "use_buildkite_job_invocation_id" => {
                    let val: syn::LitBool = cmd_content.parse()?;
                    bep_overrides.use_buildkite_job_invocation_id = Some(val.value());
                }
                "set_build_event_binary_file_path" => {
                    let val: syn::LitBool = cmd_content.parse()?;
                    bep_overrides.set_build_event_binary_file_path = Some(val.value());
                }
                "set_execution_log_compact_file_path" => {
                    let val: syn::LitBool = cmd_content.parse()?;
                    bep_overrides.set_execution_log_compact_file_path = Some(val.value());
                }
                "bep_index" => {
                    let val: syn::LitInt = cmd_content.parse()?;
                    bep_index = val.base10_parse()?;
                }
                "args" => {
                    BazelArgItem::parse_field(&cmd_content, &mut cmd_args)?;
                }
                other => {
                    return Err(Error::new(
                        cmd_field.span(),
                        format!(
                            "unknown bazel command field: {}. Use step-level fields (label, key, etc.) outside the commands array.",
                            other
                        ),
                    ));
                }
            }
            if cmd_content.peek(Token![,]) {
                cmd_content.parse::<Token![,]>()?;
            }
        }

        let verb = cmd_verb
            .ok_or_else(|| Error::new(ident_span, "bazel_command requires 'verb' field"))?;

        let is_query = verb == "query";
        if is_query {
            cmd_validate_targets = false;
        }

        let has_dynamic = is_query
            || !startup_flags.is_empty()
            || !dynamic_flags.is_empty()
            || target_patterns.as_ref().is_some_and(|t| t.is_dynamic())
            || flags_value.as_ref().is_some_and(|f| f.is_dynamic())
            || cmd_args.iter().any(|a| a.needs_dynamic());

        if has_dynamic {
            if let Some(t) = target_patterns.as_ref().and_then(|t| t.as_literal())
                && cmd_validate_targets
                && !t.is_empty()
                && let Err(e) = Self::validate_target_patterns(t)
            {
                return Err(Error::new(target_patterns_span.unwrap_or(step_span), e));
            }
            Ok((
                CommandValue::from_dynamic_bazel_with_overrides(
                    startup_flags,
                    verb.clone(),
                    flags_value,
                    extra_flags.clone(),
                    dynamic_flags,
                    target_patterns,
                    cmd_args,
                    bep_overrides,
                    cmd_env,
                    cmd_validate_targets,
                ),
                bep_index,
            ))
        } else {
            let target_str = target_patterns
                .as_ref()
                .and_then(|t| t.as_literal())
                .map(|s| s.to_string());

            if let Some(ref t) = target_str
                && cmd_validate_targets
                && !t.is_empty()
                && let Err(e) = Self::validate_target_patterns(t)
            {
                return Err(Error::new(target_patterns_span.unwrap_or(step_span), e));
            }

            let has_subtraction = target_str.as_ref().is_some_and(|t| {
                t.split_whitespace()
                    .any(|p| p.starts_with("-//") || p.starts_with("-@") || p.starts_with("-:"))
            });

            let flags_have_separator = flags_value
                .as_ref()
                .and_then(|fv| fv.as_literal())
                .is_some_and(|s| s.split_whitespace().any(|f| f == "--"))
                || extra_flags.iter().any(|f| f == "--");

            let mut cmd_parts = vec![verb.clone()];

            if let Some(ref fv) = flags_value
                && let Some(flags_str) = fv.as_literal()
            {
                for flag in flags_str.split_whitespace() {
                    cmd_parts.push(flag.to_string());
                }
            }
            cmd_parts.extend(extra_flags.clone());

            if let Some(ref t) = target_str {
                if has_subtraction && !flags_have_separator {
                    cmd_parts.push("--".to_string());
                }
                cmd_parts.push(t.clone());
            }

            if !cmd_args.is_empty() {
                cmd_parts.push("--".to_string());
                cmd_parts.extend(
                    cmd_args
                        .iter()
                        .filter_map(|a| a.as_literal().map(|s| s.to_string())),
                );
            }

            let bazel_cmd = cmd_parts.join(" ");

            let lit = LitStr::new(&bazel_cmd, step_span);
            let mut all_custom_verbs: Vec<String> = pipeline_custom_verbs.to_vec();
            all_custom_verbs.extend(step_custom_verbs.iter().cloned());
            let bazel_expr = BazelExpr::from_lit_str(
                &lit,
                cmd_validate_targets,
                cmd_dry_run,
                &all_custom_verbs,
            )?
            .with_bep_overrides(bep_overrides)
            .with_env(cmd_env);
            Ok((CommandValue::from_bazel(bazel_expr), bep_index))
        }
    }

    /// Parse wait step with object-literal syntax: wait { continue_on_failure: true }
    fn parse_wait_object_literal(input: ParseStream) -> Result<Self> {
        let content;
        braced!(content in input);

        let mut step = WaitStepDef::default();

        while !content.is_empty() {
            let field: Ident = content.parse()?;
            content.parse::<Token![:]>()?;

            match strip_raw_ident(&field.to_string()) {
                "continue_on_failure" => {
                    let val: syn::LitBool = content.parse()?;
                    step.continue_on_failure = val.value();
                }
                "depends_on" => {
                    let dep: LitStr = content.parse()?;
                    step.depends_on.push((dep.value(), dep.span()));
                }
                "if" => {
                    let condition: LitStr = content.parse()?;
                    if let Err(errors) =
                        buildkite_conditional::validate_condition(&condition.value())
                    {
                        return Err(Error::new(
                            condition.span(),
                            format!("Invalid Buildkite conditional: {}", errors.join("; ")),
                        ));
                    }
                    step.if_condition = Some(condition.value());
                }
                other => {
                    return Err(Error::new(
                        field.span(),
                        format!("unknown wait step field: {}", other),
                    ));
                }
            }

            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        }

        Ok(StepDef::Wait(step))
    }

    /// Parse block step with fluent syntax: block("...").method()
    fn parse_block_fluent(input: ParseStream) -> Result<Self> {
        let content;
        syn::parenthesized!(content in input);
        let prompt = DynamicValue::parse(&content)?;
        let mut step = BlockStepDef::new(prompt);

        while input.peek(Token![.]) {
            input.parse::<Token![.]>()?;
            let method: Ident = input.parse()?;
            let args;
            syn::parenthesized!(args in input);

            match strip_raw_ident(&method.to_string()) {
                "key" => {
                    step.key = Some(KeyValue::parse(&args)?);
                }
                "depends_on" => {
                    let dep: LitStr = args.parse()?;
                    step.depends_on.push(DependsOnEntry::String(
                        DynamicValue::Literal(dep.value()),
                        dep.span(),
                    ));
                }
                "allowed_teams" => {
                    let team: LitStr = args.parse()?;
                    step.allowed_teams.push(team.value());
                }
                "blocked_state" => {
                    let state: LitStr = args.parse()?;
                    step.blocked_state = Some(state.value());
                }
                "branches" => {
                    let branch: LitStr = args.parse()?;
                    step.branches.push(branch);
                }
                "if" => {
                    let condition: LitStr = args.parse()?;
                    if let Err(errors) =
                        buildkite_conditional::validate_condition(&condition.value())
                    {
                        return Err(Error::new(
                            condition.span(),
                            format!("Invalid Buildkite conditional: {}", errors.join("; ")),
                        ));
                    }
                    step.if_condition = Some(condition);
                }
                "prompt" => {
                    step.prompt_text = Some(DynamicValue::parse(&args)?);
                }
                "allow_dependency_failure" => {
                    step.allow_dependency_failure = true;
                }
                "field" => {
                    let field = FieldDef::parse(&args)?;
                    step.fields.push(field);
                }
                other => {
                    return Err(Error::new(
                        method.span(),
                        format!("unknown block step method: {}", other),
                    ));
                }
            }
        }

        Ok(StepDef::Block(step))
    }

    /// Parse block step with object-literal syntax: block { block: "...", key: "..." }
    fn parse_block_object_literal(input: ParseStream) -> Result<Self> {
        let content;
        braced!(content in input);

        let mut step = BlockStepDef::new_empty();

        while !content.is_empty() {
            let field: Ident = content.parse()?;
            content.parse::<Token![:]>()?;

            match strip_raw_ident(&field.to_string()) {
                "block" => {
                    step.prompt = Some(DynamicValue::parse(&content)?);
                }
                "key" => {
                    step.key = Some(KeyValue::parse(&content)?);
                }
                "depends_on" => {
                    DependsOnEntry::parse_field(
                        &content,
                        &mut step.depends_on,
                        &mut step.explicit_empty_depends_on,
                    )?;
                }
                "fields" => {
                    let fields_content;
                    bracketed!(fields_content in content);
                    while !fields_content.is_empty() {
                        let field_def = FieldDef::parse(&fields_content)?;
                        step.fields.push(field_def);
                        if fields_content.peek(Token![,]) {
                            fields_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "allowed_teams" => {
                    if content.peek(syn::token::Bracket) {
                        let teams_content;
                        bracketed!(teams_content in content);
                        while !teams_content.is_empty() {
                            let team: LitStr = teams_content.parse()?;
                            step.allowed_teams.push(team.value());
                            if teams_content.peek(Token![,]) {
                                teams_content.parse::<Token![,]>()?;
                            }
                        }
                    } else {
                        let team: LitStr = content.parse()?;
                        step.allowed_teams.push(team.value());
                    }
                }
                "blocked_state" => {
                    let state: LitStr = content.parse()?;
                    step.blocked_state = Some(state.value());
                }
                "branches" => {
                    let branches_content;
                    bracketed!(branches_content in content);
                    while !branches_content.is_empty() {
                        let branch: LitStr = branches_content.parse()?;
                        step.branches.push(branch);
                        if branches_content.peek(Token![,]) {
                            branches_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "if" => {
                    let condition: LitStr = content.parse()?;
                    if let Err(errors) =
                        buildkite_conditional::validate_condition(&condition.value())
                    {
                        return Err(Error::new(
                            condition.span(),
                            format!("Invalid Buildkite conditional: {}", errors.join("; ")),
                        ));
                    }
                    step.if_condition = Some(condition);
                }
                "prompt" => {
                    step.prompt_text = Some(DynamicValue::parse(&content)?);
                }
                "allow_dependency_failure" => {
                    let val: syn::LitBool = content.parse()?;
                    step.allow_dependency_failure = val.value();
                }
                other => {
                    return Err(Error::new(
                        field.span(),
                        format!("unknown block step field: {}", other),
                    ));
                }
            }

            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        }

        if step.prompt.is_none() {
            return Err(Error::new(
                input.span(),
                "block step requires 'block' field",
            ));
        }

        Ok(StepDef::Block(step))
    }

    /// Parse input step with fluent syntax: input("...").method()
    fn parse_input_fluent(input: ParseStream) -> Result<Self> {
        let content;
        syn::parenthesized!(content in input);
        let prompt: LitStr = content.parse()?;
        let mut step = InputStepDef::new(prompt);

        while input.peek(Token![.]) {
            input.parse::<Token![.]>()?;
            let method: Ident = input.parse()?;
            let args;
            syn::parenthesized!(args in input);

            match strip_raw_ident(&method.to_string()) {
                "key" => {
                    step.key = Some(KeyValue::parse(&args)?);
                }
                "depends_on" => {
                    let dep: LitStr = args.parse()?;
                    step.depends_on.push((dep.value(), dep.span()));
                }
                "allowed_teams" => {
                    let team: LitStr = args.parse()?;
                    step.allowed_teams.push(team.value());
                }
                "blocked_state" => {
                    let state: LitStr = args.parse()?;
                    step.blocked_state = Some(state.value());
                }
                "branches" => {
                    let branch: LitStr = args.parse()?;
                    step.branches.push(branch);
                }
                "if" => {
                    let condition: LitStr = args.parse()?;
                    if let Err(errors) =
                        buildkite_conditional::validate_condition(&condition.value())
                    {
                        return Err(Error::new(
                            condition.span(),
                            format!("Invalid Buildkite conditional: {}", errors.join("; ")),
                        ));
                    }
                    step.if_condition = Some(condition);
                }
                "prompt" => {
                    let p: LitStr = args.parse()?;
                    step.prompt_text = Some(p);
                }
                "allow_dependency_failure" => {
                    step.allow_dependency_failure = true;
                }
                "field" => {
                    let field = FieldDef::parse(&args)?;
                    step.fields.push(field);
                }
                other => {
                    return Err(Error::new(
                        method.span(),
                        format!("unknown input step method: {}", other),
                    ));
                }
            }
        }

        Ok(StepDef::Input(step))
    }

    /// Parse input step with object-literal syntax: input { input: "...", key: "..." }
    fn parse_input_object_literal(input: ParseStream) -> Result<Self> {
        let content;
        braced!(content in input);

        let mut step = InputStepDef::new_empty();

        while !content.is_empty() {
            let field: Ident = content.parse()?;
            content.parse::<Token![:]>()?;

            match strip_raw_ident(&field.to_string()) {
                "input" => {
                    let prompt: LitStr = content.parse()?;
                    step.prompt = Some(prompt);
                }
                "key" => {
                    step.key = Some(KeyValue::parse(&content)?);
                }
                "depends_on" => {
                    let deps_content;
                    bracketed!(deps_content in content);
                    while !deps_content.is_empty() {
                        let dep: LitStr = deps_content.parse()?;
                        step.depends_on.push((dep.value(), dep.span()));
                        if deps_content.peek(Token![,]) {
                            deps_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "fields" => {
                    let fields_content;
                    bracketed!(fields_content in content);
                    while !fields_content.is_empty() {
                        let field_def = FieldDef::parse(&fields_content)?;
                        step.fields.push(field_def);
                        if fields_content.peek(Token![,]) {
                            fields_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "allowed_teams" => {
                    if content.peek(syn::token::Bracket) {
                        let teams_content;
                        bracketed!(teams_content in content);
                        while !teams_content.is_empty() {
                            let team: LitStr = teams_content.parse()?;
                            step.allowed_teams.push(team.value());
                            if teams_content.peek(Token![,]) {
                                teams_content.parse::<Token![,]>()?;
                            }
                        }
                    } else {
                        let team: LitStr = content.parse()?;
                        step.allowed_teams.push(team.value());
                    }
                }
                "blocked_state" => {
                    let state: LitStr = content.parse()?;
                    step.blocked_state = Some(state.value());
                }
                "branches" => {
                    let branches_content;
                    bracketed!(branches_content in content);
                    while !branches_content.is_empty() {
                        let branch: LitStr = branches_content.parse()?;
                        step.branches.push(branch);
                        if branches_content.peek(Token![,]) {
                            branches_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "if" => {
                    let condition: LitStr = content.parse()?;
                    if let Err(errors) =
                        buildkite_conditional::validate_condition(&condition.value())
                    {
                        return Err(Error::new(
                            condition.span(),
                            format!("Invalid Buildkite conditional: {}", errors.join("; ")),
                        ));
                    }
                    step.if_condition = Some(condition);
                }
                "prompt" => {
                    let p: LitStr = content.parse()?;
                    step.prompt_text = Some(p);
                }
                "allow_dependency_failure" => {
                    let val: syn::LitBool = content.parse()?;
                    step.allow_dependency_failure = val.value();
                }
                other => {
                    return Err(Error::new(
                        field.span(),
                        format!("unknown input step field: {}", other),
                    ));
                }
            }

            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        }

        if step.prompt.is_none() {
            return Err(Error::new(
                input.span(),
                "input step requires 'input' field",
            ));
        }

        Ok(StepDef::Input(step))
    }

    /// Parse trigger step with fluent syntax: trigger("...").method()
    fn parse_trigger_fluent(input: ParseStream) -> Result<Self> {
        let content;
        syn::parenthesized!(content in input);
        let pipeline: LitStr = content.parse()?;
        let mut step = TriggerStepDef::new(pipeline);

        while input.peek(Token![.]) {
            input.parse::<Token![.]>()?;
            let method: Ident = input.parse()?;
            let args;
            syn::parenthesized!(args in input);

            match strip_raw_ident(&method.to_string()) {
                "key" => {
                    step.key = Some(KeyValue::parse(&args)?);
                }
                "depends_on" => {
                    let dep: LitStr = args.parse()?;
                    step.depends_on.push((dep.value(), dep.span()));
                }
                "label" => {
                    step.label = Some(args.parse()?);
                }
                "async" => {
                    step.async_trigger = true;
                }
                "build" => {
                    let build_value = NestedValue::parse(&args)?;
                    if let NestedValue::Object(pairs) = build_value {
                        let mut config = TriggerBuildConfig::default();
                        for (k, v) in pairs {
                            match k.as_str() {
                                "branch" => {
                                    if let NestedValue::String(s) = v {
                                        config.branch = Some(s);
                                    }
                                }
                                "commit" => {
                                    if let NestedValue::String(s) = v {
                                        config.commit = Some(s);
                                    }
                                }
                                "message" => {
                                    if let NestedValue::String(s) = v {
                                        config.message = Some(s);
                                    }
                                }
                                "env" => {
                                    if let NestedValue::Object(env_pairs) = v {
                                        for (ek, ev) in env_pairs {
                                            if let NestedValue::String(es) = ev {
                                                config.env.push((ek, es));
                                            }
                                        }
                                    }
                                }
                                "meta_data" => {
                                    if let NestedValue::Object(md_pairs) = v {
                                        for (mk, mv) in md_pairs {
                                            if let NestedValue::String(ms) = mv {
                                                config.meta_data.push((mk, ms));
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        step.build = Some(config);
                    }
                }
                "branches" => {
                    let branch: LitStr = args.parse()?;
                    step.branches.push(branch);
                }
                "if" => {
                    let condition: LitStr = args.parse()?;
                    if let Err(errors) =
                        buildkite_conditional::validate_condition(&condition.value())
                    {
                        return Err(Error::new(
                            condition.span(),
                            format!("Invalid Buildkite conditional: {}", errors.join("; ")),
                        ));
                    }
                    step.if_condition = Some(condition);
                }
                "skip" => {
                    if args.is_empty() {
                        step.skip = Some(SkipValue::Bool(true));
                    } else {
                        let reason: LitStr = args.parse()?;
                        step.skip = Some(SkipValue::Reason(reason.value()));
                    }
                }
                "soft_fail" => {
                    step.soft_fail = true;
                }
                "allow_dependency_failure" => {
                    step.allow_dependency_failure = true;
                }
                other => {
                    return Err(Error::new(
                        method.span(),
                        format!("unknown trigger step method: {}", other),
                    ));
                }
            }
        }

        Ok(StepDef::Trigger(step))
    }

    /// Parse trigger step with object-literal syntax: trigger { trigger: "...", async: true }
    fn parse_trigger_object_literal(input: ParseStream) -> Result<Self> {
        let content;
        braced!(content in input);

        let mut step = TriggerStepDef::new_empty();

        while !content.is_empty() {
            let field: Ident = content.parse()?;
            content.parse::<Token![:]>()?;

            match strip_raw_ident(&field.to_string()) {
                "trigger" => {
                    let pipeline: LitStr = content.parse()?;
                    step.pipeline = Some(pipeline);
                }
                "label" => {
                    step.label = Some(content.parse()?);
                }
                "key" => {
                    step.key = Some(KeyValue::parse(&content)?);
                }
                "async" => {
                    let val: syn::LitBool = content.parse()?;
                    step.async_trigger = val.value();
                }
                "depends_on" => {
                    let deps_content;
                    bracketed!(deps_content in content);
                    while !deps_content.is_empty() {
                        let dep: LitStr = deps_content.parse()?;
                        step.depends_on.push((dep.value(), dep.span()));
                        if deps_content.peek(Token![,]) {
                            deps_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "build" => {
                    let build_value = NestedValue::parse(&content)?;
                    if let NestedValue::Object(pairs) = build_value {
                        let mut config = TriggerBuildConfig::default();
                        for (k, v) in pairs {
                            match k.as_str() {
                                "branch" => {
                                    if let NestedValue::String(s) = v {
                                        config.branch = Some(s);
                                    }
                                }
                                "commit" => {
                                    if let NestedValue::String(s) = v {
                                        config.commit = Some(s);
                                    }
                                }
                                "message" => {
                                    if let NestedValue::String(s) = v {
                                        config.message = Some(s);
                                    }
                                }
                                "env" => {
                                    if let NestedValue::Object(env_pairs) = v {
                                        for (ek, ev) in env_pairs {
                                            if let NestedValue::String(es) = ev {
                                                config.env.push((ek, es));
                                            }
                                        }
                                    }
                                }
                                "meta_data" => {
                                    if let NestedValue::Object(md_pairs) = v {
                                        for (mk, mv) in md_pairs {
                                            if let NestedValue::String(ms) = mv {
                                                config.meta_data.push((mk, ms));
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        step.build = Some(config);
                    }
                }
                "branches" => {
                    let branches_content;
                    bracketed!(branches_content in content);
                    while !branches_content.is_empty() {
                        let branch: LitStr = branches_content.parse()?;
                        step.branches.push(branch);
                        if branches_content.peek(Token![,]) {
                            branches_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "if" => {
                    let condition: LitStr = content.parse()?;
                    if let Err(errors) =
                        buildkite_conditional::validate_condition(&condition.value())
                    {
                        return Err(Error::new(
                            condition.span(),
                            format!("Invalid Buildkite conditional: {}", errors.join("; ")),
                        ));
                    }
                    step.if_condition = Some(condition);
                }
                "skip" => {
                    if content.peek(syn::LitBool) {
                        let val: syn::LitBool = content.parse()?;
                        step.skip = Some(SkipValue::Bool(val.value()));
                    } else {
                        let reason: LitStr = content.parse()?;
                        step.skip = Some(SkipValue::Reason(reason.value()));
                    }
                }
                "soft_fail" => {
                    let val: syn::LitBool = content.parse()?;
                    step.soft_fail = val.value();
                }
                "allow_dependency_failure" => {
                    let val: syn::LitBool = content.parse()?;
                    step.allow_dependency_failure = val.value();
                }
                other => {
                    return Err(Error::new(
                        field.span(),
                        format!("unknown trigger step field: {}", other),
                    ));
                }
            }

            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        }

        if step.pipeline.is_none() {
            return Err(Error::new(
                input.span(),
                "trigger step requires 'trigger' field",
            ));
        }

        Ok(StepDef::Trigger(step))
    }

    /// Parse group step with fluent syntax: group("...").steps([...])
    fn parse_group_fluent(input: ParseStream) -> Result<Self> {
        let content;
        syn::parenthesized!(content in input);
        let label: syn::Expr = content.parse()?;
        let mut step = GroupStepDef::new(label);

        while input.peek(Token![.]) {
            input.parse::<Token![.]>()?;
            let method: Ident = input.parse()?;
            let args;
            syn::parenthesized!(args in input);

            match strip_raw_ident(&method.to_string()) {
                "key" => {
                    step.key = Some(KeyValue::parse(&args)?);
                }
                "depends_on" => {
                    step.depends_on.push(DependsOnEntry::parse(&args)?);
                }
                "steps" => {
                    let nested;
                    bracketed!(nested in args);
                    let nested_steps: Punctuated<StepDef, Token![,]> =
                        Punctuated::parse_terminated(&nested)?;
                    step.steps = nested_steps.into_iter().collect();
                }
                "if" => {
                    let condition: LitStr = args.parse()?;
                    if let Err(errors) =
                        buildkite_conditional::validate_condition(&condition.value())
                    {
                        return Err(Error::new(
                            condition.span(),
                            format!("Invalid Buildkite conditional: {}", errors.join("; ")),
                        ));
                    }
                    step.if_condition = Some(condition);
                }
                "skip" => {
                    if args.is_empty() {
                        step.skip = Some(SkipValue::Bool(true));
                    } else {
                        let reason: LitStr = args.parse()?;
                        step.skip = Some(SkipValue::Reason(reason.value()));
                    }
                }
                "notify_slack" => {
                    let channel: LitStr = args.parse()?;
                    step.notify.push(NestedValue::Object(vec![(
                        "slack".to_string(),
                        NestedValue::String(channel.value()),
                    )]));
                }
                "notify" => {
                    let notify_value = NestedValue::parse(&args)?;
                    if let NestedValue::Array(items) = notify_value {
                        step.notify.extend(items);
                    } else {
                        step.notify.push(notify_value);
                    }
                }
                "allow_dependency_failure" => {
                    step.allow_dependency_failure = true;
                }
                other => {
                    return Err(Error::new(
                        method.span(),
                        format!("unknown group step method: {}", other),
                    ));
                }
            }
        }

        Ok(StepDef::Group(step))
    }

    /// Parse group step with object-literal syntax: group { group: "...", steps: [...] }
    fn parse_group_object_literal(input: ParseStream) -> Result<Self> {
        let content;
        braced!(content in input);

        let mut step = GroupStepDef::new_empty();

        while !content.is_empty() {
            let field: Ident = content.parse()?;
            content.parse::<Token![:]>()?;

            match strip_raw_ident(&field.to_string()) {
                "group" => {
                    let label: syn::Expr = content.parse()?;
                    step.label = Some(label);
                }
                "key" => {
                    step.key = Some(KeyValue::parse(&content)?);
                }
                "depends_on" => {
                    let mut explicit_empty = false;
                    DependsOnEntry::parse_field(
                        &content,
                        &mut step.depends_on,
                        &mut explicit_empty,
                    )?;
                }
                "steps" => {
                    let nested;
                    bracketed!(nested in content);
                    let nested_steps: Punctuated<StepDef, Token![,]> =
                        Punctuated::parse_terminated(&nested)?;
                    step.steps = nested_steps.into_iter().collect();
                }
                "if" => {
                    let condition: LitStr = content.parse()?;
                    if let Err(errors) =
                        buildkite_conditional::validate_condition(&condition.value())
                    {
                        return Err(Error::new(
                            condition.span(),
                            format!("Invalid Buildkite conditional: {}", errors.join("; ")),
                        ));
                    }
                    step.if_condition = Some(condition);
                }
                "skip" => {
                    if content.peek(syn::LitBool) {
                        let val: syn::LitBool = content.parse()?;
                        step.skip = Some(SkipValue::Bool(val.value()));
                    } else {
                        let reason: LitStr = content.parse()?;
                        step.skip = Some(SkipValue::Reason(reason.value()));
                    }
                }
                "notify" => {
                    let notify_content;
                    bracketed!(notify_content in content);
                    while !notify_content.is_empty() {
                        let notification = NestedValue::parse(&notify_content)?;
                        step.notify.push(notification);
                        if notify_content.peek(Token![,]) {
                            notify_content.parse::<Token![,]>()?;
                        }
                    }
                }
                "allow_dependency_failure" => {
                    let val: syn::LitBool = content.parse()?;
                    step.allow_dependency_failure = val.value();
                }
                other => {
                    return Err(Error::new(
                        field.span(),
                        format!("unknown group step field: {}", other),
                    ));
                }
            }

            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
            }
        }

        if step.label.is_none() {
            return Err(Error::new(
                input.span(),
                "group step requires 'group' field",
            ));
        }

        Ok(StepDef::Group(step))
    }
}

impl ToTokens for StepDef {
    fn to_tokens(&self, tokens: &mut TokenStream2) {
        let step_tokens = match self {
            StepDef::Command(c) => c.to_tokens_inner(),
            StepDef::Wait(w) => w.to_tokens_inner(),
            StepDef::Block(b) => b.to_tokens_inner(),
            StepDef::Input(i) => i.to_tokens_inner(),
            StepDef::Trigger(t) => t.to_tokens_inner(),
            StepDef::Group(g) => g.to_tokens_inner(),
            StepDef::Splice(_) | StepDef::Conditional { .. } | StepDef::ForLoop { .. } => {
                quote! { compile_error!("splice, if, and for are only valid inside a steps list") }
            }
        };
        tokens.extend(step_tokens);
    }
}

impl StepDef {
    /// Generate tokens for this step as a GroupStepsItem (used for nested steps in groups)
    #[allow(dead_code)]
    fn to_group_step_tokens(&self) -> TokenStream2 {
        match self {
            StepDef::Command(c) => c.to_group_step_tokens(),
            StepDef::Wait(w) => w.to_group_step_tokens(),
            StepDef::Block(b) => b.to_group_step_tokens(),
            StepDef::Input(i) => i.to_group_step_tokens(),
            StepDef::Trigger(t) => t.to_group_step_tokens(),
            StepDef::Group(_) => {
                quote! { compile_error!("Groups cannot be nested inside other groups") }
            }
            StepDef::Splice(_) | StepDef::Conditional { .. } | StepDef::ForLoop { .. } => {
                quote! { compile_error!("splice, if, and for are only valid inside a steps list") }
            }
        }
    }

    /// Generate tokens for this step with default plugins merged in
    fn to_tokens_with_default_plugins_and_bazel_config(
        &self,
        default_plugins: &[PluginConfigValue],
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        match self {
            StepDef::Command(c) => {
                c.to_tokens_with_default_plugins_and_bazel_config(default_plugins, bazel_config)
            }
            StepDef::Wait(w) => w.to_tokens_inner(),
            StepDef::Block(b) => b.to_tokens_inner(),
            StepDef::Input(i) => i.to_tokens_inner(),
            StepDef::Trigger(t) => t.to_tokens_inner(),
            StepDef::Group(g) => {
                g.to_tokens_with_default_plugins_and_bazel_config(default_plugins, bazel_config)
            }
            StepDef::Splice(_) | StepDef::Conditional { .. } | StepDef::ForLoop { .. } => {
                quote! { compile_error!("splice, if, and for are only valid inside a steps list") }
            }
        }
    }

    /// Generate tokens for this step as a GroupStepsItem with default plugins
    fn to_group_step_tokens_with_default_plugins_and_bazel_config(
        &self,
        default_plugins: &[PluginConfigValue],
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        match self {
            StepDef::Command(c) => c.to_group_step_tokens_with_default_plugins_and_bazel_config(
                default_plugins,
                bazel_config,
            ),
            StepDef::Wait(w) => w.to_group_step_tokens(),
            StepDef::Block(b) => b.to_group_step_tokens(),
            StepDef::Input(i) => i.to_group_step_tokens(),
            StepDef::Trigger(t) => t.to_group_step_tokens(),
            StepDef::Group(_) => {
                quote! { compile_error!("Groups cannot be nested inside other groups") }
            }
            StepDef::Splice(_) | StepDef::Conditional { .. } | StepDef::ForLoop { .. } => {
                quote! { compile_error!("splice, if, and for are only valid inside a steps list") }
            }
        }
    }

    /// Emit a statement appending this step (or splice/if/for) into `__steps`.
    fn to_push_tokens_with_default_plugins_and_bazel_config(
        &self,
        default_plugins: &[PluginConfigValue],
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        match self {
            StepDef::Splice(expr) => {
                quote! { __steps.extend((#expr).into_iter().map(::std::convert::Into::into)); }
            }
            StepDef::Conditional {
                cond,
                then_steps,
                else_steps,
            } => {
                let then_stmts: Vec<TokenStream2> = then_steps
                    .iter()
                    .map(|s| {
                        s.to_push_tokens_with_default_plugins_and_bazel_config(
                            default_plugins,
                            bazel_config,
                        )
                    })
                    .collect();
                if else_steps.is_empty() {
                    quote! { if #cond { #(#then_stmts)* } }
                } else {
                    let else_stmts: Vec<TokenStream2> = else_steps
                        .iter()
                        .map(|s| {
                            s.to_push_tokens_with_default_plugins_and_bazel_config(
                                default_plugins,
                                bazel_config,
                            )
                        })
                        .collect();
                    quote! { if #cond { #(#then_stmts)* } else { #(#else_stmts)* } }
                }
            }
            StepDef::ForLoop { pat, iter, body } => {
                let body_stmts: Vec<TokenStream2> = body
                    .iter()
                    .map(|s| {
                        s.to_push_tokens_with_default_plugins_and_bazel_config(
                            default_plugins,
                            bazel_config,
                        )
                    })
                    .collect();
                quote! { for #pat in #iter { #(#body_stmts)* } }
            }
            other => {
                let item = other
                    .to_tokens_with_default_plugins_and_bazel_config(default_plugins, bazel_config);
                quote! { __steps.push(#item); }
            }
        }
    }

    /// Emit a statement appending this step (or splice/if/for) into a group's `__steps`.
    fn to_group_push_tokens_with_default_plugins_and_bazel_config(
        &self,
        default_plugins: &[PluginConfigValue],
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        match self {
            StepDef::Splice(expr) => quote! {
                for __item in #expr {
                    __steps.push(
                        ::std::convert::TryInto::try_into(__item)
                            .expect("cannot splice a group step inside another group"),
                    );
                }
            },
            StepDef::Conditional {
                cond,
                then_steps,
                else_steps,
            } => {
                let then_stmts: Vec<TokenStream2> = then_steps
                    .iter()
                    .map(|s| {
                        s.to_group_push_tokens_with_default_plugins_and_bazel_config(
                            default_plugins,
                            bazel_config,
                        )
                    })
                    .collect();
                if else_steps.is_empty() {
                    quote! { if #cond { #(#then_stmts)* } }
                } else {
                    let else_stmts: Vec<TokenStream2> = else_steps
                        .iter()
                        .map(|s| {
                            s.to_group_push_tokens_with_default_plugins_and_bazel_config(
                                default_plugins,
                                bazel_config,
                            )
                        })
                        .collect();
                    quote! { if #cond { #(#then_stmts)* } else { #(#else_stmts)* } }
                }
            }
            StepDef::ForLoop { pat, iter, body } => {
                let body_stmts: Vec<TokenStream2> = body
                    .iter()
                    .map(|s| {
                        s.to_group_push_tokens_with_default_plugins_and_bazel_config(
                            default_plugins,
                            bazel_config,
                        )
                    })
                    .collect();
                quote! { for #pat in #iter { #(#body_stmts)* } }
            }
            other => {
                let item = other.to_group_step_tokens_with_default_plugins_and_bazel_config(
                    default_plugins,
                    bazel_config,
                );
                quote! { __steps.push(#item); }
            }
        }
    }
}
#[derive(Default)]
struct WaitStepDef {
    continue_on_failure: bool,
    depends_on: Vec<(String, proc_macro2::Span)>,
    if_condition: Option<String>,
}

impl WaitStepDef {
    fn to_tokens_inner(&self) -> TokenStream2 {
        if self.continue_on_failure || self.if_condition.is_some() {
            let continue_on_failure_tokens = if self.continue_on_failure {
                quote! { .continue_on_failure(true) }
            } else {
                quote! {}
            };

            let if_tokens = if let Some(condition) = &self.if_condition {
                quote! { .if_(::rust_buildkite::If(#condition.to_string())) }
            } else {
                quote! {}
            };

            quote! {
                ::rust_buildkite::PipelineStepsItem::WaitStep(
                    ::rust_buildkite::WaitStep::builder()
                        #continue_on_failure_tokens
                        #if_tokens
                        .try_into()
                        .expect("wait step construction failed")
                )
            }
        } else {
            quote! {
                ::rust_buildkite::PipelineStepsItem::StringWaitStep(
                    ::rust_buildkite::StringWaitStep::Wait
                )
            }
        }
    }

    fn to_group_step_tokens(&self) -> TokenStream2 {
        if self.continue_on_failure || self.if_condition.is_some() {
            let continue_on_failure_tokens = if self.continue_on_failure {
                quote! { .continue_on_failure(true) }
            } else {
                quote! {}
            };

            let if_tokens = if let Some(condition) = &self.if_condition {
                quote! { .if_(::rust_buildkite::If(#condition.to_string())) }
            } else {
                quote! {}
            };

            quote! {
                ::rust_buildkite::GroupStepsItem::WaitStep(
                    ::rust_buildkite::WaitStep::builder()
                        #continue_on_failure_tokens
                        #if_tokens
                        .try_into()
                        .expect("wait step construction failed")
                )
            }
        } else {
            quote! {
                ::rust_buildkite::GroupStepsItem::StringWaitStep(
                    ::rust_buildkite::StringWaitStep::Wait
                )
            }
        }
    }
}
#[derive(Clone)]
#[allow(clippy::large_enum_variant)]
enum CommandSource {
    Shell(CmdExpr),
    Runtime(syn::Expr),
    Spread(syn::Expr, proc_macro2::Span),
    #[cfg(feature = "bazel")]
    Bazel(BazelExpr),
    #[cfg(feature = "bazel")]
    DynamicBazel {
        startup_flags: Vec<String>,
        base_cmd: String,
        flags: Option<DynamicValue>,
        extra_flags: Vec<String>,
        dynamic_flags: Vec<BazelFlagItem>,
        target: Option<DynamicValue>,
        args: Vec<BazelArgItem>,
        bep_overrides: BazelBepOverrides,
        env: Option<CmdEnvSpec>,
        validate_targets: bool,
    },
}

#[cfg(feature = "bazel")]
#[derive(Clone)]
enum BazelFlagItem {
    Value(DynamicValue),
    Spread(syn::Expr),
}

#[cfg(feature = "bazel")]
impl BazelFlagItem {
    fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(Token![..]) {
            input.parse::<Token![..]>()?;
            let expr: syn::Expr = input.parse()?;
            Ok(Self::Spread(unwrap_runtime_expr(expr)))
        } else {
            Ok(Self::Value(DynamicValue::parse(input)?))
        }
    }
}

#[cfg(feature = "bazel")]
#[derive(Clone)]
enum BazelArgItem {
    Value(DynamicValue),
    Spread(syn::Expr),
    ShellValue(DynamicValue),
    ShellSpread(syn::Expr),
}

#[cfg(feature = "bazel")]
fn unwrap_runtime_expr(expr: syn::Expr) -> syn::Expr {
    if let syn::Expr::Macro(ref mac) = expr
        && mac.mac.path.is_ident("runtime")
        && let Ok(inner) = mac.mac.parse_body::<syn::Expr>()
    {
        return inner;
    }
    expr
}

#[cfg(feature = "bazel")]
fn try_unwrap_shell_macro(expr: &syn::Expr) -> Option<Result<DynamicValue>> {
    if let syn::Expr::Macro(mac) = expr
        && mac.mac.path.is_ident("shell")
    {
        return Some(mac.mac.parse_body_with(DynamicValue::parse));
    }
    None
}

#[cfg(feature = "bazel")]
impl BazelArgItem {
    fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(Token![..]) {
            input.parse::<Token![..]>()?;
            let expr: syn::Expr = input.parse()?;
            if let syn::Expr::Macro(ref mac) = expr
                && mac.mac.path.is_ident("shell")
            {
                let inner = mac.mac.parse_body::<syn::Expr>()?;
                return Ok(Self::ShellSpread(unwrap_runtime_expr(inner)));
            }
            return Ok(Self::Spread(unwrap_runtime_expr(expr)));
        }
        if input.peek(LitStr) {
            let lit: LitStr = input.parse()?;
            return Ok(Self::Value(DynamicValue::Literal(lit.value())));
        }
        let expr: syn::Expr = input.parse()?;
        if let Some(res) = try_unwrap_shell_macro(&expr) {
            return Ok(Self::ShellValue(res?));
        }
        Ok(Self::Value(DynamicValue::from_expr(expr)))
    }

    fn parse_field(input: ParseStream, out: &mut Vec<Self>) -> Result<()> {
        if input.peek(syn::token::Bracket) {
            let args_content;
            bracketed!(args_content in input);
            while !args_content.is_empty() {
                out.push(Self::parse(&args_content)?);
                if args_content.peek(Token![,]) {
                    args_content.parse::<Token![,]>()?;
                }
            }
        } else {
            out.push(Self::parse(input)?);
        }
        Ok(())
    }

    fn needs_dynamic(&self) -> bool {
        match self {
            Self::Value(DynamicValue::Literal(s)) => {
                // Route literal args containing spaces/quotes/$ through DynamicBazel so they get
                // shell-quoted and `$`-escaped instead of split by BazelExpr::from_lit_str.
                let inert = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
                s.is_empty() || !s.chars().all(inert)
            }
            _ => true,
        }
    }

    fn as_literal(&self) -> Option<&str> {
        match self {
            Self::Value(DynamicValue::Literal(s)) => Some(s.as_str()),
            _ => None,
        }
    }
}

#[derive(Clone)]
enum DynamicValue {
    Literal(String),
    Comptime(syn::Expr),
    Runtime(syn::Expr),
}

impl DynamicValue {
    fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(LitStr) {
            let lit: LitStr = input.parse()?;
            Ok(DynamicValue::Literal(lit.value()))
        } else {
            let expr: syn::Expr = input.parse()?;
            Ok(Self::from_expr(expr))
        }
    }

    fn from_expr(expr: syn::Expr) -> Self {
        if let syn::Expr::Macro(ref mac) = expr {
            let macro_name = mac.mac.path.segments.last().map(|s| s.ident.to_string());
            match macro_name.as_deref() {
                Some("comptime") => DynamicValue::Comptime(expr),
                Some("runtime") => DynamicValue::Runtime(expr),
                Some("comptime_shell") => {
                    if let Ok(cmd) = syn::parse2::<LitStr>(mac.mac.tokens.clone()) {
                        match std::process::Command::new("sh")
                            .arg("-c")
                            .arg(cmd.value())
                            .output()
                        {
                            Ok(out) if out.status.success() => {
                                let stdout =
                                    String::from_utf8_lossy(&out.stdout).trim().to_string();
                                DynamicValue::Literal(stdout)
                            }
                            Ok(out) => {
                                let stderr = String::from_utf8_lossy(&out.stderr);
                                let code = out.status.code().unwrap_or(-1);
                                panic!("comptime_shell command failed (exit {}): {}", code, stderr);
                            }
                            Err(e) => {
                                panic!("comptime_shell failed to run command: {}", e);
                            }
                        }
                    } else {
                        panic!("comptime_shell! requires a string literal argument");
                    }
                }
                _ => DynamicValue::Runtime(expr),
            }
        } else {
            DynamicValue::Runtime(expr)
        }
    }

    #[cfg(feature = "bazel")]
    fn is_dynamic(&self) -> bool {
        !matches!(self, DynamicValue::Literal(_))
    }

    #[cfg(feature = "bazel")]
    fn as_literal(&self) -> Option<&str> {
        match self {
            DynamicValue::Literal(s) => Some(s),
            _ => None,
        }
    }

    fn to_tokens(&self) -> TokenStream2 {
        match self {
            DynamicValue::Literal(s) => quote! { #s },
            DynamicValue::Comptime(expr) | DynamicValue::Runtime(expr) => {
                if let syn::Expr::Macro(mac) = expr {
                    let macro_name = mac.mac.path.segments.last().map(|s| s.ident.to_string());
                    match macro_name.as_deref() {
                        Some("runtime") | Some("comptime") => {
                            let inner = &mac.mac.tokens;
                            quote! { #inner }
                        }
                        _ => quote! { #expr },
                    }
                } else {
                    quote! { #expr }
                }
            }
        }
    }

    #[cfg(feature = "bazel")]
    fn to_tokens_with_target_validation(&self, var_name: &str) -> (TokenStream2, TokenStream2) {
        let var_ident = syn::Ident::new(var_name, proc_macro2::Span::call_site());
        let inner = self.to_tokens();
        let validation = quote! {
            let #var_ident = {
                let __val: String = (#inner).to_string();
                ::rust_buildkite::validation::validate_targets(&__val);
                __val
            };
        };
        let usage = quote! { #var_ident };
        (validation, usage)
    }

    #[cfg(feature = "bazel")]
    fn to_tokens_with_flags_validation(
        &self,
        verb: &str,
        var_name: &str,
    ) -> (TokenStream2, TokenStream2) {
        let var_ident = syn::Ident::new(var_name, proc_macro2::Span::call_site());
        let inner = self.to_tokens();
        let validation = quote! {
            let #var_ident = {
                let __val: String = (#inner).to_string();
                ::rust_buildkite::validation::validate_flags_str(#verb, &__val);
                __val
            };
        };
        let usage = quote! { #var_ident };
        (validation, usage)
    }
}

/// Key value that can be literal (validated) or runtime (not validated).
#[derive(Clone)]
enum KeyValue {
    Literal(String, proc_macro2::Span),
    Runtime(Box<syn::Expr>),
}

impl KeyValue {
    fn parse(input: ParseStream) -> Result<Self> {
        let span = input.span();
        if input.peek(LitStr) {
            let lit: LitStr = input.parse()?;
            Ok(KeyValue::Literal(lit.value(), lit.span()))
        } else {
            let expr: syn::Expr = input.parse()?;
            if let syn::Expr::Macro(ref mac) = expr {
                let macro_name = mac.mac.path.segments.last().map(|s| s.ident.to_string());
                if macro_name.as_deref() == Some("runtime") {
                    return Ok(KeyValue::Runtime(Box::new(expr)));
                }
            }
            Err(syn::Error::new(
                span,
                "key must be a string literal or runtime!(expr)",
            ))
        }
    }

    fn as_literal(&self) -> Option<(&str, proc_macro2::Span)> {
        match self {
            KeyValue::Literal(s, span) => Some((s, *span)),
            KeyValue::Runtime(_) => None,
        }
    }

    fn to_tokens(&self) -> TokenStream2 {
        match self {
            KeyValue::Literal(s, _) => quote! { #s.to_string() },
            KeyValue::Runtime(expr) => {
                if let syn::Expr::Macro(mac) = expr.as_ref() {
                    let inner = &mac.mac.tokens;
                    quote! { #inner.to_string() }
                } else {
                    quote! { #expr.to_string() }
                }
            }
        }
    }
}

#[cfg(feature = "bazel")]
const BAZEL_INVOCATION_ID_FLAG: &str = "--invocation_id=$$BUILDKITE_JOB_ID";

#[cfg(feature = "bazel")]
fn bazel_bep_file_flag(cmd_idx: usize) -> String {
    format!(
        "--build_event_binary_file=$$BUILDKITE_BUILD_PATH/bep/$$BUILDKITE_JOB_ID/bep-{cmd_idx}.pb"
    )
}

#[cfg(feature = "bazel")]
fn bazel_execlog_file_flag(cmd_idx: usize) -> String {
    format!(
        "--execution_log_compact_file=$$BUILDKITE_BUILD_PATH/bep/$$BUILDKITE_JOB_ID/exec-{cmd_idx}.log"
    )
}

#[derive(Clone, Copy)]
struct BazelCodegenConfig {
    use_buildkite_job_invocation_id: bool,
    set_build_event_binary_file_path: bool,
    set_execution_log_compact_file_path: bool,
}

impl BazelCodegenConfig {
    const DEFAULT: Self = Self {
        use_buildkite_job_invocation_id: true,
        set_build_event_binary_file_path: true,
        set_execution_log_compact_file_path: true,
    };
}

impl Default for BazelCodegenConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Clone, Copy, Default)]
#[cfg_attr(not(feature = "bazel"), allow(dead_code))]
struct BazelBepOverrides {
    use_buildkite_job_invocation_id: Option<bool>,
    set_build_event_binary_file_path: Option<bool>,
    set_execution_log_compact_file_path: Option<bool>,
}

#[cfg(feature = "bazel")]
impl BazelBepOverrides {
    fn apply(&self, base: BazelCodegenConfig) -> BazelCodegenConfig {
        BazelCodegenConfig {
            use_buildkite_job_invocation_id: self
                .use_buildkite_job_invocation_id
                .unwrap_or(base.use_buildkite_job_invocation_id),
            set_build_event_binary_file_path: self
                .set_build_event_binary_file_path
                .unwrap_or(base.set_build_event_binary_file_path),
            set_execution_log_compact_file_path: self
                .set_execution_log_compact_file_path
                .unwrap_or(base.set_execution_log_compact_file_path),
        }
    }
}

#[cfg(feature = "bazel")]
fn verb_supports_bep_capture(verb: &str) -> bool {
    matches!(
        verb.trim(),
        "build" | "test" | "run" | "coverage" | "cquery" | "aquery"
    )
}

/// Query verbs don't execute spawns, so an execution log would be empty.
#[cfg(feature = "bazel")]
fn verb_executes_actions(verb: &str) -> bool {
    matches!(verb.trim(), "build" | "test" | "run" | "coverage")
}

#[cfg(feature = "bazel")]
fn bazel_runtime_flag_suffix(verb: &str, config: BazelCodegenConfig, cmd_idx: usize) -> String {
    if !verb_supports_bep_capture(verb) {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::with_capacity(3);
    if config.use_buildkite_job_invocation_id {
        parts.push(BAZEL_INVOCATION_ID_FLAG.to_string());
    }
    if config.set_build_event_binary_file_path {
        parts.push(bazel_bep_file_flag(cmd_idx));
    }
    if config.set_execution_log_compact_file_path && verb_executes_actions(verb) {
        parts.push(bazel_execlog_file_flag(cmd_idx));
    }
    parts.join(" ")
}

#[cfg(feature = "bazel")]
fn inject_before_arg_separator(cmd: &str, injected: &str) -> String {
    let tokens: Vec<&str> = cmd.split_whitespace().collect();
    match tokens.iter().position(|t| *t == "--") {
        None => format!("{} {}", cmd, injected),
        Some(pos) => {
            let pre = tokens[..pos].join(" ");
            let post = tokens[pos..].join(" ");
            format!("{} {} {}", pre, injected, post)
        }
    }
}

#[derive(Clone)]
struct CommandValue(CommandSource);

impl CommandValue {
    fn from_cmd(cmd: CmdExpr) -> Self {
        Self(CommandSource::Shell(cmd))
    }

    fn from_runtime(expr: syn::Expr) -> Self {
        Self(CommandSource::Runtime(expr))
    }

    fn from_spread(expr: syn::Expr, span: proc_macro2::Span) -> Self {
        Self(CommandSource::Spread(expr, span))
    }

    #[cfg(feature = "bazel")]
    fn from_bazel(bazel: BazelExpr) -> Self {
        Self(CommandSource::Bazel(bazel))
    }

    #[cfg(feature = "bazel")]
    #[allow(clippy::too_many_arguments)]
    fn from_dynamic_bazel_with_overrides(
        startup_flags: Vec<String>,
        base_cmd: String,
        flags: Option<DynamicValue>,
        extra_flags: Vec<String>,
        dynamic_flags: Vec<BazelFlagItem>,
        target: Option<DynamicValue>,
        args: Vec<BazelArgItem>,
        bep_overrides: BazelBepOverrides,
        env: Option<CmdEnvSpec>,
        validate_targets: bool,
    ) -> Self {
        Self(CommandSource::DynamicBazel {
            startup_flags,
            base_cmd,
            flags,
            extra_flags,
            dynamic_flags,
            target,
            args,
            bep_overrides,
            env,
            validate_targets,
        })
    }

    /// Get the command string value (for static commands only)
    #[cfg(feature = "bazel")]
    fn get_command_string(&self) -> String {
        match &self.0 {
            CommandSource::Shell(cmd) => cmd.command.clone(),
            CommandSource::Runtime(_) | CommandSource::Spread(..) => String::new(),
            #[cfg(feature = "bazel")]
            CommandSource::Bazel(bazel) => format!("bazel {}", bazel.command),
            #[cfg(feature = "bazel")]
            CommandSource::DynamicBazel {
                startup_flags,
                base_cmd,
                flags,
                extra_flags,
                target,
                args,
                ..
            } => {
                let startup_str = startup_flags.join(" ");
                let flags_str = match flags {
                    Some(DynamicValue::Literal(s)) => s.clone(),
                    Some(_) => "<dynamic-flags>".to_string(),
                    None if !extra_flags.is_empty() => extra_flags.join(" "),
                    None => String::new(),
                };
                let target_str = match target {
                    Some(DynamicValue::Literal(s)) => s.clone(),
                    Some(_) => "<dynamic-targets>".to_string(),
                    None => String::new(),
                };
                let args_str = if args.is_empty() {
                    String::new()
                } else {
                    let arg_strs: Vec<String> = args
                        .iter()
                        .map(|a| match a.as_literal() {
                            Some(s) => s.to_string(),
                            None => "<dynamic-arg>".to_string(),
                        })
                        .collect();
                    format!("-- {}", arg_strs.join(" "))
                };
                [
                    "bazel",
                    startup_str.as_str(),
                    base_cmd.trim(),
                    flags_str.as_str(),
                    target_str.as_str(),
                    args_str.as_str(),
                ]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
            }
        }
    }

    /// Get the command name for allowlist validation
    fn get_command_name(&self) -> String {
        match &self.0 {
            CommandSource::Shell(cmd) => cmd.command_name.clone(),
            CommandSource::Runtime(_) | CommandSource::Spread(..) => String::new(),
            #[cfg(feature = "bazel")]
            CommandSource::Bazel(_) => "bazel".to_string(),
            #[cfg(feature = "bazel")]
            CommandSource::DynamicBazel { .. } => "bazel".to_string(),
        }
    }

    /// Get undefined vars flagged by bashrs (SC2154)
    /// These are vars that aren't defined inline in the script
    fn get_undefined_vars(&self) -> &[String] {
        match &self.0 {
            CommandSource::Shell(cmd) => &cmd.undefined_vars,
            CommandSource::Runtime(_) | CommandSource::Spread(..) => &[],
            #[cfg(feature = "bazel")]
            CommandSource::Bazel(bazel) => &bazel.undefined_vars,
            #[cfg(feature = "bazel")]
            CommandSource::DynamicBazel { .. } => &[],
        }
    }

    /// Get span for error reporting
    fn span(&self) -> proc_macro2::Span {
        match &self.0 {
            CommandSource::Shell(cmd) => cmd.span,
            CommandSource::Runtime(_) => proc_macro2::Span::call_site(),
            CommandSource::Spread(_, span) => *span,
            #[cfg(feature = "bazel")]
            CommandSource::Bazel(bazel) => bazel.span,
            #[cfg(feature = "bazel")]
            CommandSource::DynamicBazel { .. } => proc_macro2::Span::call_site(),
        }
    }

    /// Check if this is a bazel command
    #[allow(dead_code)]
    fn is_bazel(&self) -> bool {
        match &self.0 {
            CommandSource::Shell(_) | CommandSource::Runtime(_) | CommandSource::Spread(..) => {
                false
            }
            #[cfg(feature = "bazel")]
            CommandSource::Bazel(_) => true,
            #[cfg(feature = "bazel")]
            CommandSource::DynamicBazel { .. } => true,
        }
    }

    /// Check if this is a runtime expression (can't be validated at compile time)
    #[allow(dead_code)]
    fn is_runtime(&self) -> bool {
        match &self.0 {
            CommandSource::Runtime(_) | CommandSource::Spread(..) => true,
            #[cfg(feature = "bazel")]
            CommandSource::DynamicBazel { .. } => true,
            _ => false,
        }
    }

    /// Get the bazel verb if this is a bazel command
    #[cfg(feature = "bazel")]
    #[allow(dead_code)]
    fn bazel_verb(&self) -> Option<&str> {
        match &self.0 {
            CommandSource::Shell(_) | CommandSource::Runtime(_) | CommandSource::Spread(..) => None,
            CommandSource::Bazel(bazel) => Some(&bazel.verb),
            CommandSource::DynamicBazel { base_cmd, .. } => Some(base_cmd.trim()),
        }
    }

    #[cfg(feature = "bazel")]
    fn to_bazel_tokens_with_validation(
        &self,
        cmd_idx: usize,
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        match &self.0 {
            CommandSource::Bazel(bazel) => {
                let verb = &bazel.verb;
                let effective = bazel.bep_overrides.apply(bazel_config);
                let bep_suffix = bazel_runtime_flag_suffix(verb, effective, cmd_idx);
                let cmd_string = if bep_suffix.is_empty() {
                    format!("bazel {}", bazel.command)
                } else {
                    format!(
                        "bazel {}",
                        inject_before_arg_separator(&bazel.command, &bep_suffix)
                    )
                };
                let command = &bazel.command;

                let args: Vec<&str> = command.split_whitespace().collect();
                let targets = crate::targets::extract_targets_from_args(&args);
                let targets_str = targets.join(" ");

                let flags: Vec<&str> = args
                    .iter()
                    .filter(|a| a.starts_with('-') && !a.starts_with("-//") && !a.starts_with("-@"))
                    .copied()
                    .collect();
                let flags_str = flags.join(" ");

                let base = if targets_str.is_empty() && flags_str.is_empty() {
                    quote! { #cmd_string.to_string() }
                } else {
                    quote! {
                        {
                            ::rust_buildkite::validation::validate_targets(#targets_str);
                            ::rust_buildkite::validation::validate_flags_str(#verb, #flags_str);
                            #cmd_string.to_string()
                        }
                    }
                };
                match &bazel.env {
                    Some(env_spec) => env_spec.wrap_tokens(base, true),
                    None => base,
                }
            }
            CommandSource::DynamicBazel {
                startup_flags,
                base_cmd,
                flags,
                extra_flags,
                dynamic_flags,
                target,
                args,
                bep_overrides,
                env,
                validate_targets,
            } => {
                let verb = base_cmd.trim();
                let effective = bep_overrides.apply(bazel_config);
                let flags_var = format!("__flags_{}", cmd_idx);
                let target_var = format!("__target_{}", cmd_idx);

                let (flags_validation, flags_tokens) = if !dynamic_flags.is_empty() {
                    let flags_ident = syn::Ident::new(&flags_var, proc_macro2::Span::call_site());
                    let base_push = match flags {
                        Some(dv) => {
                            let inner = dv.to_tokens();
                            quote! {
                                let __base_f: String = (#inner).to_string();
                                if !__base_f.is_empty() {
                                    __flag_parts.push(__base_f);
                                }
                            }
                        }
                        None => quote! {},
                    };
                    let dyn_pushes: Vec<TokenStream2> = dynamic_flags
                        .iter()
                        .map(|item| match item {
                            BazelFlagItem::Value(dv) => {
                                let inner = dv.to_tokens();
                                quote! {
                                    let __f: String = (#inner).to_string();
                                    if !__f.is_empty() {
                                        __flag_parts.push(__f);
                                    }
                                }
                            }
                            BazelFlagItem::Spread(expr) => {
                                quote! {
                                    for __f in #expr {
                                        let __s: String = ::std::string::ToString::to_string(&__f);
                                        if !__s.is_empty() {
                                            __flag_parts.push(__s);
                                        }
                                    }
                                }
                            }
                        })
                        .collect();
                    let extra_pushes: Vec<TokenStream2> = extra_flags
                        .iter()
                        .map(|f| quote! { __flag_parts.push(#f.to_string()); })
                        .collect();
                    let validation = quote! {
                        let #flags_ident = {
                            let mut __flag_parts: Vec<String> = Vec::new();
                            #base_push
                            #(#dyn_pushes)*
                            #(#extra_pushes)*
                            let __val: String = __flag_parts.join(" ");
                            if !__val.is_empty() {
                                ::rust_buildkite::validation::validate_flags_str(#verb, &__val);
                            }
                            __val
                        };
                    };
                    (validation, quote! { #flags_ident })
                } else {
                    match flags {
                        Some(dv) if extra_flags.is_empty() => {
                            dv.to_tokens_with_flags_validation(verb, &flags_var)
                        }
                        Some(dv) => {
                            let extra_joined = extra_flags.join(" ");
                            let flags_ident =
                                syn::Ident::new(&flags_var, proc_macro2::Span::call_site());
                            let inner = dv.to_tokens();
                            let validation = quote! {
                                let #flags_ident = {
                                    let __dyn: String = (#inner).to_string();
                                    let __val: String = if __dyn.is_empty() {
                                        #extra_joined.to_string()
                                    } else {
                                        format!("{} {}", __dyn, #extra_joined)
                                    };
                                    ::rust_buildkite::validation::validate_flags_str(#verb, &__val);
                                    __val
                                };
                            };
                            (validation, quote! { #flags_ident })
                        }
                        None if !extra_flags.is_empty() => {
                            let joined = extra_flags.join(" ");
                            let flags_ident =
                                syn::Ident::new(&flags_var, proc_macro2::Span::call_site());
                            let validation = quote! {
                                let #flags_ident = {
                                    let __val: String = #joined.to_string();
                                    ::rust_buildkite::validation::validate_flags_str(#verb, &__val);
                                    __val
                                };
                            };
                            (validation, quote! { #flags_ident })
                        }
                        None => (quote! {}, quote! { "" }),
                    }
                };

                let (target_validation, target_tokens) = match target {
                    Some(dv) if verb == "query" => {
                        let inner = dv.to_tokens();
                        let target_ident =
                            syn::Ident::new(&target_var, proc_macro2::Span::call_site());
                        (
                            quote! {
                                let #target_ident = ::rust_buildkite::cmd_env::quote_buildkite_arg(
                                    &::std::string::ToString::to_string(&#inner),
                                );
                            },
                            quote! { #target_ident },
                        )
                    }
                    Some(dv) if !*validate_targets => {
                        let inner = dv.to_tokens();
                        let target_ident =
                            syn::Ident::new(&target_var, proc_macro2::Span::call_site());
                        (
                            quote! {
                                let #target_ident: String = (#inner).to_string();
                            },
                            quote! { #target_ident },
                        )
                    }
                    Some(dv) => dv.to_tokens_with_target_validation(&target_var),
                    None => (quote! {}, quote! { "" }),
                };

                let args_tokens = if args.is_empty() {
                    quote! { String::new() }
                } else {
                    let arg_pushes: Vec<TokenStream2> = args
                        .iter()
                        .map(|item| match item {
                            BazelArgItem::Value(dv) => {
                                let inner = dv.to_tokens();
                                quote! {
                                    __args.push(::rust_buildkite::cmd_env::quote_buildkite_arg(
                                        &::std::string::ToString::to_string(&#inner),
                                    ));
                                }
                            }
                            BazelArgItem::Spread(expr) => {
                                quote! {
                                    for __a in #expr {
                                        __args.push(::rust_buildkite::cmd_env::quote_buildkite_arg(
                                            &::std::string::ToString::to_string(&__a),
                                        ));
                                    }
                                }
                            }
                            BazelArgItem::ShellValue(dv) => {
                                let inner = dv.to_tokens();
                                quote! {
                                    __args.push(::rust_buildkite::cmd_env::escape_buildkite_dollars(
                                        &::std::string::ToString::to_string(&#inner),
                                    ));
                                }
                            }
                            BazelArgItem::ShellSpread(expr) => {
                                quote! {
                                    for __a in #expr {
                                        __args.push(::rust_buildkite::cmd_env::escape_buildkite_dollars(
                                            &::std::string::ToString::to_string(&__a),
                                        ));
                                    }
                                }
                            }
                        })
                        .collect();
                    quote! {
                        {
                            let mut __args: Vec<String> = Vec::new();
                            #(#arg_pushes)*
                            if __args.is_empty() {
                                String::new()
                            } else {
                                format!("-- {}", __args.join(" "))
                            }
                        }
                    }
                };

                let args_var = syn::Ident::new(
                    &format!("__args_{}", cmd_idx),
                    proc_macro2::Span::call_site(),
                );
                let startup_joined = startup_flags.join(" ");
                let bep_suffix = bazel_runtime_flag_suffix(verb, effective, cmd_idx);
                let base = quote! {
                    {
                        #flags_validation
                        #target_validation
                        let #args_var = #args_tokens;
                        let __parts: [&str; 7] = [
                            "bazel",
                            #startup_joined,
                            #verb,
                            (#flags_tokens).as_ref(),
                            #bep_suffix,
                            (#target_tokens).as_ref(),
                            #args_var.as_str(),
                        ];
                        __parts
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ")
                    }
                };
                match env {
                    Some(env_spec) => env_spec.wrap_tokens(base, true),
                    None => base,
                }
            }
            _ => {
                let cmd_string = self.get_command_string();
                quote! { #cmd_string.to_string() }
            }
        }
    }

    fn to_shell_tokens_with_validation(&self) -> TokenStream2 {
        match &self.0 {
            CommandSource::Shell(cmd) => {
                let cmd_string = &cmd.command;
                let cmd_name = &cmd.command_name;

                let base = if cmd_name.starts_with('/')
                    || cmd_name.starts_with("./")
                    || cmd_name.contains('/')
                {
                    quote! {
                        {
                            ::rust_buildkite::validation::validate_path(#cmd_name);
                            #cmd_string.to_string()
                        }
                    }
                } else {
                    quote! { #cmd_string.to_string() }
                };
                match &cmd.env {
                    Some(env_spec) => env_spec.wrap_tokens(base, false),
                    None => base,
                }
            }
            CommandSource::Runtime(expr) => {
                quote! { (#expr).to_string() }
            }
            CommandSource::Spread(_, _) => {
                unreachable!("CommandSource::Spread is handled in commands_entries_to_tokens")
            }
            #[cfg(feature = "bazel")]
            _ => {
                let cmd_string = self.get_command_string();
                quote! { #cmd_string.to_string() }
            }
        }
    }
}

#[derive(Clone)]
enum DependsOnEntry {
    String(DynamicValue, proc_macro2::Span),
    Object {
        step: DynamicValue,
        span: proc_macro2::Span,
        allow_failure: bool,
    },
    Spread(Box<syn::Expr>, proc_macro2::Span),
    Runtime(Box<syn::Expr>, proc_macro2::Span),
}

impl DependsOnEntry {
    fn step(&self) -> Option<&str> {
        match self {
            DependsOnEntry::String(DynamicValue::Literal(s), _)
            | DependsOnEntry::Object {
                step: DynamicValue::Literal(s),
                ..
            } => Some(s),
            _ => None,
        }
    }

    fn span(&self) -> proc_macro2::Span {
        match self {
            DependsOnEntry::String(_, span)
            | DependsOnEntry::Object { span, .. }
            | DependsOnEntry::Spread(_, span)
            | DependsOnEntry::Runtime(_, span) => *span,
        }
    }

    /// Parses either `runtime!(expr)` or `[item, ..spread, ...]`.
    fn parse_field(
        input: ParseStream,
        out: &mut Vec<DependsOnEntry>,
        explicit_empty: &mut bool,
    ) -> Result<()> {
        if input.peek(Ident) {
            let ident: Ident = input.parse()?;
            if ident == "runtime" {
                input.parse::<Token![!]>()?;
                let rt_content;
                syn::parenthesized!(rt_content in input);
                let expr: syn::Expr = rt_content.parse()?;
                out.push(DependsOnEntry::Runtime(Box::new(expr), ident.span()));
                return Ok(());
            }
            return Err(Error::new(
                ident.span(),
                format!("expected [...] or runtime!(...), got '{}'", ident),
            ));
        }
        let deps_content;
        bracketed!(deps_content in input);
        if deps_content.is_empty() {
            *explicit_empty = true;
        }
        while !deps_content.is_empty() {
            if deps_content.peek(Token![..]) {
                let dots: Token![..] = deps_content.parse()?;
                let expr: syn::Expr = deps_content.parse()?;
                out.push(DependsOnEntry::Spread(Box::new(expr), dots.spans[0]));
            } else {
                out.push(DependsOnEntry::parse(&deps_content)?);
            }
            if deps_content.peek(Token![,]) {
                deps_content.parse::<Token![,]>()?;
            }
        }
        Ok(())
    }

    fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(syn::token::Brace) {
            let obj;
            braced!(obj in input);
            let mut step: Option<(DynamicValue, proc_macro2::Span)> = None;
            let mut allow_failure = false;
            while !obj.is_empty() {
                let key: Ident = obj.parse()?;
                obj.parse::<Token![:]>()?;
                match key.to_string().as_str() {
                    "step" => {
                        let span = obj.span();
                        let val = DynamicValue::parse(&obj)?;
                        step = Some((val, span));
                    }
                    "allow_failure" => {
                        let lit: syn::LitBool = obj.parse()?;
                        allow_failure = lit.value();
                    }
                    other => {
                        return Err(Error::new(
                            key.span(),
                            format!(
                                "unknown depends_on object field '{}'; expected 'step' or 'allow_failure'",
                                other
                            ),
                        ));
                    }
                }
                if obj.peek(Token![,]) {
                    obj.parse::<Token![,]>()?;
                }
            }
            let (step, span) = step.ok_or_else(|| {
                Error::new(obj.span(), "depends_on object requires a 'step' field")
            })?;
            Ok(DependsOnEntry::Object {
                step,
                span,
                allow_failure,
            })
        } else {
            let span = input.span();
            let val = DynamicValue::parse(input)?;
            Ok(DependsOnEntry::String(val, span))
        }
    }

    fn to_tokens(&self) -> TokenStream2 {
        match self {
            DependsOnEntry::String(s, _) => {
                let s_tokens = s.to_tokens();
                quote! { ::rust_buildkite::DependsOnListItem::String((#s_tokens).to_string()) }
            }
            DependsOnEntry::Object {
                step,
                allow_failure,
                ..
            } => {
                let step_tokens = step.to_tokens();
                quote! {
                    ::rust_buildkite::DependsOnListItem::Object {
                        step: Some((#step_tokens).to_string()),
                        allow_failure: #allow_failure,
                    }
                }
            }
            DependsOnEntry::Spread(..) | DependsOnEntry::Runtime(..) => {
                unreachable!("DependsOnEntry::Spread/Runtime must be emitted via list_tokens")
            }
        }
    }

    fn list_tokens(entries: &[DependsOnEntry], explicit_empty: bool) -> TokenStream2 {
        if entries.is_empty() && !explicit_empty {
            return quote! {};
        }
        if let [DependsOnEntry::Runtime(expr, _)] = entries {
            return quote! {
                .depends_on(::rust_buildkite::macro_support::IntoDependsOn::into_depends_on(#expr))
            };
        }
        let has_spread = entries
            .iter()
            .any(|e| matches!(e, DependsOnEntry::Spread(..) | DependsOnEntry::Runtime(..)));
        if !has_spread {
            let deps: Vec<TokenStream2> = entries.iter().map(DependsOnEntry::to_tokens).collect();
            return quote! {
                .depends_on(Some(::rust_buildkite::DependsOn::DependsOnList(
                    ::rust_buildkite::DependsOnList(vec![
                        #(#deps),*
                    ])
                )))
            };
        }
        let pushes: Vec<TokenStream2> = entries
            .iter()
            .map(|e| match e {
                DependsOnEntry::Spread(expr, _) | DependsOnEntry::Runtime(expr, _) => quote! {
                    __deps.extend(
                        (#expr).into_iter().map(
                            ::rust_buildkite::macro_support::IntoDependsOnItem::into_depends_on_item
                        )
                    );
                },
                other => {
                    let item = other.to_tokens();
                    quote! { __deps.push(#item); }
                }
            })
            .collect();
        quote! {
            .depends_on({
                let mut __deps: ::std::vec::Vec<::rust_buildkite::DependsOnListItem> =
                    ::std::vec::Vec::new();
                #(#pushes)*
                if __deps.is_empty() {
                    ::std::option::Option::None
                } else {
                    ::std::option::Option::Some(::rust_buildkite::DependsOn::DependsOnList(
                        ::rust_buildkite::DependsOnList(__deps)
                    ))
                }
            })
        }
    }
}

#[derive(Clone)]
enum TimeoutValue {
    Literal(syn::LitInt),
    Runtime(Box<syn::Expr>),
}

impl TimeoutValue {
    fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(Ident) {
            let ident: Ident = input.parse()?;
            if ident == "runtime" {
                input.parse::<Token![!]>()?;
                let rt_content;
                syn::parenthesized!(rt_content in input);
                let expr: syn::Expr = rt_content.parse()?;
                return Ok(TimeoutValue::Runtime(Box::new(expr)));
            }
            return Err(Error::new(
                ident.span(),
                format!("expected integer literal or runtime!(...), got '{}'", ident),
            ));
        }
        Ok(TimeoutValue::Literal(input.parse()?))
    }

    fn to_tokens(&self) -> TokenStream2 {
        match self {
            TimeoutValue::Literal(lit) => quote! {
                .timeout_in_minutes(Some(::std::num::NonZeroU64::new(#lit).expect("timeout must be > 0")))
            },
            TimeoutValue::Runtime(expr) => quote! {
                .timeout_in_minutes(
                    ::rust_buildkite::macro_support::IntoTimeout::into_timeout(#expr)
                )
            },
        }
    }
}

#[derive(Clone)]
enum ConcurrencyValue {
    Literal(syn::LitInt),
    Runtime(Box<syn::Expr>),
}

impl ConcurrencyValue {
    fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(Ident) {
            let ident: Ident = input.parse()?;
            if ident == "runtime" {
                input.parse::<Token![!]>()?;
                let rt_content;
                syn::parenthesized!(rt_content in input);
                let expr: syn::Expr = rt_content.parse()?;
                return Ok(ConcurrencyValue::Runtime(Box::new(expr)));
            }
            return Err(Error::new(
                ident.span(),
                format!("expected integer literal or runtime!(...), got '{}'", ident),
            ));
        }
        Ok(ConcurrencyValue::Literal(input.parse()?))
    }

    fn to_tokens(&self) -> TokenStream2 {
        match self {
            ConcurrencyValue::Literal(lit) => quote! { .concurrency(Some(#lit)) },
            ConcurrencyValue::Runtime(expr) => quote! {
                .concurrency(
                    ::rust_buildkite::macro_support::IntoConcurrency::into_concurrency(#expr)
                )
            },
        }
    }
}

#[derive(Clone)]
enum ArtifactPathEntry {
    Literal(LitStr),
    Spread(Box<syn::Expr>),
}

impl ArtifactPathEntry {
    fn parse_field(input: ParseStream, out: &mut Vec<ArtifactPathEntry>) -> Result<()> {
        if input.peek(Ident) {
            let ident: Ident = input.parse()?;
            if ident == "runtime" {
                input.parse::<Token![!]>()?;
                let rt_content;
                syn::parenthesized!(rt_content in input);
                let expr: syn::Expr = rt_content.parse()?;
                out.push(ArtifactPathEntry::Spread(Box::new(expr)));
                return Ok(());
            }
            return Err(Error::new(
                ident.span(),
                format!("expected [...] or runtime!(...), got '{}'", ident),
            ));
        }
        let paths_content;
        bracketed!(paths_content in input);
        while !paths_content.is_empty() {
            if paths_content.peek(Token![..]) {
                paths_content.parse::<Token![..]>()?;
                let expr: syn::Expr = paths_content.parse()?;
                out.push(ArtifactPathEntry::Spread(Box::new(expr)));
            } else {
                let path: LitStr = paths_content.parse()?;
                out.push(ArtifactPathEntry::Literal(path));
            }
            if paths_content.peek(Token![,]) {
                paths_content.parse::<Token![,]>()?;
            }
        }
        Ok(())
    }

    fn list_tokens(entries: &[ArtifactPathEntry]) -> TokenStream2 {
        if entries.is_empty() {
            return quote! {};
        }
        let has_spread = entries
            .iter()
            .any(|e| matches!(e, ArtifactPathEntry::Spread(_)));
        if !has_spread {
            let paths: Vec<&LitStr> = entries
                .iter()
                .map(|e| match e {
                    ArtifactPathEntry::Literal(l) => l,
                    ArtifactPathEntry::Spread(_) => unreachable!(),
                })
                .collect();
            return quote! {
                .artifact_paths(Some(::rust_buildkite::CommandStepArtifactPaths::Array(vec![
                    #(#paths.to_string()),*
                ])))
            };
        }
        let pushes: Vec<TokenStream2> = entries
            .iter()
            .map(|e| match e {
                ArtifactPathEntry::Literal(l) => quote! { __paths.push(#l.to_string()); },
                ArtifactPathEntry::Spread(expr) => quote! {
                    __paths.extend((#expr).into_iter().map(|__p| __p.to_string()));
                },
            })
            .collect();
        quote! {
            .artifact_paths({
                let mut __paths: ::std::vec::Vec<::std::string::String> = ::std::vec::Vec::new();
                #(#pushes)*
                if __paths.is_empty() {
                    ::std::option::Option::None
                } else {
                    ::std::option::Option::Some(
                        ::rust_buildkite::CommandStepArtifactPaths::Array(__paths)
                    )
                }
            })
        }
    }
}

#[derive(Clone)]
enum SoftFailExitStatusDef {
    Integer(i64),
    Any,
}

#[derive(Clone, Default)]
enum SoftFailDef {
    #[default]
    None,
    Bool(bool),
    List(Vec<SoftFailExitStatusDef>),
    Runtime(Box<syn::Expr>),
}

impl SoftFailDef {
    fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(Ident) {
            let ident: Ident = input.parse()?;
            if ident == "runtime" {
                input.parse::<Token![!]>()?;
                let rt_content;
                syn::parenthesized!(rt_content in input);
                let expr: syn::Expr = rt_content.parse()?;
                return Ok(SoftFailDef::Runtime(Box::new(expr)));
            }
            return Err(Error::new(
                ident.span(),
                format!("expected bool, [...], or runtime!(...), got '{}'", ident),
            ));
        }
        if input.peek(syn::token::Bracket) {
            let list;
            bracketed!(list in input);
            let mut entries = Vec::new();
            while !list.is_empty() {
                let obj;
                braced!(obj in list);
                let mut exit_status: Option<SoftFailExitStatusDef> = None;
                while !obj.is_empty() {
                    let key: Ident = obj.parse()?;
                    obj.parse::<Token![:]>()?;
                    match key.to_string().as_str() {
                        "exit_status" => {
                            if obj.peek(LitStr) {
                                let lit: LitStr = obj.parse()?;
                                if lit.value() == "*" {
                                    exit_status = Some(SoftFailExitStatusDef::Any);
                                } else {
                                    return Err(Error::new(
                                        lit.span(),
                                        "soft_fail exit_status string must be \"*\"",
                                    ));
                                }
                            } else {
                                let lit: syn::LitInt = obj.parse()?;
                                let code: i64 = lit.base10_parse()?;
                                exit_status = Some(SoftFailExitStatusDef::Integer(code));
                            }
                        }
                        other => {
                            return Err(Error::new(
                                key.span(),
                                format!(
                                    "unknown soft_fail object field '{}'; expected 'exit_status'",
                                    other
                                ),
                            ));
                        }
                    }
                    if obj.peek(Token![,]) {
                        obj.parse::<Token![,]>()?;
                    }
                }
                let status = exit_status.ok_or_else(|| {
                    Error::new(obj.span(), "soft_fail object requires 'exit_status'")
                })?;
                entries.push(status);
                if list.peek(Token![,]) {
                    list.parse::<Token![,]>()?;
                }
            }
            Ok(SoftFailDef::List(entries))
        } else {
            let val: syn::LitBool = input.parse()?;
            Ok(SoftFailDef::Bool(val.value()))
        }
    }

    fn to_tokens(&self) -> TokenStream2 {
        match self {
            SoftFailDef::None | SoftFailDef::Bool(false) => quote! {},
            SoftFailDef::Bool(true) => {
                quote! { .soft_fail(Some(::rust_buildkite::SoftFail::Boolean(true))) }
            }
            SoftFailDef::Runtime(expr) => quote! {
                .soft_fail(
                    ::rust_buildkite::macro_support::IntoSoftFail::into_soft_fail(#expr)
                )
            },
            SoftFailDef::List(entries) => {
                let items: Vec<TokenStream2> = entries
                    .iter()
                    .map(|e| match e {
                        SoftFailExitStatusDef::Integer(n) => quote! {
                            ::rust_buildkite::SoftFailObject {
                                exit_status: Some(::rust_buildkite::SoftFailObjectExitStatus::Integer(#n)),
                            }
                        },
                        SoftFailExitStatusDef::Any => quote! {
                            ::rust_buildkite::SoftFailObject {
                                exit_status: Some(::std::convert::TryFrom::try_from("*").expect("valid wildcard exit_status")),
                            }
                        },
                    })
                    .collect();
                quote! {
                    .soft_fail(Some(::rust_buildkite::SoftFail::SoftFailList(
                        ::rust_buildkite::SoftFailList(vec![#(#items),*])
                    )))
                }
            }
        }
    }
}

struct CommandStepDef {
    commands: Vec<CommandValue>,
    runtime_commands: Option<syn::Expr>,
    label: Option<syn::Expr>,
    key: Option<KeyValue>,
    depends_on: Vec<DependsOnEntry>,
    explicit_empty_depends_on: bool,
    env: Vec<(String, DynamicValue)>,
    timeout_in_minutes: Option<TimeoutValue>,
    soft_fail: SoftFailDef,
    parallelism: Option<syn::LitInt>,
    artifact_paths: Vec<ArtifactPathEntry>,
    agents: Vec<(String, DynamicValue)>,
    branches: Vec<LitStr>,
    if_condition: Option<DynamicValue>,
    cache: Option<CacheConfig>,
    retry: Option<RetryConfig>,
    plugins: Vec<PluginConfigValue>,
    extra_plugins: Vec<PluginConfigValue>,
    /// Skip `default_plugins` for this step only. A host-only step — an image build that
    /// needs the agent's own Docker daemon, say — cannot run inside the default `docker`
    /// plugin, and nothing else in the macro can express that.
    no_default_plugins: bool,
    /// Name of a `presets:` entry whose `env`, `cache` and `timeout_in_minutes` this
    /// step inherits, with its own attributes winning.
    preset: Option<LitStr>,
    /// Glob(s) that skip this step when no changed file matches; agent-applied at upload.
    if_changed: Option<IfChangedValue>,
    notify: Vec<NestedValue>,
    matrix: Option<NestedValue>,
    concurrency: Option<ConcurrencyValue>,
    concurrency_group: Option<DynamicValue>,
    skip: Option<SkipValue>,
    priority: Option<syn::LitInt>,
    allow_dependency_failure: bool,
}

/// Cache configuration for command steps (string, array of paths, or named/sized volume object)
#[derive(Clone)]
enum CacheConfig {
    String(LitStr),
    Array(Vec<LitStr>),
    Object {
        name: Option<LitStr>,
        paths: Vec<LitStr>,
        size: Option<LitStr>,
    },
}

impl CacheConfig {
    fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(LitStr) {
            return Ok(Self::String(input.parse()?));
        }
        if input.peek(syn::token::Bracket) {
            let cache_content;
            bracketed!(cache_content in input);
            let mut paths = Vec::new();
            while !cache_content.is_empty() {
                paths.push(cache_content.parse::<LitStr>()?);
                if cache_content.peek(Token![,]) {
                    cache_content.parse::<Token![,]>()?;
                }
            }
            return Ok(Self::Array(paths));
        }
        if input.peek(syn::token::Brace) {
            let obj_content;
            braced!(obj_content in input);
            let mut name: Option<LitStr> = None;
            let mut paths: Option<Vec<LitStr>> = None;
            let mut size: Option<LitStr> = None;

            while !obj_content.is_empty() {
                let key: Ident = obj_content.parse()?;
                obj_content.parse::<Token![:]>()?;
                match key.to_string().as_str() {
                    "name" => {
                        name = Some(obj_content.parse()?);
                    }
                    "paths" => {
                        let paths_content;
                        bracketed!(paths_content in obj_content);
                        let mut list = Vec::new();
                        while !paths_content.is_empty() {
                            list.push(paths_content.parse::<LitStr>()?);
                            if paths_content.peek(Token![,]) {
                                paths_content.parse::<Token![,]>()?;
                            }
                        }
                        paths = Some(list);
                    }
                    "size" => {
                        let lit: LitStr = obj_content.parse()?;
                        let val = lit.value();
                        let valid = val.len() >= 2
                            && val.ends_with('g')
                            && val[..val.len() - 1].bytes().all(|b| b.is_ascii_digit());
                        if !valid {
                            return Err(Error::new(
                                lit.span(),
                                "cache size must match `^\\d+g$` (e.g. \"20g\", \"100g\")",
                            ));
                        }
                        size = Some(lit);
                    }
                    other => {
                        return Err(Error::new(
                            key.span(),
                            format!(
                                "unknown cache field `{other}`; expected `name`, `paths`, or `size`"
                            ),
                        ));
                    }
                }
                if obj_content.peek(Token![,]) {
                    obj_content.parse::<Token![,]>()?;
                }
            }

            let paths = paths.ok_or_else(|| {
                Error::new(obj_content.span(), "cache object requires `paths: [...]`")
            })?;
            return Ok(Self::Object { name, paths, size });
        }
        Err(input.error("expected cache path string, array `[...]`, or object `{ paths: [...] }`"))
    }

    fn to_tokens(&self) -> TokenStream2 {
        match self {
            Self::String(s) => quote! { ::rust_buildkite::Cache::String(#s.to_string()) },
            Self::Array(paths) => quote! {
                ::rust_buildkite::Cache::Array(vec![#(#paths.to_string()),*])
            },
            Self::Object { name, paths, size } => {
                let name_tokens = match name {
                    Some(n) => quote! { Some(#n.to_string()) },
                    None => quote! { None },
                };
                let size_tokens = match size {
                    Some(s) => quote! {
                        Some(#s.parse::<::rust_buildkite::CacheObjectSize>().expect("validated cache size"))
                    },
                    None => quote! { None },
                };
                quote! {
                    ::rust_buildkite::Cache::Object {
                        name: #name_tokens,
                        paths: vec![#(#paths.to_string()),*],
                        size: #size_tokens,
                    }
                }
            }
        }
    }
}

/// Retry configuration for command steps
#[derive(Clone, Default)]
struct RetryConfig {
    automatic: Option<NestedValue>,
    manual: Option<NestedValue>,
}

/// Skip value - can be bool or string reason
#[derive(Clone)]
enum SkipValue {
    Bool(bool),
    Reason(String),
}

/// Field definition for block/input steps
#[derive(Clone)]
enum FieldDef {
    Text(TextFieldDef),
    Select(SelectFieldDef),
    Spread(Box<syn::Expr>),
}

/// Text field for block/input steps
#[derive(Clone, Default)]
struct TextFieldDef {
    key: Option<DynamicValue>,
    text: Option<DynamicValue>,
    hint: Option<DynamicValue>,
    required: Option<bool>,
    default: Option<DynamicValue>,
    format: Option<DynamicValue>,
}

/// Select field for block/input steps
#[derive(Clone, Default)]
struct SelectFieldDef {
    key: Option<DynamicValue>,
    select: Option<DynamicValue>,
    hint: Option<DynamicValue>,
    required: Option<bool>,
    default: Option<DynamicValue>,
    multiple: Option<bool>,
    options: Vec<SelectOptionEntry>,
}

/// Option entry for select field: literal `{ label, value }` or `..spread`
#[derive(Clone)]
enum SelectOptionEntry {
    Literal {
        label: DynamicValue,
        value: DynamicValue,
    },
    Spread(Box<syn::Expr>),
}

impl FieldDef {
    fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(Token![..]) {
            input.parse::<Token![..]>()?;
            let expr: syn::Expr = input.parse()?;
            return Ok(FieldDef::Spread(Box::new(expr)));
        }
        let field_type: Ident = input.parse()?;
        let content;
        braced!(content in input);

        match field_type.to_string().as_str() {
            "text" => {
                let mut field = TextFieldDef::default();
                while !content.is_empty() {
                    let key: Ident = content.parse()?;
                    content.parse::<Token![:]>()?;
                    match key.to_string().as_str() {
                        "key" => {
                            field.key = Some(DynamicValue::parse(&content)?);
                        }
                        "text" | "label" => {
                            field.text = Some(DynamicValue::parse(&content)?);
                        }
                        "hint" => {
                            field.hint = Some(DynamicValue::parse(&content)?);
                        }
                        "required" => {
                            let r: syn::LitBool = content.parse()?;
                            field.required = Some(r.value());
                        }
                        "default" => {
                            field.default = Some(DynamicValue::parse(&content)?);
                        }
                        "format" => {
                            field.format = Some(DynamicValue::parse(&content)?);
                        }
                        other => {
                            return Err(Error::new(
                                key.span(),
                                format!("unknown text field property: {}", other),
                            ));
                        }
                    }
                    if content.peek(Token![,]) {
                        content.parse::<Token![,]>()?;
                    }
                }
                Ok(FieldDef::Text(field))
            }
            "select" => {
                let mut field = SelectFieldDef::default();
                while !content.is_empty() {
                    let key: Ident = content.parse()?;
                    content.parse::<Token![:]>()?;
                    match key.to_string().as_str() {
                        "key" => {
                            field.key = Some(DynamicValue::parse(&content)?);
                        }
                        "select" | "label" => {
                            field.select = Some(DynamicValue::parse(&content)?);
                        }
                        "hint" => {
                            field.hint = Some(DynamicValue::parse(&content)?);
                        }
                        "required" => {
                            let r: syn::LitBool = content.parse()?;
                            field.required = Some(r.value());
                        }
                        "default" => {
                            field.default = Some(DynamicValue::parse(&content)?);
                        }
                        "multiple" => {
                            let m: syn::LitBool = content.parse()?;
                            field.multiple = Some(m.value());
                        }
                        "options" => {
                            let options_content;
                            bracketed!(options_content in content);
                            while !options_content.is_empty() {
                                if options_content.peek(Token![..]) {
                                    options_content.parse::<Token![..]>()?;
                                    let expr: syn::Expr = options_content.parse()?;
                                    field
                                        .options
                                        .push(SelectOptionEntry::Spread(Box::new(expr)));
                                } else {
                                    let opt_content;
                                    braced!(opt_content in options_content);
                                    let mut label = DynamicValue::Literal(String::new());
                                    let mut value = DynamicValue::Literal(String::new());
                                    while !opt_content.is_empty() {
                                        let opt_key: Ident = opt_content.parse()?;
                                        opt_content.parse::<Token![:]>()?;
                                        match opt_key.to_string().as_str() {
                                            "label" => {
                                                label = DynamicValue::parse(&opt_content)?;
                                            }
                                            "value" => {
                                                value = DynamicValue::parse(&opt_content)?;
                                            }
                                            _ => {}
                                        }
                                        if opt_content.peek(Token![,]) {
                                            opt_content.parse::<Token![,]>()?;
                                        }
                                    }
                                    field
                                        .options
                                        .push(SelectOptionEntry::Literal { label, value });
                                }
                                if options_content.peek(Token![,]) {
                                    options_content.parse::<Token![,]>()?;
                                }
                            }
                        }
                        other => {
                            return Err(Error::new(
                                key.span(),
                                format!("unknown select field property: {}", other),
                            ));
                        }
                    }
                    if content.peek(Token![,]) {
                        content.parse::<Token![,]>()?;
                    }
                }
                Ok(FieldDef::Select(field))
            }
            other => Err(Error::new(
                field_type.span(),
                format!("unknown field type: {}. Expected 'text' or 'select'", other),
            )),
        }
    }

    fn to_tokens_inner(&self) -> TokenStream2 {
        match self {
            FieldDef::Text(f) => {
                let key = f
                    .key
                    .as_ref()
                    .map(DynamicValue::to_tokens)
                    .unwrap_or_else(|| quote! { "" });
                let text_tokens = if let Some(t) = &f.text {
                    let t_tokens = t.to_tokens();
                    quote! { .text(::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#t_tokens)) }
                } else {
                    quote! {}
                };
                let hint_tokens = if let Some(h) = &f.hint {
                    let h_tokens = h.to_tokens();
                    quote! { .hint(::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#h_tokens)) }
                } else {
                    quote! {}
                };
                let required_tokens = if let Some(r) = f.required {
                    quote! { .required(#r) }
                } else {
                    quote! {}
                };
                let default_tokens = if let Some(d) = &f.default {
                    let d_tokens = d.to_tokens();
                    quote! { .default(::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#d_tokens)) }
                } else {
                    quote! {}
                };
                let format_tokens = if let Some(fmt) = &f.format {
                    let fmt_tokens = fmt.to_tokens();
                    quote! { .format(::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#fmt_tokens)) }
                } else {
                    quote! {}
                };
                quote! {
                    ::rust_buildkite::FieldsItem::TextField(
                        ::rust_buildkite::TextField::builder()
                            .key((#key).parse::<::rust_buildkite::TextFieldKey>().expect("invalid key"))
                            #text_tokens
                            #hint_tokens
                            #required_tokens
                            #default_tokens
                            #format_tokens
                            .try_into()
                            .expect("text field construction failed")
                    )
                }
            }
            FieldDef::Select(f) => {
                let key = f
                    .key
                    .as_ref()
                    .map(DynamicValue::to_tokens)
                    .unwrap_or_else(|| quote! { "" });
                let select_tokens = if let Some(s) = &f.select {
                    let s_tokens = s.to_tokens();
                    quote! { .select(::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#s_tokens)) }
                } else {
                    quote! {}
                };
                let hint_tokens = if let Some(h) = &f.hint {
                    let h_tokens = h.to_tokens();
                    quote! { .hint(::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#h_tokens)) }
                } else {
                    quote! {}
                };
                let required_tokens = if let Some(r) = f.required {
                    quote! { .required(#r) }
                } else {
                    quote! {}
                };
                let default_tokens = if let Some(d) = &f.default {
                    let d_tokens = d.to_tokens();
                    quote! { .default(::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#d_tokens).map(::rust_buildkite::SelectFieldDefault::String)) }
                } else {
                    quote! {}
                };
                let multiple_tokens = if let Some(m) = f.multiple {
                    quote! { .multiple(#m) }
                } else {
                    quote! {}
                };
                let option_pushes: Vec<TokenStream2> = f
                    .options
                    .iter()
                    .map(|opt| match opt {
                        SelectOptionEntry::Literal { label, value } => {
                            let l_tokens = label.to_tokens();
                            let v_tokens = value.to_tokens();
                            quote! {
                                __opts.push(
                                    ::rust_buildkite::SelectFieldOption::builder()
                                        .label((#l_tokens).to_string())
                                        .value((#v_tokens).to_string())
                                        .try_into()
                                        .expect("select option construction failed")
                                );
                            }
                        }
                        SelectOptionEntry::Spread(expr) => quote! {
                            __opts.extend(
                                (#expr).into_iter().map(
                                    ::rust_buildkite::macro_support::IntoSelectFieldOption::into_select_field_option
                                )
                            );
                        },
                    })
                    .collect();
                quote! {
                    ::rust_buildkite::FieldsItem::SelectField(
                        ::rust_buildkite::SelectField::builder()
                            .key((#key).parse::<::rust_buildkite::SelectFieldKey>().expect("invalid key"))
                            #select_tokens
                            #hint_tokens
                            #required_tokens
                            #default_tokens
                            #multiple_tokens
                            .options({
                                let mut __opts: ::std::vec::Vec<::rust_buildkite::SelectFieldOption> =
                                    ::std::vec::Vec::new();
                                #(#option_pushes)*
                                __opts
                            })
                            .try_into()
                            .expect("select field construction failed")
                    )
                }
            }
            FieldDef::Spread(_) => {
                unreachable!("FieldDef::Spread is handled by FieldDef::list_tokens")
            }
        }
    }

    fn list_tokens(fields: &[FieldDef]) -> TokenStream2 {
        if fields.is_empty() {
            return quote! {};
        }
        let pushes: Vec<TokenStream2> = fields
            .iter()
            .map(|f| match f {
                FieldDef::Spread(expr) => quote! {
                    __fields.extend(#expr);
                },
                other => {
                    let item = other.to_tokens_inner();
                    quote! {
                        __fields.push(#item);
                    }
                }
            })
            .collect();
        quote! {
            .fields({
                let mut __fields: ::std::vec::Vec<::rust_buildkite::FieldsItem> =
                    ::std::vec::Vec::new();
                #(#pushes)*
                if __fields.is_empty() {
                    None
                } else {
                    Some(::rust_buildkite::Fields(__fields))
                }
            })
        }
    }
}

impl CommandStepDef {
    fn new_with_cmd(cmd_expr: CmdExpr) -> Self {
        Self {
            commands: vec![CommandValue::from_cmd(cmd_expr)],
            runtime_commands: None,
            label: None,
            key: None,
            depends_on: Vec::new(),
            explicit_empty_depends_on: false,
            env: Vec::new(),
            timeout_in_minutes: None,
            soft_fail: SoftFailDef::None,
            parallelism: None,
            artifact_paths: Vec::new(),
            agents: Vec::new(),
            branches: Vec::new(),
            if_condition: None,
            cache: None,
            retry: None,
            plugins: Vec::new(),
            extra_plugins: Vec::new(),
            no_default_plugins: false,
            preset: None,
            if_changed: None,
            notify: Vec::new(),
            matrix: None,
            concurrency: None,
            concurrency_group: None,
            skip: None,
            priority: None,
            allow_dependency_failure: false,
        }
    }

    #[cfg(feature = "bazel")]
    fn new_with_bazel(bazel_expr: BazelExpr) -> Self {
        Self {
            commands: vec![CommandValue::from_bazel(bazel_expr)],
            runtime_commands: None,
            label: None,
            key: None,
            depends_on: Vec::new(),
            explicit_empty_depends_on: false,
            env: Vec::new(),
            timeout_in_minutes: None,
            soft_fail: SoftFailDef::None,
            parallelism: None,
            artifact_paths: Vec::new(),
            agents: Vec::new(),
            branches: Vec::new(),
            if_condition: None,
            cache: None,
            retry: None,
            plugins: Vec::new(),
            extra_plugins: Vec::new(),
            no_default_plugins: false,
            preset: None,
            if_changed: None,
            notify: Vec::new(),
            matrix: None,
            concurrency: None,
            concurrency_group: None,
            skip: None,
            priority: None,
            allow_dependency_failure: false,
        }
    }

    fn new_empty() -> Self {
        Self {
            commands: Vec::new(),
            runtime_commands: None,
            label: None,
            key: None,
            depends_on: Vec::new(),
            explicit_empty_depends_on: false,
            env: Vec::new(),
            timeout_in_minutes: None,
            soft_fail: SoftFailDef::None,
            parallelism: None,
            artifact_paths: Vec::new(),
            agents: Vec::new(),
            branches: Vec::new(),
            if_condition: None,
            cache: None,
            retry: None,
            plugins: Vec::new(),
            extra_plugins: Vec::new(),
            no_default_plugins: false,
            preset: None,
            if_changed: None,
            notify: Vec::new(),
            matrix: None,
            concurrency: None,
            concurrency_group: None,
            skip: None,
            priority: None,
            allow_dependency_failure: false,
        }
    }

    fn get_command_names(&self) -> Vec<(String, proc_macro2::Span)> {
        self.commands
            .iter()
            .filter_map(|cv| {
                let name = cv.get_command_name();
                if name.is_empty() {
                    None
                } else {
                    Some((name, cv.span()))
                }
            })
            .collect()
    }

    fn command_tokens_with_bazel_config(
        &self,
        #[cfg_attr(not(feature = "bazel"), allow(unused_variables))]
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        if let Some(expr) = &self.runtime_commands {
            return quote! {
                .commands(Some(::rust_buildkite::CommandStepCommand::Array(
                    (#expr)
                        .into_iter()
                        .map(|__c| __c.to_string())
                        .collect()
                )))
            };
        }
        assert!(!self.commands.is_empty(), "commands must not be empty");

        let has_spread = self
            .commands
            .iter()
            .any(|c| matches!(&c.0, CommandSource::Spread(..)));
        if has_spread {
            let pushes: Vec<TokenStream2> = self
                .commands
                .iter()
                .enumerate()
                .map(|(_idx, cmd_value)| {
                    if let CommandSource::Spread(expr, _) = &cmd_value.0 {
                        return quote! {
                            __cmds.extend((#expr).into_iter().map(|__c| __c.to_string()));
                        };
                    }
                    #[cfg(feature = "bazel")]
                    if matches!(
                        &cmd_value.0,
                        CommandSource::Bazel(_) | CommandSource::DynamicBazel { .. }
                    ) {
                        let tok = cmd_value.to_bazel_tokens_with_validation(_idx, bazel_config);
                        return quote! { __cmds.push(#tok); };
                    }
                    let tok = cmd_value.to_shell_tokens_with_validation();
                    quote! { __cmds.push(#tok); }
                })
                .collect();
            return quote! {
                .commands(Some(::rust_buildkite::CommandStepCommand::Array({
                    let mut __cmds: ::std::vec::Vec<::std::string::String> = ::std::vec::Vec::new();
                    #(#pushes)*
                    __cmds
                })))
            };
        }

        let cmd_token_list: Vec<TokenStream2> = self
            .commands
            .iter()
            .enumerate()
            .map(|(_idx, cmd_value)| {
                #[cfg(feature = "bazel")]
                if matches!(
                    &cmd_value.0,
                    CommandSource::Bazel(_) | CommandSource::DynamicBazel { .. }
                ) {
                    return cmd_value.to_bazel_tokens_with_validation(_idx, bazel_config);
                }
                cmd_value.to_shell_tokens_with_validation()
            })
            .collect();

        if cmd_token_list.len() == 1 {
            let cmd = &cmd_token_list[0];
            quote! { .command(Some(::rust_buildkite::CommandStepCommand::String(#cmd))) }
        } else {
            quote! {
                .commands(Some(::rust_buildkite::CommandStepCommand::Array(vec![
                    #(#cmd_token_list),*
                ])))
            }
        }
    }

    fn depends_on_tokens(&self) -> TokenStream2 {
        DependsOnEntry::list_tokens(&self.depends_on, self.explicit_empty_depends_on)
    }

    fn timeout_tokens(&self) -> TokenStream2 {
        self.timeout_in_minutes
            .as_ref()
            .map(TimeoutValue::to_tokens)
            .unwrap_or_default()
    }

    fn concurrency_tokens(&self) -> TokenStream2 {
        self.concurrency
            .as_ref()
            .map(ConcurrencyValue::to_tokens)
            .unwrap_or_default()
    }

    fn plugins_tokens(
        &self,
        default_plugins: &[PluginConfigValue],
        #[cfg_attr(not(feature = "bazel"), allow(unused_variables))]
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        let items: Vec<&PluginConfigValue> = if !self.plugins.is_empty() {
            self.plugins.iter().collect()
        } else {
            default_plugins
                .iter()
                .chain(self.extra_plugins.iter())
                .collect()
        };
        if items.is_empty() {
            return quote! {};
        }
        let pushes: Vec<TokenStream2> = items
            .iter()
            .map(|p| p.to_push_tokens(default_plugins, bazel_config))
            .collect();
        quote! {
            .plugins({
                let mut __plugins_array: ::std::vec::Vec<::rust_buildkite::serde_json::Value> =
                    ::std::vec::Vec::new();
                #(#pushes)*
                if __plugins_array.is_empty() {
                    ::std::option::Option::None
                } else {
                    ::std::option::Option::Some(::rust_buildkite::Plugins::List(
                        ::rust_buildkite::PluginsList(
                            __plugins_array
                                .into_iter()
                                .map(|v| {
                                    ::rust_buildkite::serde_json::from_value(v)
                                        .expect("invalid plugin")
                                })
                                .collect(),
                        ),
                    ))
                }
            })
        }
    }

    fn if_tokens(&self) -> TokenStream2 {
        if let Some(condition) = &self.if_condition {
            let cond = condition.to_tokens();
            quote! {
                .if_(
                    ::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#cond)
                        .map(::rust_buildkite::If)
                )
            }
        } else {
            quote! {}
        }
    }

    fn concurrency_group_tokens(&self) -> TokenStream2 {
        if let Some(group) = &self.concurrency_group {
            let g = group.to_tokens();
            quote! {
                .concurrency_group(
                    ::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#g)
                )
            }
        } else {
            quote! {}
        }
    }

    fn artifact_paths_tokens(&self) -> TokenStream2 {
        ArtifactPathEntry::list_tokens(&self.artifact_paths)
    }

    fn to_tokens_inner(&self) -> TokenStream2 {
        self.to_tokens_with_default_plugins_and_bazel_config(&[], BazelCodegenConfig::DEFAULT)
    }

    /// Embeds this step as a serde_json::Value for use in another plugins' config,
    /// reusing the normal step codegen and unwrapping its step wrapper.
    fn to_embedded_json_tokens(
        &self,
        default_plugins: &[PluginConfigValue],
        #[cfg_attr(not(feature = "bazel"), allow(unused_variables))]
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        let step_tokens =
            self.to_tokens_with_default_plugins_and_bazel_config(default_plugins, bazel_config);
        quote! {
            ::rust_buildkite::serde_json::to_value(&{
                match #step_tokens {
                    ::rust_buildkite::PipelineStepsItem::CommandStep(__cs) => __cs,
                    _ => unreachable!(
                        "CommandStepDef::to_tokens_with_default_plugins_and_bazel_config always returns PipelineStepsItem::CommandStep"
                    ),
                }
            }).expect("invalid embedded command step")
        }
    }

    fn to_tokens_with_default_plugins_and_bazel_config(
        &self,
        default_plugins: &[PluginConfigValue],
        #[cfg_attr(not(feature = "bazel"), allow(unused_variables))]
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        let command_tokens = self.command_tokens_with_bazel_config(bazel_config);

        let label_tokens = if let Some(label) = &self.label {
            quote! { .label(Some(::rust_buildkite::Label(#label.to_string()))) }
        } else {
            quote! {}
        };

        let key_tokens = if let Some(key) = &self.key {
            let key_value = key.to_tokens();
            quote! { .key(Some(#key_value.try_into().expect("invalid key"))) }
        } else {
            quote! {}
        };

        let depends_on_tokens = self.depends_on_tokens();

        let timeout_tokens = self.timeout_tokens();

        let soft_fail_tokens = self.soft_fail.to_tokens();

        let parallelism_tokens = if let Some(p) = &self.parallelism {
            quote! { .parallelism(Some(#p)) }
        } else {
            quote! {}
        };

        let artifact_tokens = self.artifact_paths_tokens();

        let env_tokens = if !self.env.is_empty() {
            let env_inserts: Vec<TokenStream2> = self
                .env
                .iter()
                .map(|(k, v)| {
                    let v_tokens = v.to_tokens();
                    quote! {
                        if let Some(__v) = ::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#v_tokens) {
                            __step_env.insert(#k.to_string(), ::rust_buildkite::serde_json::Value::String(__v));
                        }
                    }
                })
                .collect();

            quote! {
                .env({
                    let mut __step_env = ::rust_buildkite::serde_json::Map::new();
                    #(#env_inserts)*
                    if __step_env.is_empty() {
                        ::std::option::Option::None
                    } else {
                        Some(::rust_buildkite::Env(__step_env))
                    }
                })
            }
        } else {
            quote! {}
        };

        let agents_tokens = if !self.agents.is_empty() {
            let agent_inserts: Vec<TokenStream2> = self
                .agents
                .iter()
                .map(|(k, v)| {
                    let v_tokens = v.to_tokens();
                    quote! {
                        if let Some(__v) = ::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#v_tokens) {
                            __step_agents.insert(#k.to_string(), ::rust_buildkite::serde_json::Value::String(__v));
                        }
                    }
                })
                .collect();

            quote! {
                .agents({
                    let mut __step_agents = ::rust_buildkite::serde_json::Map::new();
                    #(#agent_inserts)*
                    if __step_agents.is_empty() {
                        ::std::option::Option::None
                    } else {
                        Some(::rust_buildkite::Agents::Object(::rust_buildkite::AgentsObject(__step_agents)))
                    }
                })
            }
        } else {
            quote! {}
        };

        let branches_tokens = if !self.branches.is_empty() {
            let branches = &self.branches;
            quote! {
                .branches(Some(::rust_buildkite::Branches::Array(vec![
                    #(#branches.to_string()),*
                ])))
            }
        } else {
            quote! {}
        };

        let if_tokens = self.if_tokens();

        let if_changed_tokens = if_changed_tokens(&self.if_changed);
        let cache_tokens = if let Some(cache) = &self.cache {
            let cache_val = cache.to_tokens();
            quote! { .cache(Some(#cache_val)) }
        } else {
            quote! {}
        };

        let retry_tokens = if let Some(retry) = &self.retry {
            let automatic_tokens = if let Some(auto) = &retry.automatic {
                let auto_json = auto.to_json_tokens();
                quote! {
                    __retry_obj.insert("automatic".to_string(), #auto_json);
                }
            } else {
                quote! {}
            };
            let manual_tokens = if let Some(manual) = &retry.manual {
                let manual_json = manual.to_json_tokens();
                quote! {
                    __retry_obj.insert("manual".to_string(), #manual_json);
                }
            } else {
                quote! {}
            };
            quote! {
                .retry({
                    let mut __retry_obj = ::rust_buildkite::serde_json::Map::new();
                    #automatic_tokens
                    #manual_tokens
                    let __retry_value = ::rust_buildkite::serde_json::Value::Object(__retry_obj);
                    Some(::rust_buildkite::serde_json::from_value(__retry_value).expect("invalid retry config"))
                })
            }
        } else {
            quote! {}
        };

        let effective_default_plugins = if self.no_default_plugins {
            &[]
        } else {
            default_plugins
        };
        let plugins_tokens = self.plugins_tokens(effective_default_plugins, bazel_config);

        let notify_tokens = if !self.notify.is_empty() {
            let notify_values: Vec<TokenStream2> =
                self.notify.iter().map(|n| n.to_json_tokens()).collect();
            quote! {
                .notify({
                    let __notify_array = vec![#(#notify_values),*];
                    Some(::rust_buildkite::CommandStepNotify(__notify_array.into_iter().map(|v| {
                        ::rust_buildkite::serde_json::from_value(v).expect("invalid notify")
                    }).collect()))
                })
            }
        } else {
            quote! {}
        };

        let matrix_tokens = if let Some(matrix) = &self.matrix {
            let matrix_json = matrix.to_json_tokens();
            quote! {
                .matrix({
                    let __matrix_value = #matrix_json;
                    Some(::rust_buildkite::serde_json::from_value(__matrix_value).expect("invalid matrix"))
                })
            }
        } else {
            quote! {}
        };

        let concurrency_tokens = self.concurrency_tokens();

        let concurrency_group_tokens = self.concurrency_group_tokens();

        let skip_tokens = match &self.skip {
            Some(SkipValue::Bool(true)) => {
                quote! { .skip(Some(::rust_buildkite::Skip::Boolean(true))) }
            }
            Some(SkipValue::Bool(false)) => {
                quote! { .skip(Some(::rust_buildkite::Skip::Boolean(false))) }
            }
            Some(SkipValue::Reason(reason)) => {
                quote! { .skip(Some(::rust_buildkite::Skip::String(#reason.parse().expect("invalid skip reason")))) }
            }
            None => quote! {},
        };

        let priority_tokens = if let Some(p) = &self.priority {
            quote! { .priority(Some(::rust_buildkite::Priority(#p))) }
        } else {
            quote! {}
        };

        let allow_dependency_failure_tokens = if self.allow_dependency_failure {
            quote! { .allow_dependency_failure(Some(::rust_buildkite::AllowDependencyFailure(true))) }
        } else {
            quote! {}
        };

        quote! {
            ::rust_buildkite::PipelineStepsItem::CommandStep(
                ::rust_buildkite::CommandStep::builder()
                    #command_tokens
                    #label_tokens
                    #key_tokens
                    #depends_on_tokens
                    #timeout_tokens
                    #soft_fail_tokens
                    #parallelism_tokens
                    #artifact_tokens
                    #env_tokens
                    #agents_tokens
                    #branches_tokens
                    #if_tokens
                    #cache_tokens
                    #if_changed_tokens
                    #retry_tokens
                    #plugins_tokens
                    #notify_tokens
                    #matrix_tokens
                    #concurrency_tokens
                    #concurrency_group_tokens
                    #skip_tokens
                    #priority_tokens
                    #allow_dependency_failure_tokens
                    .try_into()
                    .expect("command step construction failed")
            )
        }
    }

    fn to_group_step_tokens(&self) -> TokenStream2 {
        self.to_group_step_tokens_with_default_plugins_and_bazel_config(
            &[],
            BazelCodegenConfig::DEFAULT,
        )
    }

    /// Generate tokens for GroupStepsItem::CommandStep with default plugins
    fn to_group_step_tokens_with_default_plugins_and_bazel_config(
        &self,
        default_plugins: &[PluginConfigValue],
        #[cfg_attr(not(feature = "bazel"), allow(unused_variables))]
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        let step_tokens =
            self.to_tokens_with_default_plugins_and_bazel_config(default_plugins, bazel_config);
        quote! {
            match #step_tokens {
                ::rust_buildkite::PipelineStepsItem::CommandStep(__cs) => {
                    ::rust_buildkite::GroupStepsItem::CommandStep(__cs)
                }
                _ => unreachable!(
                    "CommandStepDef::to_tokens_with_default_plugins_and_bazel_config always returns PipelineStepsItem::CommandStep"
                ),
            }
        }
    }
}

struct BlockStepDef {
    prompt: Option<DynamicValue>,
    key: Option<KeyValue>,
    depends_on: Vec<DependsOnEntry>,
    explicit_empty_depends_on: bool,
    fields: Vec<FieldDef>,
    allowed_teams: Vec<String>,
    blocked_state: Option<String>,
    branches: Vec<LitStr>,
    if_condition: Option<LitStr>,
    prompt_text: Option<DynamicValue>,
    allow_dependency_failure: bool,
}

impl BlockStepDef {
    fn new(prompt: DynamicValue) -> Self {
        Self {
            prompt: Some(prompt),
            key: None,
            depends_on: Vec::new(),
            explicit_empty_depends_on: false,
            fields: Vec::new(),
            allowed_teams: Vec::new(),
            blocked_state: None,
            branches: Vec::new(),
            if_condition: None,
            prompt_text: None,
            allow_dependency_failure: false,
        }
    }

    fn new_empty() -> Self {
        Self {
            prompt: None,
            key: None,
            depends_on: Vec::new(),
            explicit_empty_depends_on: false,
            fields: Vec::new(),
            allowed_teams: Vec::new(),
            blocked_state: None,
            branches: Vec::new(),
            if_condition: None,
            prompt_text: None,
            allow_dependency_failure: false,
        }
    }

    fn build_step_tokens(&self) -> TokenStream2 {
        let prompt = self
            .prompt
            .as_ref()
            .expect("block prompt must be set")
            .to_tokens();

        let key_tokens = if let Some(key) = &self.key {
            let key_value = key.to_tokens();
            quote! { .key(Some(#key_value.try_into().expect("invalid key"))) }
        } else {
            quote! {}
        };

        let depends_on_tokens =
            DependsOnEntry::list_tokens(&self.depends_on, self.explicit_empty_depends_on);

        let fields_tokens = FieldDef::list_tokens(&self.fields);

        let allowed_teams_tokens = if !self.allowed_teams.is_empty() {
            let teams = &self.allowed_teams;
            quote! {
                .allowed_teams(Some(::rust_buildkite::AllowedTeams::Array(vec![
                    #(#teams.to_string()),*
                ])))
            }
        } else {
            quote! {}
        };

        let blocked_state_tokens = if let Some(state) = &self.blocked_state {
            quote! {
                .blocked_state(match #state {
                    "passed" => ::rust_buildkite::BlockStepBlockedState::Passed,
                    "failed" => ::rust_buildkite::BlockStepBlockedState::Failed,
                    "running" => ::rust_buildkite::BlockStepBlockedState::Running,
                    _ => ::rust_buildkite::BlockStepBlockedState::Passed,
                })
            }
        } else {
            quote! {}
        };

        let branches_tokens = if !self.branches.is_empty() {
            let branches = &self.branches;
            quote! {
                .branches(Some(::rust_buildkite::Branches::Array(vec![
                    #(#branches.to_string()),*
                ])))
            }
        } else {
            quote! {}
        };

        let if_tokens = if let Some(condition) = &self.if_condition {
            quote! { .if_(Some(::rust_buildkite::If(#condition.to_string()))) }
        } else {
            quote! {}
        };

        let prompt_tokens = if let Some(p) = &self.prompt_text {
            let p_tokens = p.to_tokens();
            quote! { .prompt(::rust_buildkite::macro_support::IntoOptionalString::into_optional_string(#p_tokens).map(::rust_buildkite::Prompt)) }
        } else {
            quote! {}
        };

        let allow_dependency_failure_tokens = if self.allow_dependency_failure {
            quote! { .allow_dependency_failure(Some(::rust_buildkite::AllowDependencyFailure(true))) }
        } else {
            quote! {}
        };

        quote! {
            ::rust_buildkite::BlockStep::builder()
                .block(Some((#prompt).to_string()))
                #key_tokens
                #depends_on_tokens
                #fields_tokens
                #allowed_teams_tokens
                #blocked_state_tokens
                #branches_tokens
                #if_tokens
                #prompt_tokens
                #allow_dependency_failure_tokens
                .try_into()
                .expect("block step construction failed")
        }
    }

    fn to_tokens_inner(&self) -> TokenStream2 {
        let step = self.build_step_tokens();
        quote! {
            ::rust_buildkite::PipelineStepsItem::BlockStep(#step)
        }
    }

    fn to_group_step_tokens(&self) -> TokenStream2 {
        let step = self.build_step_tokens();
        quote! {
            ::rust_buildkite::GroupStepsItem::BlockStep(#step)
        }
    }
}

struct InputStepDef {
    prompt: Option<LitStr>,
    key: Option<KeyValue>,
    depends_on: Vec<(String, proc_macro2::Span)>,
    fields: Vec<FieldDef>,
    allowed_teams: Vec<String>,
    blocked_state: Option<String>,
    branches: Vec<LitStr>,
    if_condition: Option<LitStr>,
    prompt_text: Option<LitStr>,
    allow_dependency_failure: bool,
}

impl InputStepDef {
    fn new(prompt: LitStr) -> Self {
        Self {
            prompt: Some(prompt),
            key: None,
            depends_on: Vec::new(),
            fields: Vec::new(),
            allowed_teams: Vec::new(),
            blocked_state: None,
            branches: Vec::new(),
            if_condition: None,
            prompt_text: None,
            allow_dependency_failure: false,
        }
    }

    fn new_empty() -> Self {
        Self {
            prompt: None,
            key: None,
            depends_on: Vec::new(),
            fields: Vec::new(),
            allowed_teams: Vec::new(),
            blocked_state: None,
            branches: Vec::new(),
            if_condition: None,
            prompt_text: None,
            allow_dependency_failure: false,
        }
    }

    fn to_tokens_inner(&self) -> TokenStream2 {
        let prompt = self.prompt.as_ref().expect("input prompt must be set");

        let key_tokens = if let Some(key) = &self.key {
            let key_value = key.to_tokens();
            quote! { .key(Some(#key_value.try_into().expect("invalid key"))) }
        } else {
            quote! {}
        };

        let depends_on_tokens = if !self.depends_on.is_empty() {
            let deps: Vec<_> = self.depends_on.iter().map(|(d, _)| d).collect();
            quote! {
                .depends_on(Some(::rust_buildkite::DependsOn::DependsOnList(
                    ::rust_buildkite::DependsOnList(vec![
                        #(::rust_buildkite::DependsOnListItem::String(#deps.to_string())),*
                    ])
                )))
            }
        } else {
            quote! {}
        };

        let fields_tokens = FieldDef::list_tokens(&self.fields);

        let allowed_teams_tokens = if !self.allowed_teams.is_empty() {
            let teams = &self.allowed_teams;
            quote! {
                .allowed_teams(Some(::rust_buildkite::AllowedTeams::Array(vec![
                    #(#teams.to_string()),*
                ])))
            }
        } else {
            quote! {}
        };

        let blocked_state_tokens = if let Some(state) = &self.blocked_state {
            quote! {
                .blocked_state(match #state {
                    "passed" => ::rust_buildkite::InputStepBlockedState::Passed,
                    "failed" => ::rust_buildkite::InputStepBlockedState::Failed,
                    "running" => ::rust_buildkite::InputStepBlockedState::Running,
                    _ => ::rust_buildkite::InputStepBlockedState::Passed,
                })
            }
        } else {
            quote! {}
        };

        let branches_tokens = if !self.branches.is_empty() {
            let branches = &self.branches;
            quote! {
                .branches(Some(::rust_buildkite::Branches::Array(vec![
                    #(#branches.to_string()),*
                ])))
            }
        } else {
            quote! {}
        };

        let if_tokens = if let Some(condition) = &self.if_condition {
            quote! { .if_(Some(::rust_buildkite::If(#condition.to_string()))) }
        } else {
            quote! {}
        };

        let prompt_tokens = if let Some(p) = &self.prompt_text {
            quote! { .prompt(Some(::rust_buildkite::Prompt(#p.to_string()))) }
        } else {
            quote! {}
        };

        let allow_dependency_failure_tokens = if self.allow_dependency_failure {
            quote! { .allow_dependency_failure(Some(::rust_buildkite::AllowDependencyFailure(true))) }
        } else {
            quote! {}
        };

        quote! {
            ::rust_buildkite::PipelineStepsItem::InputStep(
                ::rust_buildkite::InputStep::builder()
                    .input(Some(#prompt.to_string()))
                    #key_tokens
                    #depends_on_tokens
                    #fields_tokens
                    #allowed_teams_tokens
                    #blocked_state_tokens
                    #branches_tokens
                    #if_tokens
                    #prompt_tokens
                    #allow_dependency_failure_tokens
                    .try_into()
                    .expect("input step construction failed")
            )
        }
    }

    fn to_group_step_tokens(&self) -> TokenStream2 {
        let prompt = self.prompt.as_ref().expect("input prompt must be set");

        let key_tokens = if let Some(key) = &self.key {
            let key_value = key.to_tokens();
            quote! { .key(Some(#key_value.try_into().expect("invalid key"))) }
        } else {
            quote! {}
        };

        let depends_on_tokens = if !self.depends_on.is_empty() {
            let deps: Vec<_> = self.depends_on.iter().map(|(d, _)| d).collect();
            quote! {
                .depends_on(Some(::rust_buildkite::DependsOn::DependsOnList(
                    ::rust_buildkite::DependsOnList(vec![
                        #(::rust_buildkite::DependsOnListItem::String(#deps.to_string())),*
                    ])
                )))
            }
        } else {
            quote! {}
        };

        let fields_tokens = FieldDef::list_tokens(&self.fields);

        let allowed_teams_tokens = if !self.allowed_teams.is_empty() {
            let teams = &self.allowed_teams;
            quote! {
                .allowed_teams(Some(::rust_buildkite::AllowedTeams::Array(vec![
                    #(#teams.to_string()),*
                ])))
            }
        } else {
            quote! {}
        };

        let blocked_state_tokens = if let Some(state) = &self.blocked_state {
            quote! {
                .blocked_state(match #state {
                    "passed" => ::rust_buildkite::InputStepBlockedState::Passed,
                    "failed" => ::rust_buildkite::InputStepBlockedState::Failed,
                    "running" => ::rust_buildkite::InputStepBlockedState::Running,
                    _ => ::rust_buildkite::InputStepBlockedState::Passed,
                })
            }
        } else {
            quote! {}
        };

        let branches_tokens = if !self.branches.is_empty() {
            let branches = &self.branches;
            quote! {
                .branches(Some(::rust_buildkite::Branches::Array(vec![
                    #(#branches.to_string()),*
                ])))
            }
        } else {
            quote! {}
        };

        let if_tokens = if let Some(condition) = &self.if_condition {
            quote! { .if_(Some(::rust_buildkite::If(#condition.to_string()))) }
        } else {
            quote! {}
        };

        let prompt_tokens = if let Some(p) = &self.prompt_text {
            quote! { .prompt(Some(::rust_buildkite::Prompt(#p.to_string()))) }
        } else {
            quote! {}
        };

        let allow_dependency_failure_tokens = if self.allow_dependency_failure {
            quote! { .allow_dependency_failure(Some(::rust_buildkite::AllowDependencyFailure(true))) }
        } else {
            quote! {}
        };

        quote! {
            ::rust_buildkite::GroupStepsItem::InputStep(
                ::rust_buildkite::InputStep::builder()
                    .input(Some(#prompt.to_string()))
                    #key_tokens
                    #depends_on_tokens
                    #fields_tokens
                    #allowed_teams_tokens
                    #blocked_state_tokens
                    #branches_tokens
                    #if_tokens
                    #prompt_tokens
                    #allow_dependency_failure_tokens
                    .try_into()
                    .expect("input step construction failed")
            )
        }
    }
}

struct TriggerStepDef {
    pipeline: Option<LitStr>,
    label: Option<syn::Expr>,
    key: Option<KeyValue>,
    depends_on: Vec<(String, proc_macro2::Span)>,
    async_trigger: bool,
    build: Option<TriggerBuildConfig>,
    branches: Vec<LitStr>,
    if_condition: Option<LitStr>,
    skip: Option<SkipValue>,
    soft_fail: bool,
    allow_dependency_failure: bool,
}

/// Build configuration for trigger step
#[derive(Clone, Default)]
struct TriggerBuildConfig {
    branch: Option<String>,
    commit: Option<String>,
    message: Option<String>,
    env: Vec<(String, String)>,
    meta_data: Vec<(String, String)>,
}

impl TriggerStepDef {
    fn new(pipeline: LitStr) -> Self {
        Self {
            pipeline: Some(pipeline),
            label: None,
            key: None,
            depends_on: Vec::new(),
            async_trigger: false,
            build: None,
            branches: Vec::new(),
            if_condition: None,
            skip: None,
            soft_fail: false,
            allow_dependency_failure: false,
        }
    }

    fn new_empty() -> Self {
        Self {
            pipeline: None,
            label: None,
            key: None,
            depends_on: Vec::new(),
            async_trigger: false,
            build: None,
            branches: Vec::new(),
            if_condition: None,
            skip: None,
            soft_fail: false,
            allow_dependency_failure: false,
        }
    }

    fn to_tokens_inner(&self) -> TokenStream2 {
        let pipeline = self
            .pipeline
            .as_ref()
            .expect("trigger pipeline must be set");

        let label_tokens = if let Some(label) = &self.label {
            quote! { .label(Some(::rust_buildkite::Label(#label.to_string()))) }
        } else {
            quote! {}
        };

        let key_tokens = if let Some(key) = &self.key {
            let key_value = key.to_tokens();
            quote! { .key(Some(#key_value.try_into().expect("invalid key"))) }
        } else {
            quote! {}
        };

        let depends_on_tokens = if !self.depends_on.is_empty() {
            let deps: Vec<_> = self.depends_on.iter().map(|(d, _)| d).collect();
            quote! {
                .depends_on(Some(::rust_buildkite::DependsOn::DependsOnList(
                    ::rust_buildkite::DependsOnList(vec![
                        #(::rust_buildkite::DependsOnListItem::String(#deps.to_string())),*
                    ])
                )))
            }
        } else {
            quote! {}
        };

        let async_tokens = if self.async_trigger {
            quote! { .async_(true) }
        } else {
            quote! {}
        };

        let build_tokens = if let Some(build) = &self.build {
            let branch_tokens = if let Some(b) = &build.branch {
                quote! { .branch(#b.to_string()) }
            } else {
                quote! {}
            };
            let commit_tokens = if let Some(c) = &build.commit {
                quote! { .commit(#c.to_string()) }
            } else {
                quote! {}
            };
            let message_tokens = if let Some(m) = &build.message {
                quote! { .message(#m.to_string()) }
            } else {
                quote! {}
            };
            let env_tokens = if !build.env.is_empty() {
                let env_inserts: Vec<TokenStream2> = build.env.iter().map(|(k, v)| {
                    quote! { __build_env.insert(#k.to_string(), ::rust_buildkite::serde_json::Value::String(#v.to_string())); }
                }).collect();
                quote! {
                    .env({
                        let mut __build_env = ::rust_buildkite::serde_json::Map::new();
                        #(#env_inserts)*
                        Some(::rust_buildkite::Env(__build_env))
                    })
                }
            } else {
                quote! {}
            };
            let meta_data_tokens = if !build.meta_data.is_empty() {
                let md_inserts: Vec<TokenStream2> = build.meta_data.iter().map(|(k, v)| {
                    quote! { __build_meta.insert(#k.to_string(), ::rust_buildkite::serde_json::Value::String(#v.to_string())); }
                }).collect();
                quote! {
                    .meta_data({
                        let mut __build_meta = ::rust_buildkite::serde_json::Map::new();
                        #(#md_inserts)*
                        __build_meta
                    })
                }
            } else {
                quote! {}
            };
            quote! {
                .build(Some(
                    ::rust_buildkite::TriggerStepBuild::builder()
                        #branch_tokens
                        #commit_tokens
                        #message_tokens
                        #env_tokens
                        #meta_data_tokens
                        .try_into()
                        .expect("build config construction failed")
                ))
            }
        } else {
            quote! {}
        };

        let branches_tokens = if !self.branches.is_empty() {
            let branches = &self.branches;
            quote! {
                .branches(Some(::rust_buildkite::Branches::Array(vec![
                    #(#branches.to_string()),*
                ])))
            }
        } else {
            quote! {}
        };

        let if_tokens = if let Some(condition) = &self.if_condition {
            quote! { .if_(Some(::rust_buildkite::If(#condition.to_string()))) }
        } else {
            quote! {}
        };

        let skip_tokens = match &self.skip {
            Some(SkipValue::Bool(true)) => {
                quote! { .skip(Some(::rust_buildkite::Skip::Boolean(true))) }
            }
            Some(SkipValue::Bool(false)) => {
                quote! { .skip(Some(::rust_buildkite::Skip::Boolean(false))) }
            }
            Some(SkipValue::Reason(reason)) => {
                quote! { .skip(Some(::rust_buildkite::Skip::String(#reason.parse().expect("invalid skip reason")))) }
            }
            None => quote! {},
        };

        let soft_fail_tokens = if self.soft_fail {
            quote! { .soft_fail(Some(::rust_buildkite::SoftFail::Boolean(true))) }
        } else {
            quote! {}
        };

        let allow_dependency_failure_tokens = if self.allow_dependency_failure {
            quote! { .allow_dependency_failure(Some(::rust_buildkite::AllowDependencyFailure(true))) }
        } else {
            quote! {}
        };

        quote! {
            ::rust_buildkite::PipelineStepsItem::TriggerStep(
                ::rust_buildkite::TriggerStep::builder()
                    .trigger(#pipeline.to_string())
                    #label_tokens
                    #key_tokens
                    #depends_on_tokens
                    #async_tokens
                    #build_tokens
                    #branches_tokens
                    #if_tokens
                    #skip_tokens
                    #soft_fail_tokens
                    #allow_dependency_failure_tokens
                    .try_into()
                    .expect("trigger step construction failed")
            )
        }
    }

    fn to_group_step_tokens(&self) -> TokenStream2 {
        let pipeline = self
            .pipeline
            .as_ref()
            .expect("trigger pipeline must be set");

        let label_tokens = if let Some(label) = &self.label {
            quote! { .label(Some(::rust_buildkite::Label(#label.to_string()))) }
        } else {
            quote! {}
        };

        let key_tokens = if let Some(key) = &self.key {
            let key_value = key.to_tokens();
            quote! { .key(Some(#key_value.try_into().expect("invalid key"))) }
        } else {
            quote! {}
        };

        let depends_on_tokens = if !self.depends_on.is_empty() {
            let deps: Vec<_> = self.depends_on.iter().map(|(d, _)| d).collect();
            quote! {
                .depends_on(Some(::rust_buildkite::DependsOn::DependsOnList(
                    ::rust_buildkite::DependsOnList(vec![
                        #(::rust_buildkite::DependsOnListItem::String(#deps.to_string())),*
                    ])
                )))
            }
        } else {
            quote! {}
        };

        let async_tokens = if self.async_trigger {
            quote! { .async_(Some(true)) }
        } else {
            quote! {}
        };

        let build_tokens = if let Some(build) = &self.build {
            let branch_tokens = if let Some(b) = &build.branch {
                quote! { .branch(#b.to_string()) }
            } else {
                quote! {}
            };
            let commit_tokens = if let Some(c) = &build.commit {
                quote! { .commit(#c.to_string()) }
            } else {
                quote! {}
            };
            let message_tokens = if let Some(m) = &build.message {
                quote! { .message(#m.to_string()) }
            } else {
                quote! {}
            };
            let env_tokens = if !build.env.is_empty() {
                let env_inserts: Vec<TokenStream2> = build.env.iter().map(|(k, v)| {
                    quote! { __build_env.insert(#k.to_string(), ::rust_buildkite::serde_json::Value::String(#v.to_string())); }
                }).collect();
                quote! {
                    .env({
                        let mut __build_env = ::rust_buildkite::serde_json::Map::new();
                        #(#env_inserts)*
                        Some(::rust_buildkite::Env(__build_env))
                    })
                }
            } else {
                quote! {}
            };
            let meta_data_tokens = if !build.meta_data.is_empty() {
                let md_inserts: Vec<TokenStream2> = build.meta_data.iter().map(|(k, v)| {
                    quote! { __build_meta.insert(#k.to_string(), ::rust_buildkite::serde_json::Value::String(#v.to_string())); }
                }).collect();
                quote! {
                    .meta_data({
                        let mut __build_meta = ::rust_buildkite::serde_json::Map::new();
                        #(#md_inserts)*
                        __build_meta
                    })
                }
            } else {
                quote! {}
            };
            quote! {
                .build(Some(
                    ::rust_buildkite::TriggerStepBuild::builder()
                        #branch_tokens
                        #commit_tokens
                        #message_tokens
                        #env_tokens
                        #meta_data_tokens
                        .try_into()
                        .expect("build config construction failed")
                ))
            }
        } else {
            quote! {}
        };

        let branches_tokens = if !self.branches.is_empty() {
            let branches = &self.branches;
            quote! {
                .branches(Some(::rust_buildkite::Branches::Array(vec![
                    #(#branches.to_string()),*
                ])))
            }
        } else {
            quote! {}
        };

        let if_tokens = if let Some(condition) = &self.if_condition {
            quote! { .if_(Some(::rust_buildkite::If(#condition.to_string()))) }
        } else {
            quote! {}
        };

        let skip_tokens = match &self.skip {
            Some(SkipValue::Bool(true)) => {
                quote! { .skip(Some(::rust_buildkite::Skip::Boolean(true))) }
            }
            Some(SkipValue::Bool(false)) => {
                quote! { .skip(Some(::rust_buildkite::Skip::Boolean(false))) }
            }
            Some(SkipValue::Reason(reason)) => {
                quote! { .skip(Some(::rust_buildkite::Skip::String(#reason.parse().expect("invalid skip reason")))) }
            }
            None => quote! {},
        };

        let soft_fail_tokens = if self.soft_fail {
            quote! { .soft_fail(Some(::rust_buildkite::SoftFail::Boolean(true))) }
        } else {
            quote! {}
        };

        let allow_dependency_failure_tokens = if self.allow_dependency_failure {
            quote! { .allow_dependency_failure(Some(::rust_buildkite::AllowDependencyFailure(true))) }
        } else {
            quote! {}
        };

        quote! {
            ::rust_buildkite::GroupStepsItem::TriggerStep(
                ::rust_buildkite::TriggerStep::builder()
                    .trigger(#pipeline.to_string())
                    #label_tokens
                    #key_tokens
                    #depends_on_tokens
                    #async_tokens
                    #build_tokens
                    #branches_tokens
                    #if_tokens
                    #skip_tokens
                    #soft_fail_tokens
                    #allow_dependency_failure_tokens
                    .try_into()
                    .expect("trigger step construction failed")
            )
        }
    }
}

struct GroupStepDef {
    label: Option<syn::Expr>,
    key: Option<KeyValue>,
    depends_on: Vec<DependsOnEntry>,
    steps: Vec<StepDef>,
    if_condition: Option<LitStr>,
    skip: Option<SkipValue>,
    notify: Vec<NestedValue>,
    allow_dependency_failure: bool,
}

impl GroupStepDef {
    fn new(label: syn::Expr) -> Self {
        Self {
            label: Some(label),
            key: None,
            depends_on: Vec::new(),
            steps: Vec::new(),
            if_condition: None,
            skip: None,
            notify: Vec::new(),
            allow_dependency_failure: false,
        }
    }

    fn new_empty() -> Self {
        Self {
            label: None,
            key: None,
            depends_on: Vec::new(),
            steps: Vec::new(),
            if_condition: None,
            skip: None,
            notify: Vec::new(),
            allow_dependency_failure: false,
        }
    }

    fn to_tokens_inner(&self) -> TokenStream2 {
        let label = self.label.as_ref().expect("group label must be set");

        let key_tokens = if let Some(key) = &self.key {
            let key_value = key.to_tokens();
            quote! { .key(Some(#key_value.try_into().expect("invalid key"))) }
        } else {
            quote! {}
        };

        let depends_on_tokens = DependsOnEntry::list_tokens(&self.depends_on, false);

        let nested_steps: Vec<TokenStream2> = self
            .steps
            .iter()
            .map(|s| {
                s.to_group_push_tokens_with_default_plugins_and_bazel_config(
                    &[],
                    BazelCodegenConfig::DEFAULT,
                )
            })
            .collect();
        let steps_tokens = quote! {
            .steps(::rust_buildkite::GroupSteps({
                let mut __steps = ::std::vec::Vec::new();
                #(#nested_steps)*
                __steps
            }))
        };

        let if_tokens = if let Some(condition) = &self.if_condition {
            quote! { .if_(Some(::rust_buildkite::If(#condition.to_string()))) }
        } else {
            quote! {}
        };

        let skip_tokens = match &self.skip {
            Some(SkipValue::Bool(true)) => {
                quote! { .skip(Some(::rust_buildkite::Skip::Boolean(true))) }
            }
            Some(SkipValue::Bool(false)) => {
                quote! { .skip(Some(::rust_buildkite::Skip::Boolean(false))) }
            }
            Some(SkipValue::Reason(reason)) => {
                quote! { .skip(Some(::rust_buildkite::Skip::String(#reason.parse().expect("invalid skip reason")))) }
            }
            None => quote! {},
        };

        let notify_tokens = if !self.notify.is_empty() {
            let notify_values: Vec<TokenStream2> =
                self.notify.iter().map(|n| n.to_json_tokens()).collect();
            quote! {
                .notify({
                    let __notify_array = vec![#(#notify_values),*];
                    Some(::rust_buildkite::BuildNotify(__notify_array.into_iter().map(|v| {
                        ::rust_buildkite::serde_json::from_value(v).expect("invalid notify")
                    }).collect()))
                })
            }
        } else {
            quote! {}
        };

        let allow_dependency_failure_tokens = if self.allow_dependency_failure {
            quote! { .allow_dependency_failure(Some(::rust_buildkite::AllowDependencyFailure(true))) }
        } else {
            quote! {}
        };

        quote! {
            ::rust_buildkite::PipelineStepsItem::GroupStep(
                ::rust_buildkite::GroupStep::builder()
                    .group(Some(#label.to_string()))
                    #key_tokens
                    #depends_on_tokens
                    #steps_tokens
                    #if_tokens
                    #skip_tokens
                    #notify_tokens
                    #allow_dependency_failure_tokens
                    .try_into()
                    .expect("group step construction failed")
            )
        }
    }

    /// Generate tokens with default plugins applied to nested steps
    fn to_tokens_with_default_plugins_and_bazel_config(
        &self,
        default_plugins: &[PluginConfigValue],
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        let label = self.label.as_ref().expect("group label must be set");

        let key_tokens = if let Some(key) = &self.key {
            let key_value = key.to_tokens();
            quote! { .key(Some(#key_value.try_into().expect("invalid key"))) }
        } else {
            quote! {}
        };

        let depends_on_tokens = DependsOnEntry::list_tokens(&self.depends_on, false);

        let nested_steps: Vec<TokenStream2> = self
            .steps
            .iter()
            .map(|s| {
                s.to_group_push_tokens_with_default_plugins_and_bazel_config(
                    default_plugins,
                    bazel_config,
                )
            })
            .collect();
        let steps_tokens = quote! {
            .steps(::rust_buildkite::GroupSteps({
                let mut __steps = ::std::vec::Vec::new();
                #(#nested_steps)*
                __steps
            }))
        };

        let if_tokens = if let Some(condition) = &self.if_condition {
            quote! { .if_(Some(::rust_buildkite::If(#condition.to_string()))) }
        } else {
            quote! {}
        };

        let skip_tokens = match &self.skip {
            Some(SkipValue::Bool(true)) => {
                quote! { .skip(Some(::rust_buildkite::Skip::Boolean(true))) }
            }
            Some(SkipValue::Bool(false)) => {
                quote! { .skip(Some(::rust_buildkite::Skip::Boolean(false))) }
            }
            Some(SkipValue::Reason(reason)) => {
                quote! { .skip(Some(::rust_buildkite::Skip::String(#reason.parse().expect("invalid skip reason")))) }
            }
            None => quote! {},
        };

        let notify_tokens = if !self.notify.is_empty() {
            let notify_values: Vec<TokenStream2> =
                self.notify.iter().map(|n| n.to_json_tokens()).collect();
            quote! {
                .notify({
                    let __notify_array = vec![#(#notify_values),*];
                    Some(::rust_buildkite::BuildNotify(__notify_array.into_iter().map(|v| {
                        ::rust_buildkite::serde_json::from_value(v).expect("invalid notify")
                    }).collect()))
                })
            }
        } else {
            quote! {}
        };

        let allow_dependency_failure_tokens = if self.allow_dependency_failure {
            quote! { .allow_dependency_failure(Some(::rust_buildkite::AllowDependencyFailure(true))) }
        } else {
            quote! {}
        };

        quote! {
            ::rust_buildkite::PipelineStepsItem::GroupStep(
                ::rust_buildkite::GroupStep::builder()
                    .group(Some(#label.to_string()))
                    #key_tokens
                    #depends_on_tokens
                    #steps_tokens
                    #if_tokens
                    #skip_tokens
                    #notify_tokens
                    #allow_dependency_failure_tokens
                    .try_into()
                    .expect("group step construction failed")
            )
        }
    }
}

/// Command-scoped environment specification for `cmd!(..., env: ...)` and `bazel!(..., env: ...)`.
#[derive(Clone)]
enum CmdEnvSpec {
    /// Named `CmdEnv` expression, e.g. `env: DEV_CI_S3`.
    Expr(syn::Expr),
    /// Inline `{ unset: [...], set: { KEY: "val", ... } }`.
    Inline {
        unset: Vec<LitStr>,
        set: Vec<(String, DynamicValue)>,
    },
}

impl CmdEnvSpec {
    fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(syn::token::Brace) {
            let content;
            braced!(content in input);
            let mut unset = Vec::new();
            let mut set = Vec::new();
            while !content.is_empty() {
                let key: Ident = content.parse()?;
                content.parse::<Token![:]>()?;
                match key.to_string().as_str() {
                    "unset" => {
                        let list;
                        bracketed!(list in content);
                        while !list.is_empty() {
                            let var: LitStr = list.parse()?;
                            unset.push(var);
                            if list.peek(Token![,]) {
                                list.parse::<Token![,]>()?;
                            }
                        }
                    }
                    "set" => {
                        let map;
                        braced!(map in content);
                        while !map.is_empty() {
                            let var: Ident = map.parse()?;
                            map.parse::<Token![:]>()?;
                            let val = DynamicValue::parse(&map)?;
                            set.push((var.to_string(), val));
                            if map.peek(Token![,]) {
                                map.parse::<Token![,]>()?;
                            }
                        }
                    }
                    other => {
                        return Err(Error::new(
                            key.span(),
                            format!(
                                "unknown field `{other}` in `env: {{ ... }}`; expected `unset` or `set`"
                            ),
                        ));
                    }
                }
                if content.peek(Token![,]) {
                    content.parse::<Token![,]>()?;
                }
            }
            Ok(Self::Inline { unset, set })
        } else {
            Ok(Self::Expr(input.parse()?))
        }
    }

    fn defined_var_names(&self) -> Vec<&str> {
        match self {
            Self::Expr(_) => Vec::new(),
            Self::Inline { set, .. } => set.iter().map(|(k, _)| k.as_str()).collect(),
        }
    }

    fn wrap_tokens(&self, base_cmd: TokenStream2, is_bazel: bool) -> TokenStream2 {
        let method = if is_bazel {
            quote! { wrap_bazel_command }
        } else {
            quote! { wrap_command }
        };
        match self {
            Self::Expr(expr) => quote! {
                ::rust_buildkite::CmdEnv::#method(&(#expr), &(#base_cmd))
            },
            Self::Inline { unset, set } => {
                let mut bindings = Vec::with_capacity(set.len());
                let mut pairs = Vec::with_capacity(set.len());
                for (i, (k, v)) in set.iter().enumerate() {
                    let var = syn::Ident::new(
                        &format!("__cmd_env_v_{i}"),
                        proc_macro2::Span::call_site(),
                    );
                    let val_tokens = v.to_tokens();
                    bindings.push(quote! { let #var: String = (#val_tokens).to_string(); });
                    pairs.push(quote! { (#k, #var.as_str()) });
                }
                quote! {
                    {
                        #(#bindings)*
                        let __cmd_env = ::rust_buildkite::CmdEnv {
                            unset: &[#(#unset),*],
                            set: &[#(#pairs),*],
                        };
                        __cmd_env.#method(&(#base_cmd))
                    }
                }
            }
        }
    }
}

struct CmdMacroInput {
    command: LitStr,
    env: Option<CmdEnvSpec>,
}

impl Parse for CmdMacroInput {
    fn parse(input: ParseStream) -> Result<Self> {
        let command: LitStr = input.parse().map_err(|_| {
            Error::new(
                input.span(),
                "cmd! requires a string literal, e.g., cmd!(\"npm install\")",
            )
        })?;
        let mut env = None;
        while input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }
            let key: Ident = input.parse()?;
            input.parse::<Token![:]>()?;
            match key.to_string().as_str() {
                "env" => {
                    env = Some(CmdEnvSpec::parse(input)?);
                }
                other => {
                    return Err(Error::new(
                        key.span(),
                        format!("unknown option `{other}` in `cmd!`; expected `env`"),
                    ));
                }
            }
        }
        Ok(Self { command, env })
    }
}

/// Represents a parsed command from a string literal.
/// Uses bashrs for proper shell parsing and validation.
#[derive(Clone)]
struct CmdExpr {
    /// The command string
    command: String,
    /// The first command name (for allowlist validation)
    command_name: String,
    /// Variables that bashrs flagged as undefined (SC2154)
    /// These need to be validated against pipeline env/expect_env
    undefined_vars: Vec<String>,
    /// Span for error reporting
    span: proc_macro2::Span,
    /// Optional command-scoped environment (`env: ...`).
    env: Option<CmdEnvSpec>,
}

impl CmdExpr {
    /// Parse a command from a string literal and validate with bashrs.
    /// Path existence is validated separately at pipeline level with expect_paths context.
    fn from_lit_str(lit: &LitStr) -> Result<Self> {
        let command = lit.value();
        let span = lit.span();

        let undefined_vars = match Self::validate_with_bashrs(&command) {
            Ok(vars) => vars,
            Err(e) => return Err(Error::new(span, e)),
        };

        let command_name = Self::extract_command_name(&command);

        Ok(CmdExpr {
            command,
            command_name,
            undefined_vars,
            span,
            env: None,
        })
    }

    fn with_env(mut self, env: Option<CmdEnvSpec>) -> Self {
        if let Some(ref spec) = env {
            let defined = spec.defined_var_names();
            if !defined.is_empty() {
                self.undefined_vars
                    .retain(|v| !defined.contains(&v.as_str()));
            }
        }
        self.env = env;
        self
    }

    /// Unescape Buildkite deferred-interpolation sequences (`$$VAR`, `$${VAR}`, `$$(...)`)
    /// into standard bash `$VAR` / `${VAR}` / `$(...)` before linting with bashrs.
    /// The emitted command string is left untouched so Buildkite receives `$$`, and
    /// variable names that appeared *only* in deferred `$$` form are returned so they
    /// are not validated as generator-host environment variables.
    fn unescape_buildkite_vars(command: &str) -> (String, HashSet<String>) {
        let mut out = String::with_capacity(command.len());
        let mut deferred_vars = HashSet::new();
        let mut immediate_vars = HashSet::new();
        let mut rest = command;
        let read_var_name = |s: &str| -> Option<String> {
            let s = s.strip_prefix('{').unwrap_or(s);
            let name: String = s
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if name.is_empty() || name.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                None
            } else {
                Some(name)
            }
        };
        while let Some(ch) = rest.chars().next() {
            if ch == '$'
                && let Some(after_two) = rest.strip_prefix("$$")
                && let Some(next) = after_two.chars().next()
                && (next.is_ascii_alphabetic() || matches!(next, '_' | '{' | '('))
            {
                if next != '('
                    && let Some(name) = read_var_name(after_two)
                {
                    deferred_vars.insert(name);
                }
                out.push('$');
                rest = after_two;
            } else if ch == '$'
                && let Some(after_one) = rest.strip_prefix('$')
                && let Some(next) = after_one.chars().next()
                && (next.is_ascii_alphabetic() || matches!(next, '_' | '{'))
            {
                if let Some(name) = read_var_name(after_one) {
                    immediate_vars.insert(name);
                }
                out.push('$');
                rest = after_one;
            } else {
                out.push(ch);
                rest = rest.strip_prefix(ch).unwrap_or("");
            }
        }
        for var in &immediate_vars {
            deferred_vars.remove(var);
        }
        (out, deferred_vars)
    }

    /// Validate the command string using bashrs linter.
    /// Returns Ok with list of undefined vars (SC2154), or Err for other issues.
    /// Undefined vars are passed to pipeline-level validation against env/expect_env.
    fn validate_with_bashrs(command: &str) -> std::result::Result<Vec<String>, String> {
        use bashrs::linter::{Severity, lint_shell};

        let (unescaped, deferred_only_vars) = Self::unescape_buildkite_vars(command);
        let script = format!("#!/bin/bash\n{}", unescaped);
        let result = lint_shell(&script);
        let undefined_vars: Vec<String> = result
            .diagnostics
            .iter()
            .filter(|d| d.code == "SC2154")
            .filter_map(|d| {
                let msg = &d.message;
                if let Some(start) = msg.find('\'')
                    && let Some(end) = msg[start + 1..].find('\'')
                {
                    let name = &msg[start + 1..start + 1 + end];
                    if !deferred_only_vars.contains(name) {
                        return Some(name.to_string());
                    }
                }
                None
            })
            .collect();

        let issues: Vec<_> = result
            .diagnostics
            .iter()
            .filter(|d| {
                (d.severity == Severity::Error || d.severity == Severity::Warning)
                    && d.code != "SC2154"
            })
            .collect();

        if !issues.is_empty() {
            let error_msgs: Vec<String> = issues
                .iter()
                .map(|d| format!("  [{}] {}", d.code, d.message))
                .collect();
            return Err(format!("Shell lint issues:\n{}", error_msgs.join("\n")));
        }

        Ok(undefined_vars)
    }

    /// Extract the command name (first word) from a shell command.
    fn extract_command_name(command: &str) -> String {
        command.split_whitespace().next().unwrap_or("").to_string()
    }

    /// Check if the command exists on the filesystem (for path-based commands).
    /// Returns Ok(()) if valid, Err with message if path doesn't exist.
    /// For relative paths (./foo), resolves against the workspace root detected from
    /// RUST_SCRIPT_BASE_PATH or CARGO_MANIFEST_DIR, not the current working directory.
    /// This handles the case where rust-script compiles from a cache directory.
    fn validate_path_exists(
        command_name: &str,
        allow_missing: &[&str],
    ) -> std::result::Result<(), String> {
        use std::path::PathBuf;

        if allow_missing.contains(&command_name) {
            return Ok(());
        }

        let is_relative = command_name.starts_with("./") || command_name.contains('/');
        if command_name.starts_with('/') || is_relative {
            let path: PathBuf = if command_name.starts_with('/') {
                PathBuf::from(command_name)
            } else {
                let rel = command_name.strip_prefix("./").unwrap_or(command_name);
                #[cfg(feature = "bazel")]
                {
                    if let Ok(workspace) = crate::bazel::find_bazel_workspace_from_env() {
                        workspace.join(rel)
                    } else {
                        PathBuf::from(command_name)
                    }
                }
                #[cfg(not(feature = "bazel"))]
                {
                    let _ = rel;
                    PathBuf::from(command_name)
                }
            };

            if !path.exists() {
                return Err(format!(
                    "Command path '{}' does not exist on the build machine.\n\
                     If this path will exist at runtime, add it to expect_paths.",
                    command_name
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(metadata) = path.metadata() {
                    let mode = metadata.permissions().mode();
                    if mode & 0o111 == 0 {
                        return Err(format!(
                            "Command path '{}' exists but is not executable (mode: {:o}).",
                            command_name, mode
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Generate code that produces the command string with runtime validation.
    fn to_tokens(&self) -> TokenStream2 {
        let cmd = &self.command;
        let cmd_name = &self.command_name;

        let base =
            if cmd_name.starts_with('/') || cmd_name.starts_with("./") || cmd_name.contains('/') {
                quote! {
                    {
                        ::rust_buildkite::validation::validate_path(#cmd_name);
                        #cmd.to_string()
                    }
                }
            } else {
                quote! { #cmd.to_string() }
            };
        match &self.env {
            Some(env_spec) => env_spec.wrap_tokens(base, false),
            None => base,
        }
    }
}

/// A macro for defining shell commands with bashrs validation.
///
/// This macro accepts a **string literal** containing a shell command.
/// At compile time, bashrs parses and lints the command for errors.
///
/// # Example
///
/// ```ignore
/// use rust_buildkite::cmd;
///
/// // Simple command
/// let c = cmd!("npm install --save-dev");
///
/// // Complex command with operators
/// let c = cmd!("npm install && npm test");
///
/// // With command-scoped environment
/// let c = cmd!("echo hi", env: { unset: ["AWS_PROFILE"], set: { FOO: "bar" } });
/// ```
#[proc_macro]
pub fn cmd(input: TokenStream) -> TokenStream {
    let parsed = match syn::parse::<CmdMacroInput>(input) {
        Ok(parsed) => parsed,
        Err(err) => return err.to_compile_error().into(),
    };

    match CmdExpr::from_lit_str(&parsed.command) {
        Ok(cmd_expr) => cmd_expr.with_env(parsed.env).to_tokens().into(),
        Err(err) => err.to_compile_error().into(),
    }
}

/// A macro for defining Bazel commands with compile-time validation.
///
/// This macro accepts a **string literal** containing a Bazel command.
/// At compile time, bashrs parses and lints the command for errors.
///
/// # Example
///
/// ```ignore
/// use rust_buildkite::bazel;
///
/// // Simple command
/// let c = bazel!("info");
///
/// // Complex command with operators
/// let c = bazel!("test //...");
///
/// // With command-scoped environment
/// let c = bazel!("run //a:b", env: MY_ENV);
/// ```
#[cfg(feature = "bazel")]
#[proc_macro]
pub fn bazel(input: TokenStream) -> TokenStream {
    let parsed = match syn::parse::<BazelMacroInput>(input) {
        Ok(p) => p,
        Err(err) => return err.to_compile_error().into(),
    };

    match BazelExpr::from_lit_str(
        &parsed.command,
        parsed.validate_targets,
        parsed.dry_run,
        &parsed.custom_verbs,
    ) {
        Ok(bazel_expr) => bazel_expr.with_env(parsed.env).to_tokens().into(),
        Err(err) => err.to_compile_error().into(),
    }
}

#[cfg(feature = "bazel")]
fn expand_structured_bazel_macro(input: TokenStream, verb: &str) -> TokenStream {
    let parser = |stream: ParseStream| {
        StepDef::parse_structured_bazel_body(
            stream,
            Some(verb.to_string()),
            proc_macro2::Span::call_site(),
            proc_macro2::Span::call_site(),
            false,
            false,
            &[],
            &[],
        )
    };
    match syn::parse::Parser::parse(parser, input) {
        Ok((cmd_val, bep_index)) => cmd_val
            .to_bazel_tokens_with_validation(bep_index, BazelCodegenConfig::DEFAULT)
            .into(),
        Err(err) => err.to_compile_error().into(),
    }
}

/// Build a `bazel run` command string with automatic BEP/execlog capture, safe arg quoting,
/// `shell!(...)` escaping, and optional `cmd_env` wrapping.
#[cfg(feature = "bazel")]
#[proc_macro]
pub fn bazel_run(input: TokenStream) -> TokenStream {
    expand_structured_bazel_macro(input, "run")
}

/// Build a `bazel test` command string with automatic BEP/execlog capture, `--test_env=`
/// forwarding from `cmd_env`, `target_pattern_file`, and dynamic `flags` spreads.
#[cfg(feature = "bazel")]
#[proc_macro]
pub fn bazel_test(input: TokenStream) -> TokenStream {
    expand_structured_bazel_macro(input, "test")
}

/// Build a `bazel build` command string with automatic BEP/execlog capture and optional `cmd_env`.
#[cfg(feature = "bazel")]
#[proc_macro]
pub fn bazel_build(input: TokenStream) -> TokenStream {
    expand_structured_bazel_macro(input, "build")
}

/// Build a `bazel query` command string with safe query-expression quoting.
#[cfg(feature = "bazel")]
#[proc_macro]
pub fn bazel_query(input: TokenStream) -> TokenStream {
    expand_structured_bazel_macro(input, "query")
}

/// Marker for compile-time expressions. Use with const values or `comptime_shell!`.
#[cfg(feature = "bazel")]
#[proc_macro]
pub fn comptime(input: TokenStream) -> TokenStream {
    input
}

/// Marker for runtime expressions. Skips compile-time validation.
#[cfg(feature = "bazel")]
#[proc_macro]
pub fn runtime(input: TokenStream) -> TokenStream {
    input
}

/// Runs a shell command at compile time, returns stdout as a string literal.
/// Works with rust-script since proc macros run during compilation.
#[cfg(feature = "bazel")]
#[proc_macro]
pub fn comptime_shell(input: TokenStream) -> TokenStream {
    let cmd: LitStr = match syn::parse(input) {
        Ok(lit) => lit,
        Err(e) => return e.to_compile_error().into(),
    };

    let output = std::process::Command::new("sh")
        .arg("-c")
        .arg(cmd.value())
        .output();

    match output {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            quote! { #stdout }.into()
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let code = out.status.code().unwrap_or(-1);
            Error::new(
                cmd.span(),
                format!("Command failed (exit {}): {}", code, stderr),
            )
            .to_compile_error()
            .into()
        }
        Err(e) => Error::new(cmd.span(), format!("Failed to run command: {}", e))
            .to_compile_error()
            .into(),
    }
}

#[cfg(feature = "bazel")]
struct BazelMacroInput {
    command: LitStr,
    validate_targets: bool,
    dry_run: bool,
    custom_verbs: Vec<String>,
    env: Option<CmdEnvSpec>,
}

#[cfg(feature = "bazel")]
impl BazelMacroInput {
    fn parse_with_default_validate(input: ParseStream, default_validate: bool) -> Result<Self> {
        let command: LitStr = input.parse().map_err(|_| {
            Error::new(
                input.span(),
                "bazel! requires a string literal, e.g., bazel!(\"test //...\")",
            )
        })?;
        let mut validate_targets = default_validate;
        let mut dry_run = false;
        let mut custom_verbs = Vec::new();
        let mut env = None;

        while input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }
            let key: Ident = input.parse()?;
            input.parse::<Token![:]>()?;
            match key.to_string().as_str() {
                "validate_targets" => {
                    let value: syn::LitBool = input.parse()?;
                    validate_targets = value.value();
                }
                "dry_run" => {
                    let value: syn::LitBool = input.parse()?;
                    dry_run = value.value();
                }
                "custom_verbs" => {
                    let content;
                    bracketed!(content in input);
                    while !content.is_empty() {
                        let v: LitStr = content.parse()?;
                        custom_verbs.push(v.value());
                        if content.peek(Token![,]) {
                            content.parse::<Token![,]>()?;
                        }
                    }
                }
                "env" => {
                    env = Some(CmdEnvSpec::parse(input)?);
                }
                _ => {
                    return Err(Error::new(
                        key.span(),
                        "expected 'validate_targets', 'dry_run', 'custom_verbs', or 'env'",
                    ));
                }
            }
        }

        Ok(BazelMacroInput {
            command,
            validate_targets,
            dry_run,
            custom_verbs,
            env,
        })
    }

    fn parse_embedded(input: ParseStream) -> Result<Self> {
        Self::parse_with_default_validate(input, false)
    }
}

#[cfg(feature = "bazel")]
impl Parse for BazelMacroInput {
    fn parse(input: ParseStream) -> Result<Self> {
        Self::parse_with_default_validate(input, true)
    }
}

/// Valid Bazel verbs/commands
#[cfg(feature = "bazel")]
const VALID_BAZEL_VERBS: &[&str] = &[
    "build",
    "test",
    "run",
    "query",
    "cquery",
    "aquery",
    "info",
    "version",
    "clean",
    "shutdown",
    "fetch",
    "sync",
    "coverage",
    "mobile-install",
    "print_action",
];

/// Represents a parsed Bazel command with compile-time validation.
#[cfg(feature = "bazel")]
#[derive(Clone)]
struct BazelExpr {
    /// The full command string (without "bazel" prefix)
    command: String,
    /// The verb (build, test, run, etc.)
    verb: String,
    /// Undefined shell variables found in the command
    undefined_vars: Vec<String>,
    /// Source span for error reporting
    span: proc_macro2::Span,
    /// Per-call overrides for BEP-capture flag injection.
    /// Default = inherit from the pipeline-level config.
    bep_overrides: BazelBepOverrides,
    /// Optional command-scoped environment (`env: ...`).
    env: Option<CmdEnvSpec>,
}

#[cfg(feature = "bazel")]
impl BazelExpr {
    fn quote_flag_values(command: &str) -> String {
        let mut result = String::with_capacity(command.len() + 32);
        let mut chars = command.chars().peekable();
        let mut in_single_quote = false;
        let mut in_double_quote = false;

        while let Some(c) = chars.next() {
            match c {
                '\'' if !in_double_quote => {
                    in_single_quote = !in_single_quote;
                    result.push(c);
                }
                '"' if !in_single_quote => {
                    in_double_quote = !in_double_quote;
                    result.push(c);
                }
                '=' if !in_single_quote && !in_double_quote => {
                    result.push(c);
                    let is_flag = {
                        let trimmed = result.trim_end_matches('=');
                        if let Some(last_space) = trimmed.rfind(' ') {
                            let flag_part = &trimmed[last_space + 1..];
                            flag_part.starts_with('-')
                        } else {
                            trimmed.starts_with('-')
                        }
                    };

                    if is_flag {
                        match chars.peek() {
                            None | Some(' ') => {
                                result.push_str("''");
                            }
                            Some('\'') | Some('"') => {}
                            Some('$') => {}
                            Some(_) => {
                                let mut value = String::new();
                                while let Some(&ch) = chars.peek() {
                                    if ch == ' ' || ch == '\'' || ch == '"' {
                                        break;
                                    }
                                    value.push(chars.next().unwrap());
                                }
                                result.push('\'');
                                result.push_str(&value);
                                result.push('\'');
                            }
                        }
                    }
                }
                _ => {
                    result.push(c);
                }
            }
        }
        result
    }

    fn from_lit_str(
        lit: &LitStr,
        validate_targets: bool,
        dry_run: bool,
        custom_verbs: &[String],
    ) -> Result<Self> {
        let command = lit.value();
        let span = lit.span();

        let full_command = format!("bazel {}", command);
        let quoted_command = Self::quote_flag_values(&full_command);
        let undefined_vars = match CmdExpr::validate_with_bashrs(&quoted_command) {
            Ok(vars) => vars,
            Err(e) => return Err(Error::new(span, e)),
        };

        let verb = Self::extract_verb(&command);
        if verb.is_empty() {
            return Err(Error::new(span, "bazel! command is empty"));
        }
        if !Self::is_valid_verb(&verb, custom_verbs) {
            let mut all_verbs: Vec<&str> = VALID_BAZEL_VERBS.to_vec();
            all_verbs.extend(custom_verbs.iter().map(|s| s.as_str()));
            return Err(Error::new(
                span,
                format!(
                    "Unknown bazel command '{}'. Valid commands: {}",
                    verb,
                    all_verbs.join(", ")
                ),
            ));
        }

        if undefined_vars.is_empty()
            && !matches!(
                verb.as_str(),
                "info" | "version" | "clean" | "shutdown" | "help"
            )
        {
            match bazel::find_bazel_workspace_and_script_dir() {
                Ok((workspace, script_dir)) => {
                    let current_pkg = targets::get_current_package(&workspace, &script_dir);
                    let args: Vec<&str> = command.split_whitespace().skip(1).collect();

                    match bazel::fast_validate_targets(&args, &workspace, current_pkg.as_deref()) {
                        Ok(()) => {}
                        Err(fast_err) => {
                            if validate_targets {
                                if let Err(query_err) = bazel::validate_with_query(
                                    &verb,
                                    &args,
                                    &workspace,
                                    current_pkg.as_deref(),
                                ) {
                                    return Err(Error::new(
                                        span,
                                        format!("Target validation failed: {}", query_err),
                                    ));
                                }
                            } else {
                                return Err(Error::new(
                                    span,
                                    format!("Target validation failed: {}", fast_err),
                                ));
                            }
                        }
                    }

                    let is_custom_verb = custom_verbs.iter().any(|v| v == &verb);
                    if !is_custom_verb
                        && let Err(e) = bazel::canonicalize_flags(&verb, &args, &workspace)
                    {
                        return Err(Error::new(span, e));
                    }

                    if dry_run && let Err(e) = Self::run_dry_run(&verb, &command, span) {
                        let err_msg = e.to_string();
                        if !err_msg.contains("Could not find bazel workspace") {
                            return Err(e);
                        }
                    }
                }
                Err(_) => {
                    warn_no_workspace_once();
                }
            }
        }

        Ok(BazelExpr {
            command,
            verb,
            undefined_vars,
            span,
            bep_overrides: BazelBepOverrides::default(),
            env: None,
        })
    }

    fn with_env(mut self, env: Option<CmdEnvSpec>) -> Self {
        if let Some(ref spec) = env {
            let defined = spec.defined_var_names();
            if !defined.is_empty() {
                self.undefined_vars
                    .retain(|v| !defined.contains(&v.as_str()));
            }
        }
        self.env = env;
        self
    }

    fn with_bep_overrides(mut self, overrides: BazelBepOverrides) -> Self {
        self.bep_overrides = overrides;
        self
    }

    fn is_valid_verb(verb: &str, custom_verbs: &[String]) -> bool {
        VALID_BAZEL_VERBS.contains(&verb) || custom_verbs.iter().any(|v| v == verb)
    }

    /// Run bazel with --nobuild to perform analysis phase without building.
    fn run_dry_run(verb: &str, command: &str, span: proc_macro2::Span) -> Result<()> {
        if matches!(verb, "info" | "version" | "clean" | "shutdown" | "help") {
            return Ok(());
        }

        let workspace = Self::find_workspace_for_span(span)?;

        let args: Vec<&str> = command.split_whitespace().skip(1).collect();

        let result = match bep::dry_run(verb, &args, &workspace) {
            Ok(r) => r,
            Err(e) => return Err(Error::new(span, format!("Dry run failed:\n{}", e))),
        };

        match verb {
            "run" => {
                if result.target_kinds.len() != 1 {
                    return Err(Error::new(
                        span,
                        format!(
                            "bazel run requires exactly one target, found {}",
                            result.target_kinds.len()
                        ),
                    ));
                }
                for (target, kind) in &result.target_kinds {
                    if let Err(e) = bazel::validate_verb_target_compatibility(verb, target, kind) {
                        return Err(Error::new(span, e));
                    }
                }
            }
            "test" => {
                let has_test_target = result.target_kinds.values().any(|k| k.contains("_test"));
                if !has_test_target && !result.target_kinds.is_empty() {
                    let targets: Vec<_> = result.target_kinds.keys().collect();
                    return Err(Error::new(
                        span,
                        format!(
                            "No test targets found. Targets {:?} are not test targets.",
                            targets
                        ),
                    ));
                }
            }
            _ => {}
        }

        Ok(())
    }

    /// Find bazel workspace from environment variables.
    /// Uses RUST_SCRIPT_BASE_PATH (for rust-script) or CARGO_MANIFEST_DIR.
    fn find_workspace_for_span(span: proc_macro2::Span) -> Result<std::path::PathBuf> {
        bazel::find_bazel_workspace_from_env()
            .map_err(|e| Error::new(span, format!("Bazel validation failed: {}", e)))
    }

    fn extract_verb(command: &str) -> String {
        command.split_whitespace().next().unwrap_or("").to_string()
    }

    /// Check if this command has undefined variables that would require
    /// runtime resolution (can't validate via BEP).
    #[allow(dead_code)]
    fn has_undefined_vars(&self) -> bool {
        !self.undefined_vars.is_empty()
    }

    fn to_tokens(&self) -> TokenStream2 {
        let cmd_string = format!("bazel {}", self.command);
        let verb = &self.verb;
        let command = &self.command;

        let args: Vec<&str> = command.split_whitespace().collect();
        let targets = crate::targets::extract_targets_from_args(&args);
        let targets_str = targets.join(" ");

        let flags: Vec<&str> = args
            .iter()
            .filter(|a| a.starts_with('-') && !a.starts_with("-//") && !a.starts_with("-@"))
            .copied()
            .collect();
        let flags_str = flags.join(" ");

        let base = if targets_str.is_empty() && flags_str.is_empty() {
            quote! { #cmd_string.to_string() }
        } else {
            quote! {
                {
                    ::rust_buildkite::validation::validate_targets(#targets_str);
                    ::rust_buildkite::validation::validate_flags_str(#verb, #flags_str);
                    #cmd_string.to_string()
                }
            }
        };
        match &self.env {
            Some(env_spec) => env_spec.wrap_tokens(base, true),
            None => base,
        }
    }
}

fn snake_to_pascal(s: &str) -> String {
    s.split('_')
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().chain(c).collect(),
                None => String::new(),
            }
        })
        .collect()
}

fn snake_to_title(s: &str) -> String {
    s.split('_')
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().chain(c).collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

struct PipelineDefAttr {
    id: Option<String>,
    name: Option<String>,
    branch: Option<TokenStream2>,
    cron: Option<String>,
}

impl Parse for PipelineDefAttr {
    fn parse(input: ParseStream) -> Result<Self> {
        let mut id = None;
        let mut name = None;
        let mut branch = None;
        let mut cron = None;

        while !input.is_empty() {
            let key: Ident = input.parse()?;
            input.parse::<Token![=]>()?;

            match key.to_string().as_str() {
                "id" => {
                    let lit: LitStr = input.parse()?;
                    id = Some(lit.value());
                }
                "name" => {
                    let lit: LitStr = input.parse()?;
                    name = Some(lit.value());
                }
                "branch" => {
                    let tokens: TokenStream2 = if input.peek(Ident) {
                        let variant: Ident = input.parse()?;
                        let variant_str = variant.to_string();
                        if input.peek(syn::token::Paren) {
                            let content;
                            syn::parenthesized!(content in input);
                            let arg: TokenStream2 = content.parse()?;
                            quote! { ::rust_buildkite::BranchPattern::#variant(#arg) }
                        } else {
                            return Err(Error::new(
                                variant.span(),
                                format!("BranchPattern::{} requires arguments", variant_str),
                            ));
                        }
                    } else {
                        return Err(Error::new(input.span(), "expected BranchPattern variant"));
                    };
                    branch = Some(tokens);
                }
                "cron" => {
                    let lit: LitStr = input.parse()?;
                    cron = Some(lit.value());
                }
                other => {
                    return Err(Error::new(
                        key.span(),
                        format!("unknown attribute: {}", other),
                    ));
                }
            }

            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
        }

        Ok(PipelineDefAttr {
            id,
            name,
            branch,
            cron,
        })
    }
}

#[proc_macro_attribute]
pub fn register(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = match syn::parse::<PipelineDefAttr>(attr) {
        Ok(a) => a,
        Err(e) => return e.to_compile_error().into(),
    };

    let func = match syn::parse::<syn::ItemFn>(item) {
        Ok(f) => f,
        Err(e) => return e.to_compile_error().into(),
    };

    let fn_name = &func.sig.ident;
    let fn_name_str = fn_name.to_string();
    let id = attr.id.unwrap_or_else(|| snake_to_pascal(&fn_name_str));
    let name = attr.name.unwrap_or_else(|| snake_to_title(&fn_name_str));

    let branch_tokens = match &attr.branch {
        Some(b) => quote! { Some(#b) },
        None => quote! { None },
    };

    let cron_tokens = match &attr.cron {
        Some(c) => quote! { Some(#c) },
        None => quote! { None },
    };

    let output = quote! {
        #func

        ::rust_buildkite::inventory::submit! {
            ::rust_buildkite::PipelineRegistration {
                id: #id,
                name: #name,
                generate: #fn_name,
                branch: #branch_tokens,
                cron: #cron_tokens,
            }
        }
    };

    output.into()
}

/// Declares a typed, value-returning pipeline builder function and emits a sibling
/// `<fn_name>_DEFINITION: rust_buildkite::PipelineDef<R>` constant for catalog registration.
#[proc_macro_attribute]
pub fn define_pipeline(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = match syn::parse::<PipelineDefAttr>(attr) {
        Ok(a) => a,
        Err(e) => return e.to_compile_error().into(),
    };

    let func = match syn::parse::<syn::ItemFn>(item) {
        Ok(f) => f,
        Err(e) => return e.to_compile_error().into(),
    };

    if let Some(asyncness) = &func.sig.asyncness {
        return Error::new(
            asyncness.span,
            "#[define_pipeline] functions cannot be async",
        )
        .to_compile_error()
        .into();
    }
    if let Some(unsafety) = &func.sig.unsafety {
        return Error::new(
            unsafety.span,
            "#[define_pipeline] functions cannot be unsafe",
        )
        .to_compile_error()
        .into();
    }
    if let Some(abi) = &func.sig.abi {
        return Error::new(
            abi.extern_token.span,
            "#[define_pipeline] functions cannot be extern",
        )
        .to_compile_error()
        .into();
    }
    if !func.sig.generics.params.is_empty() {
        return Error::new(
            func.sig.generics.span(),
            "#[define_pipeline] functions cannot be generic",
        )
        .to_compile_error()
        .into();
    }
    if !func.sig.inputs.is_empty() {
        return Error::new(
            func.sig.inputs.span(),
            "#[define_pipeline] functions must take no arguments",
        )
        .to_compile_error()
        .into();
    }
    let return_type = match &func.sig.output {
        syn::ReturnType::Type(_, ty) => ty,
        syn::ReturnType::Default => {
            return Error::new(
                func.sig.ident.span(),
                "#[define_pipeline] functions must return a pipeline value or Result (not `()`)",
            )
            .to_compile_error()
            .into();
        }
    };

    let fn_name = &func.sig.ident;
    let fn_name_str = fn_name.to_string();
    let def_ident = Ident::new(&format!("{fn_name_str}_DEFINITION"), fn_name.span());
    let id = attr.id.unwrap_or_else(|| snake_to_pascal(&fn_name_str));
    let name = attr.name.unwrap_or_else(|| snake_to_title(&fn_name_str));

    let branch_tokens = match &attr.branch {
        Some(b) => quote! { Some(#b) },
        None => quote! { None },
    };

    let cron_tokens = match &attr.cron {
        Some(c) => quote! { Some(#c) },
        None => quote! { None },
    };

    let output = quote! {
        #func

        #[allow(non_upper_case_globals)]
        pub const #def_ident: ::rust_buildkite::PipelineDef<#return_type> =
            ::rust_buildkite::PipelineDef {
                id: #id,
                name: #name,
                branch: #branch_tokens,
                cron: #cron_tokens,
                build: #fn_name,
            };
    };

    output.into()
}

#[cfg(all(test, feature = "bazel"))]
mod quote_flag_values_tests {
    use super::BazelExpr;
    use bashrs::linter::{Severity, lint_shell};

    fn has_lint_issues(cmd: &str) -> bool {
        let script = format!("#!/bin/bash\n{}", cmd);
        let result = lint_shell(&script);
        result
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error || d.severity == Severity::Warning)
    }

    #[test]
    fn quotes_unquoted_flag_values() {
        assert_eq!(
            BazelExpr::quote_flag_values("bazel test --config=local //..."),
            "bazel test --config='local' //..."
        );
    }

    #[test]
    fn preserves_single_quoted_values() {
        assert_eq!(
            BazelExpr::quote_flag_values("bazel test --config='local' //..."),
            "bazel test --config='local' //..."
        );
    }

    #[test]
    fn preserves_double_quoted_values() {
        assert_eq!(
            BazelExpr::quote_flag_values("bazel test --config=\"local\" //..."),
            "bazel test --config=\"local\" //..."
        );
    }

    #[test]
    fn quotes_empty_flag_values() {
        assert_eq!(
            BazelExpr::quote_flag_values("bazel test --config= //..."),
            "bazel test --config='' //..."
        );
    }

    #[test]
    fn preserves_variable_references() {
        assert_eq!(
            BazelExpr::quote_flag_values("bazel test --config=$VAR //..."),
            "bazel test --config=$VAR //..."
        );
    }

    #[test]
    fn preserves_quoted_variable_references() {
        assert_eq!(
            BazelExpr::quote_flag_values("bazel test --config=\"$VAR\" //..."),
            "bazel test --config=\"$VAR\" //..."
        );
    }

    #[test]
    fn quotes_multiple_flags() {
        assert_eq!(
            BazelExpr::quote_flag_values("bazel test --jobs=4 --config=local //..."),
            "bazel test --jobs='4' --config='local' //..."
        );
    }

    #[test]
    fn no_change_without_flags() {
        assert_eq!(
            BazelExpr::quote_flag_values("bazel build //..."),
            "bazel build //..."
        );
        assert_eq!(
            BazelExpr::quote_flag_values("bazel test //foo:bar"),
            "bazel test //foo:bar"
        );
    }

    #[test]
    fn quoted_local_passes_bashrs() {
        let cmd = "bazel test --config=local //...";
        let quoted = BazelExpr::quote_flag_values(cmd);
        assert!(
            !has_lint_issues(&quoted),
            "quoted command should pass bashrs: {}",
            quoted
        );
    }

    #[test]
    fn quoted_multiple_flags_passes_bashrs() {
        let cmd = "bazel test --jobs=4 --config=local //...";
        let quoted = BazelExpr::quote_flag_values(cmd);
        assert!(
            !has_lint_issues(&quoted),
            "quoted command should pass bashrs: {}",
            quoted
        );
    }
}

/// `if_changed` accepts a glob, a list of globs, or an include/exclude object. The Buildkite
/// schema and SDK already model the attribute; only the DSL has to build the value.
#[derive(Clone)]
enum IfChangedValue {
    Globs(Vec<String>),
    Rules {
        include: Vec<String>,
        exclude: Vec<String>,
    },
}

impl IfChangedValue {
    fn parse(input: ParseStream) -> Result<Self> {
        if input.peek(syn::token::Bracket) {
            let content;
            bracketed!(content in input);
            return Ok(Self::Globs(glob_items(&content)?));
        }
        if input.peek(syn::token::Brace) {
            let content;
            braced!(content in input);
            let mut include = None;
            let mut exclude = Vec::new();
            while !content.is_empty() {
                let key: Ident = content.parse()?;
                content.parse::<Token![:]>()?;
                match key.to_string().as_str() {
                    "include" => include = Some(glob_list(&content)?),
                    "exclude" => exclude = glob_list(&content)?,
                    other => {
                        return Err(Error::new(
                            key.span(),
                            format!(
                                "unknown if_changed field `{other}`; expected `include` or `exclude`"
                            ),
                        ));
                    }
                }
                if content.peek(Token![,]) {
                    content.parse::<Token![,]>()?;
                }
            }
            let Some(include) = include else {
                return Err(Error::new(
                    content.span(),
                    "if_changed needs an `include` pattern",
                ));
            };
            return Ok(Self::Rules { include, exclude });
        }
        Ok(Self::Globs(glob_list(input)?))
    }
}

/// A string literal or a bracketed list of them.
fn glob_list(input: ParseStream) -> Result<Vec<String>> {
    if input.peek(syn::token::Bracket) {
        let content;
        bracketed!(content in input);
        return glob_items(&content);
    }
    let lit: LitStr = input.parse()?;
    Ok(vec![lit.value()])
}

/// The already-unwrapped contents of a pattern list.
fn glob_items(input: ParseStream) -> Result<Vec<String>> {
    let mut values = Vec::new();
    while !input.is_empty() {
        let lit: LitStr = input.parse()?;
        values.push(lit.value());
        if input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
        }
    }
    Ok(values)
}

fn if_changed_tokens(value: &Option<IfChangedValue>) -> TokenStream2 {
    let Some(value) = value else {
        return quote! {};
    };
    let tokens = match value {
        IfChangedValue::Globs(globs) => {
            quote! { ::rust_buildkite::IfChanged::Array(vec![ #( #globs.to_string() ),* ]) }
        }
        IfChangedValue::Rules { include, exclude } => {
            let include_tokens = quote! { ::rust_buildkite::IfChangedObjectInclude::Array(vec![ #( #include.to_string() ),* ]) };
            let exclude_tokens = if exclude.is_empty() {
                quote! { None }
            } else {
                quote! { Some(::rust_buildkite::IfChangedObjectExclude::Array(vec![ #( #exclude.to_string() ),* ])) }
            };
            quote! { ::rust_buildkite::IfChanged::Object { include: #include_tokens, exclude: #exclude_tokens } }
        }
    };
    quote! { .if_changed(Some(#tokens)) }
}
