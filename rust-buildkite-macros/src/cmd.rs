use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use std::collections::HashSet;
use syn::{
    Error, Ident, LitStr, Result, Token, braced, bracketed,
    parse::{Parse, ParseStream},
};

#[cfg(feature = "bazel")]
use rust_buildkite_bep as bep;

#[cfg(feature = "bazel")]
use crate::env::warn_no_workspace_once;
use crate::value::DynamicValue;
#[cfg(feature = "bazel")]
use crate::{bazel, targets};

#[derive(Clone)]
#[allow(clippy::large_enum_variant)]
pub(crate) enum CommandSource {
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
pub(crate) enum BazelFlagItem {
    Value(DynamicValue),
    Spread(syn::Expr),
}

#[cfg(feature = "bazel")]
impl BazelFlagItem {
    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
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
pub(crate) enum BazelArgItem {
    Value(DynamicValue),
    Spread(syn::Expr),
    ShellValue(DynamicValue),
    ShellSpread(syn::Expr),
}

#[cfg(feature = "bazel")]
pub(crate) fn unwrap_runtime_expr(expr: syn::Expr) -> syn::Expr {
    if let syn::Expr::Macro(ref mac) = expr
        && mac.mac.path.is_ident("runtime")
        && let Ok(inner) = mac.mac.parse_body::<syn::Expr>()
    {
        return inner;
    }
    expr
}

#[cfg(feature = "bazel")]
pub(crate) fn try_unwrap_shell_macro(expr: &syn::Expr) -> Option<Result<DynamicValue>> {
    if let syn::Expr::Macro(mac) = expr
        && mac.mac.path.is_ident("shell")
    {
        return Some(mac.mac.parse_body_with(DynamicValue::parse));
    }
    None
}

#[cfg(feature = "bazel")]
impl BazelArgItem {
    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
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

