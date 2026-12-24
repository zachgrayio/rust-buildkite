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
mod buildkite_conditional;
mod cmd;
mod command_list;
mod cron;
#[cfg(feature = "bazel")]
mod debug;
mod env;
mod fields;
mod pipeline;
mod register;
mod step_def;
mod steps;
#[cfg(feature = "bazel")]
mod targets;
mod value;

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
#[cfg(feature = "bazel")]
use syn::{Error, LitStr, parse::ParseStream};
use syn::{Result, parse::Parse, parse_macro_input};

#[cfg(feature = "bazel")]
use crate::cmd::{BazelCodegenConfig, BazelExpr, BazelMacroInput};
use crate::cmd::{CmdExpr, CmdMacroInput};
#[cfg(feature = "bazel")]
pub(crate) use crate::env::should_skip_comptime_validation;
use crate::pipeline::{PipelineDef, SingleFieldDef, SingleStepDef, StepsFragmentDef};
#[cfg(feature = "bazel")]
use crate::step_def::StepDef;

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

fn expand_json_macro<T: Parse>(
    input: TokenStream,
    generate: impl FnOnce(&T) -> Result<TokenStream2>,
) -> TokenStream {
    let parsed = match syn::parse::<T>(input) {
        Ok(parsed) => parsed,
        Err(err) => return err.to_compile_error().into(),
    };
    match generate(&parsed) {
        Ok(tokens) => allow_internal_json(tokens),
        Err(err) => err.to_compile_error().into(),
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
#[proc_macro]
pub fn pipeline(input: TokenStream) -> TokenStream {
    expand_json_macro(input, PipelineDef::generate)
}

/// Like [`pipeline!`], but skips static `depends_on` key validation so an uploaded fragment can
/// depend on steps defined in the outer pipeline.
#[proc_macro]
pub fn pipeline_fragment(input: TokenStream) -> TokenStream {
    expand_json_macro(input, PipelineDef::generate_fragment)
}

/// Declaratively builds a `rust_buildkite::InlineUpload` for mid-build dynamic uploads.
///
/// Accepts all [`pipeline!`] fields (skipping static `depends_on` key checks so uploaded steps
/// can depend on steps in the outer pipeline), plus optional inline-upload fields:
/// - `group: <expr>` — folds uploaded steps into an existing keyless Buildkite group
/// - `when: { command: <expr>, status: <expr>, reuse_step?: <expr>, on_reuse_failure?: <expr>, on_upload_failure?: <expr>, check_label?: <expr> }` — gates the upload on a command's exit status and optional step reuse
#[proc_macro]
pub fn inline_upload(input: TokenStream) -> TokenStream {
    expand_json_macro(input, PipelineDef::generate_inline_upload)
}

/// Composable step fragment macro returning `Vec<rust_buildkite::Step>`.
///
/// Accepts either a bare list of step items (`command { ... }`, `group { ... }`, `if ... { ... }`,
/// `for ... { ... }`, `..splice`) or `pipeline!`-style header fields (`default_plugins`,
/// `allowed_commands`, `additional_commands`, `expect_env`, `expect_paths`, `env`, `steps: [...]`).
/// Runs the same compile-time `cmd!`, `bazel!`, `r#if`, path, and env validation as `pipeline!`.
#[proc_macro]
pub fn steps(input: TokenStream) -> TokenStream {
    expand_json_macro(input, StepsFragmentDef::generate)
}

/// Declaratively builds a single `rust_buildkite::Step`.
///
/// Accepts either a single step item (`command { ... }`, `group { ... }`, `block { ... }`,
/// `wait`, `input { ... }`, `trigger { ... }`) or `pipeline!`-style header fields
/// (`default_plugins`, `allowed_commands`, `additional_commands`, `expect_env`, `expect_paths`,
/// `env`) followed by a single step item.
#[proc_macro]
pub fn step(input: TokenStream) -> TokenStream {
    expand_json_macro(input, SingleStepDef::generate)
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
            .to_bazel_tokens_with_validation(quote!(#bep_index), BazelCodegenConfig::DEFAULT)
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

/// Register a `fn() -> Pipeline` with the `rust_buildkite::inventory` pipeline registry.
#[proc_macro_attribute]
pub fn register(attr: TokenStream, item: TokenStream) -> TokenStream {
    register::expand_register(attr, item)
}

/// Define and register a pipeline struct + `PipelineDefinition` impl in one step.
#[proc_macro_attribute]
pub fn define_pipeline(attr: TokenStream, item: TokenStream) -> TokenStream {
    register::expand_define_pipeline(attr, item)
}