    pub(crate) fn parse_field(input: ParseStream, out: &mut Vec<Self>) -> Result<()> {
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

    pub(crate) fn needs_dynamic(&self) -> bool {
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

    pub(crate) fn as_literal(&self) -> Option<&str> {
        match self {
            Self::Value(DynamicValue::Literal(s)) => Some(s.as_str()),
            _ => None,
        }
    }
}

#[cfg(feature = "bazel")]
pub(crate) const BAZEL_INVOCATION_ID_FLAG: &str = "--invocation_id=$$BUILDKITE_JOB_ID";

#[derive(Clone, Copy)]
pub(crate) struct BazelCodegenConfig {
    pub(crate) use_buildkite_job_invocation_id: bool,
    pub(crate) set_build_event_binary_file_path: bool,
    pub(crate) set_execution_log_compact_file_path: bool,
}

impl BazelCodegenConfig {
    pub(crate) const DEFAULT: Self = Self {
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
pub(crate) struct BazelBepOverrides {
    pub(crate) use_buildkite_job_invocation_id: Option<bool>,
    pub(crate) set_build_event_binary_file_path: Option<bool>,
    pub(crate) set_execution_log_compact_file_path: Option<bool>,
}

#[cfg(feature = "bazel")]
impl BazelBepOverrides {
    pub(crate) fn apply(&self, base: BazelCodegenConfig) -> BazelCodegenConfig {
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
pub(crate) fn verb_supports_bep_capture(verb: &str) -> bool {
    matches!(
        verb.trim(),
        "build" | "test" | "run" | "coverage" | "cquery" | "aquery"
    )
}

/// Query verbs don't execute spawns, so an execution log would be empty.
#[cfg(feature = "bazel")]
pub(crate) fn verb_executes_actions(verb: &str) -> bool {
    matches!(verb.trim(), "build" | "test" | "run" | "coverage")
}

#[cfg(feature = "bazel")]
// A command's final position is only known at generation time after expanding
// conditional branches, loops and spreads. Only interpolate our own flag text.
fn bazel_runtime_flag_suffix(
    verb: &str,
    config: BazelCodegenConfig,
    index: &TokenStream2,
) -> Option<TokenStream2> {
    if !verb_supports_bep_capture(verb) {
        return None;
    }
    let mut flags = Vec::new();
    if config.use_buildkite_job_invocation_id {
        flags.push(BAZEL_INVOCATION_ID_FLAG);
    }
    if config.set_build_event_binary_file_path {
        flags.push(
            "--build_event_binary_file=$$BUILDKITE_BUILD_PATH/bep/$$BUILDKITE_JOB_ID/bep-{0}.pb",
        );
    }
    if config.set_execution_log_compact_file_path && verb_executes_actions(verb) {
        flags.push("--execution_log_compact_file=$$BUILDKITE_BUILD_PATH/bep/$$BUILDKITE_JOB_ID/exec-{0}.log");
    }
    if flags.is_empty() {
        return None;
    }
    let template = flags.join(" ");
    Some(if template.contains("{0}") {
        quote! { format!(#template, #index) }
    } else {
        quote! { #template.to_string() }
    })
}

#[derive(Clone)]
pub(crate) struct CommandValue(pub(crate) CommandSource);

impl CommandValue {
    pub(crate) fn from_cmd(cmd: CmdExpr) -> Self {
        Self(CommandSource::Shell(cmd))
    }

    pub(crate) fn from_runtime(expr: syn::Expr) -> Self {
        Self(CommandSource::Runtime(expr))
    }

    pub(crate) fn from_spread(expr: syn::Expr, span: proc_macro2::Span) -> Self {
        Self(CommandSource::Spread(expr, span))
    }

    #[cfg(feature = "bazel")]
    pub(crate) fn from_bazel(bazel: BazelExpr) -> Self {
        Self(CommandSource::Bazel(bazel))
    }

    #[cfg(feature = "bazel")]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_dynamic_bazel_with_overrides(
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
    pub(crate) fn get_command_string(&self) -> String {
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
    pub(crate) fn get_command_name(&self) -> String {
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
    pub(crate) fn get_undefined_vars(&self) -> &[String] {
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
    pub(crate) fn span(&self) -> proc_macro2::Span {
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
    pub(crate) fn is_bazel(&self) -> bool {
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
    pub(crate) fn is_runtime(&self) -> bool {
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
    pub(crate) fn bazel_verb(&self) -> Option<&str> {
        match &self.0 {
            CommandSource::Shell(_) | CommandSource::Runtime(_) | CommandSource::Spread(..) => None,
            CommandSource::Bazel(bazel) => Some(&bazel.verb),
            CommandSource::DynamicBazel { base_cmd, .. } => Some(base_cmd.trim()),
        }
    }

    #[cfg(feature = "bazel")]
    pub(crate) fn to_bazel_tokens_with_validation(
        &self,
        position: TokenStream2,
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        match &self.0 {
            CommandSource::Bazel(bazel) => {
                let verb = &bazel.verb;
                let effective = bazel.bep_overrides.apply(bazel_config);
                let cmd_string =
                    if let Some(suffix) = bazel_runtime_flag_suffix(verb, effective, &position) {
                        let words: Vec<_> = bazel.command.split_whitespace().collect();
                        let split = words
                            .iter()
                            .position(|word| *word == "--")
                            .unwrap_or(words.len());
                        let (before, after) = words.split_at(split);
                        let before = before.join(" ");
                        let after = if after.is_empty() {
                            String::new()
                        } else {
                            format!(" {}", after.join(" "))
                        };
                        quote! { format!("bazel {} {}{}", #before, #suffix, #after) }
                    } else {
                        let cmd = format!("bazel {}", bazel.command);
                        quote! { #cmd.to_string() }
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
                    quote! { #cmd_string }
                } else {
                    quote! {
                        {
                            ::rust_buildkite::validation::validate_targets(#targets_str);
                            ::rust_buildkite::validation::validate_flags_str(#verb, #flags_str);
                            #cmd_string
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
                // Each invocation is scoped to its own generated block.
                let flags_var = "__flags";
                let target_var = "__target";

                let (flags_validation, flags_tokens) = if !dynamic_flags.is_empty() {
                    let flags_ident = syn::Ident::new(flags_var, proc_macro2::Span::call_site());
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
                            dv.to_tokens_with_flags_validation(verb, flags_var)
                        }
                        Some(dv) => {
                            let extra_joined = extra_flags.join(" ");
                            let flags_ident =
                                syn::Ident::new(flags_var, proc_macro2::Span::call_site());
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
                                syn::Ident::new(flags_var, proc_macro2::Span::call_site());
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
                            syn::Ident::new(target_var, proc_macro2::Span::call_site());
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
                            syn::Ident::new(target_var, proc_macro2::Span::call_site());
                        (
                            quote! {
                                let #target_ident: String = (#inner).to_string();
                            },
                            quote! { #target_ident },
                        )
                    }
                    Some(dv) => dv.to_tokens_with_target_validation(target_var),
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

                let args_var = syn::Ident::new("__args", proc_macro2::Span::mixed_site());
                let startup_joined = startup_flags.join(" ");
                let bep_suffix = bazel_runtime_flag_suffix(verb, effective, &position)
                    .unwrap_or_else(|| quote!(String::new()));
                let base = quote! {
                    {
                        #flags_validation
                        #target_validation
                        let #args_var = #args_tokens;
                        let __capture = #bep_suffix;
                        let __parts: [&str; 7] = [
                            "bazel",
                            #startup_joined,
                            #verb,
                            (#flags_tokens).as_ref(),
                            __capture.as_str(),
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

    pub(crate) fn to_shell_tokens_with_validation(&self) -> TokenStream2 {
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

/// Command-scoped environment specification for `cmd!(..., env: ...)` and `bazel!(..., env: ...)`.
#[derive(Clone)]
pub(crate) enum CmdEnvSpec {
    /// Named `CmdEnv` expression, e.g. `env: DEV_CI_S3`.
    Expr(syn::Expr),
    /// Inline `{ unset: [...], set: { KEY: "val", ... } }`.
    Inline {
        unset: Vec<LitStr>,
        set: Vec<(String, DynamicValue)>,
    },
}

impl CmdEnvSpec {
    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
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

    pub(crate) fn defined_var_names(&self) -> Vec<&str> {
        match self {
            Self::Expr(_) => Vec::new(),
            Self::Inline { set, .. } => set.iter().map(|(k, _)| k.as_str()).collect(),
        }
    }

    pub(crate) fn wrap_tokens(&self, base_cmd: TokenStream2, is_bazel: bool) -> TokenStream2 {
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

pub(crate) struct CmdMacroInput {
    pub(crate) command: LitStr,
    pub(crate) env: Option<CmdEnvSpec>,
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
pub(crate) struct CmdExpr {
    /// The command string
    pub(crate) command: String,
    /// The first command name (for allowlist validation)
    pub(crate) command_name: String,
    /// Variables that bashrs flagged as undefined (SC2154)
    /// These need to be validated against pipeline env/expect_env
    pub(crate) undefined_vars: Vec<String>,
    /// Span for error reporting
    pub(crate) span: proc_macro2::Span,
    /// Optional command-scoped environment (`env: ...`).
    pub(crate) env: Option<CmdEnvSpec>,
}

impl CmdExpr {
    /// Parse a command from a string literal and validate with bashrs.
    /// Path existence is validated separately at pipeline level with expect_paths context.
    pub(crate) fn from_lit_str(lit: &LitStr) -> Result<Self> {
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

    pub(crate) fn with_env(mut self, env: Option<CmdEnvSpec>) -> Self {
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
    pub(crate) fn unescape_buildkite_vars(command: &str) -> (String, HashSet<String>) {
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
    pub(crate) fn validate_path_exists(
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
    pub(crate) fn to_tokens(&self) -> TokenStream2 {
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

#[cfg(feature = "bazel")]
pub(crate) struct BazelMacroInput {
    pub(crate) command: LitStr,
    pub(crate) validate_targets: bool,
    pub(crate) dry_run: bool,
    pub(crate) custom_verbs: Vec<String>,
    pub(crate) env: Option<CmdEnvSpec>,
}

#[cfg(feature = "bazel")]
impl BazelMacroInput {
    pub(crate) fn parse_with_default_validate(
        input: ParseStream,
        default_validate: bool,
    ) -> Result<Self> {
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

    pub(crate) fn parse_embedded(input: ParseStream) -> Result<Self> {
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
pub(crate) struct BazelExpr {
    /// The full command string (without "bazel" prefix)
    pub(crate) command: String,
    /// The verb (build, test, run, etc.)
    pub(crate) verb: String,
    /// Undefined shell variables found in the command
    pub(crate) undefined_vars: Vec<String>,
    /// Source span for error reporting
    pub(crate) span: proc_macro2::Span,
    /// Per-call overrides for BEP-capture flag injection.
    /// Default = inherit from the pipeline-level config.
    pub(crate) bep_overrides: BazelBepOverrides,
    /// Optional command-scoped environment (`env: ...`).
    pub(crate) env: Option<CmdEnvSpec>,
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

    pub(crate) fn from_lit_str(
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

    pub(crate) fn with_env(mut self, env: Option<CmdEnvSpec>) -> Self {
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

    pub(crate) fn with_bep_overrides(mut self, overrides: BazelBepOverrides) -> Self {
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

    pub(crate) fn to_tokens(&self) -> TokenStream2 {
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
