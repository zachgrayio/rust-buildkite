use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use std::collections::HashSet;
use syn::{
    Error, Ident, LitStr, Result, Token, braced, bracketed,
    parse::{Parse, ParseStream, Parser},
};

use crate::cmd::{BazelCodegenConfig, CmdExpr};
use crate::cron;
use crate::env::{
    discover_host_env_vars, discover_host_path_commands, expand_known_env_list,
    should_skip_comptime_validation, strip_raw_ident,
};
use crate::fields::{CacheConfig, FieldDef, TimeoutValue};
use crate::step_def::StepDef;
use crate::steps::CommandStepDef;
use crate::value::{DynamicValue, IfChangedValue, NestedValue, PluginConfigValue};

pub(crate) struct SingleFieldDef(pub(crate) FieldDef);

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
    pub(crate) fn generate(&self) -> Result<TokenStream2> {
        Ok(self.0.to_tokens_inner())
    }
}

pub(crate) struct SingleStepDef(pub(crate) PipelineDef);

impl Parse for SingleStepDef {
    fn parse(input: ParseStream) -> Result<Self> {
        Ok(Self(PipelineDef::parse_inner(input, true)?))
    }
}

impl SingleStepDef {
    pub(crate) fn generate(&self) -> Result<TokenStream2> {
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

pub(crate) struct StepsFragmentDef(pub(crate) PipelineDef);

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

pub(crate) struct UploadGateDef {
    pub(crate) span: proc_macro2::Span,
    pub(crate) command: syn::Expr,
    pub(crate) status: syn::Expr,
    pub(crate) reuse_step: Option<syn::Expr>,
    pub(crate) on_reuse_failure: Option<syn::Expr>,
    pub(crate) on_upload_failure: Option<syn::Expr>,
    pub(crate) check_label: Option<syn::Expr>,
}

impl UploadGateDef {
    pub(crate) fn parse_braced(span: proc_macro2::Span, input: ParseStream) -> Result<Self> {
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

    pub(crate) fn to_tokens(&self) -> TokenStream2 {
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
    pub(crate) fn generate(&self) -> Result<TokenStream2> {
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

pub(crate) enum ExpectEnvItem {
    Literal(String),
    ConstRef(syn::Path),
}

#[derive(Clone)]
pub(crate) enum NotifyValue {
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
    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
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

    pub(crate) fn parse_optional_if(content: ParseStream) -> Result<Option<String>> {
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

    pub(crate) fn to_tokens(&self) -> TokenStream2 {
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
pub(crate) enum SecretsValue {
    Array(Vec<String>),
    Object(Vec<(String, String)>),
}

pub(crate) struct PipelineDef {
    pub(crate) allowed_commands: Option<Vec<(String, proc_macro2::Span)>>,
    pub(crate) additional_commands: Vec<String>,
    pub(crate) expect_paths: Vec<String>,
    pub(crate) expect_env: Option<Vec<ExpectEnvItem>>,
    /// Custom Bazel verbs to allow (enables bazel_<verb> shorthand macros)
    #[cfg(feature = "bazel")]
    #[allow(dead_code)]
    pub(crate) custom_verbs: Vec<String>,
    pub(crate) env: Option<Vec<(Ident, LitStr)>>,
    pub(crate) steps: Vec<StepDef>,
    pub(crate) crons: Vec<cron::CronDef>,
    pub(crate) agents: Vec<(String, String)>,
    pub(crate) notify: Vec<NotifyValue>,
    pub(crate) image: Option<String>,
    pub(crate) secrets: Option<SecretsValue>,
    pub(crate) priority: Option<i64>,
    pub(crate) default_plugins: Vec<PluginConfigValue>,
    pub(crate) bazel_codegen_config: BazelCodegenConfig,
    pub(crate) upload_group: Option<(proc_macro2::Span, syn::Expr)>,
    pub(crate) upload_gate: Option<UploadGateDef>,
}

/// Parses the contents of a `steps: [...]` list.
pub(crate) fn parse_steps(content: ParseStream, custom_verbs: &[String]) -> Result<Vec<StepDef>> {
    let mut steps = Vec::new();
    while !content.is_empty() {
        steps.push(StepDef::parse_with_custom_verbs(content, custom_verbs)?);
        if content.peek(Token![,]) {
            content.parse::<Token![,]>()?;
        }
    }
    Ok(steps)
}

impl Parse for PipelineDef {
    fn parse(input: ParseStream) -> Result<Self> {
        Self::parse_inner(input, false)
    }
}

impl PipelineDef {
    pub(crate) fn parse_inner(input: ParseStream, allow_bare_step: bool) -> Result<Self> {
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
        resolve_presets(&mut steps, &presets)?;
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
/// A step's own attributes win. `env` merges key-wise; other fields are inherited whole.
#[derive(Clone, Default)]
pub(crate) struct PresetDef {
    pub(crate) env: Vec<(String, DynamicValue)>,
    pub(crate) cache: Option<CacheConfig>,
    pub(crate) timeout_in_minutes: Option<syn::LitInt>,
    pub(crate) if_changed: Option<IfChangedValue>,
}

impl PresetDef {
    pub(crate) fn parse(input: ParseStream) -> Result<Self> {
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
                "if_changed" => preset.if_changed = Some(IfChangedValue::parse(input)?),
                "timeout_in_minutes" => preset.timeout_in_minutes = Some(input.parse()?),
                other => {
                    return Err(Error::new(
                        key.span(),
                        format!(
                            "unknown preset field `{other}`; expected `env`, `cache`, `if_changed` or `timeout_in_minutes`"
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

fn resolve_presets(
    steps: &mut [StepDef],
    presets: &std::collections::HashMap<String, PresetDef>,
) -> Result<()> {
    for step in steps {
        match step {
            StepDef::Command(command) => resolve_preset(command, presets)?,
            StepDef::Group(group) => resolve_presets(&mut group.steps, presets)?,
            StepDef::Conditional {
                then_steps,
                else_steps,
                ..
            } => {
                resolve_presets(then_steps, presets)?;
                resolve_presets(else_steps, presets)?;
            }
            StepDef::ForLoop { body, .. } => resolve_presets(body, presets)?,
            _ => {}
        }
    }
    Ok(())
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
    if step.if_changed.is_none() {
        step.if_changed = preset.if_changed.clone();
    }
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
    pub(crate) fn reject_upload_only_fields(&self) -> Result<()> {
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

    pub(crate) fn generate(&self) -> Result<TokenStream2> {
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

    pub(crate) fn generate_fragment(&self) -> Result<TokenStream2> {
        self.reject_upload_only_fields()?;
        let names = self.allowed_command_names();
        let allowed: HashSet<&str> = names.iter().map(String::as_str).collect();
        self.generate_pipeline(&self.steps, &allowed, false)
    }

    pub(crate) fn generate_inline_upload(&self) -> Result<TokenStream2> {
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
    pub(crate) fn allowed_command_names(&self) -> HashSet<String> {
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
    pub(crate) fn cron_registrations(&self, allowed: &HashSet<&str>) -> Result<Vec<TokenStream2>> {
        cron::reject_duplicate_keys(&self.crons)?;
        self.crons
            .iter()
            .map(|cron| {
                Ok(cron.registration(&self.generate_pipeline(&cron.steps, allowed, true)?))
            })
            .collect()
    }

    pub(crate) fn collect_static_keys(steps: &[StepDef], keys: &mut HashSet<String>) -> Result<()> {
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

    pub(crate) fn visit_steps_try<F>(
        steps: &[StepDef],
        recurse_groups: bool,
        f: &mut F,
    ) -> Result<()>
    where
        F: FnMut(&StepDef) -> Result<()>,
    {
        for step in steps {
            f(step)?;
            match step {
                StepDef::Group(group) if recurse_groups => {
                    Self::visit_steps_try(&group.steps, recurse_groups, f)?;
                }
                StepDef::Conditional {
                    then_steps,
                    else_steps,
                    ..
                } => {
                    Self::visit_steps_try(then_steps, recurse_groups, f)?;
                    Self::visit_steps_try(else_steps, recurse_groups, f)?;
                }
                StepDef::ForLoop { body, .. } => {
                    Self::visit_steps_try(body, recurse_groups, f)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn visit_command_steps_try<F>(steps: &[StepDef], mut f: F) -> Result<()>
    where
        F: FnMut(&CommandStepDef) -> Result<()>,
    {
        Self::visit_steps_try(steps, true, &mut |step| {
            if let StepDef::Command(cmd_step) = step {
                f(cmd_step)?;
            }
            Ok(())
        })
    }

    pub(crate) fn has_splice(steps: &[StepDef]) -> bool {
        let mut found = false;
        let _ = Self::visit_steps_try(steps, true, &mut |step| {
            if matches!(step, StepDef::Splice(_)) {
                found = true;
            }
            Ok(())
        });
        found
    }

    pub(crate) fn validate_static_depends_on(
        steps: &[StepDef],
        keys: &HashSet<String>,
    ) -> Result<()> {
        Self::visit_steps_try(steps, false, &mut |step| {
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
            Ok(())
        })
    }

    pub(crate) fn generate_pipeline(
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
    pub(crate) fn validate_commands(steps: &[StepDef], allowed: &HashSet<&str>) -> Result<()> {
        if should_skip_comptime_validation() {
            return Ok(());
        }
        Self::visit_command_steps_try(steps, |cmd_step| {
            for (cmd_name, span) in cmd_step.get_command_names() {
                // Skip path-based commands - they're validated by validate_paths()
                // Paths start with /, ./ or contain / (relative paths like dir/script.sh)
                if cmd_name.starts_with('/') || cmd_name.starts_with("./") || cmd_name.contains('/')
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
            Ok(())
        })
    }

    /// Validate that path-based commands (./script.sh, /usr/bin/env, dir/script.sh) exist at compile time.
    /// Paths in allow_missing are skipped (for runtime-only paths).
    pub(crate) fn validate_paths(steps: &[StepDef], allow_missing: &[&str]) -> Result<()> {
        if should_skip_comptime_validation() {
            return Ok(());
        }
        Self::visit_command_steps_try(steps, |cmd_step| {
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
            Ok(())
        })
    }

    /// Validate that environment variables used in commands are defined.
    /// Variables must be explicitly defined in: pipeline env block, step env, or expect_env list.
    /// If expect_env is not specified, defaults to host environment variables.
    pub(crate) fn validate_env_vars(&self, steps: &[StepDef]) -> Result<()> {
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

    pub(crate) fn validate_env_vars_in_steps(
        steps: &[StepDef],
        allowed: &HashSet<String>,
    ) -> Result<()> {
        Self::visit_command_steps_try(steps, |cmd_step| {
            let mut step_allowed = allowed.clone();
            for (name, _) in &cmd_step.env {
                step_allowed.insert(name.clone());
            }

            for cmd_value in cmd_step.commands.leaves() {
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
            Ok(())
        })
    }

    pub(crate) fn collect_used_env_vars(&self, steps: &[StepDef]) -> HashSet<String> {
        let mut allowed: HashSet<String> = HashSet::new();
        if let Some(env_vars) = &self.env {
            for (name, _) in env_vars {
                allowed.insert(name.to_string());
            }
        }

        let mut used = HashSet::new();
        let _ = Self::visit_command_steps_try(steps, |cmd_step| {
            let mut step_allowed = allowed.clone();
            for (name, _) in &cmd_step.env {
                step_allowed.insert(name.clone());
            }
            for cmd_value in cmd_step.commands.leaves() {
                for var in cmd_value.get_undefined_vars() {
                    if !step_allowed.contains(var) {
                        used.insert(var.clone());
                    }
                }
            }
            Ok(())
        });
        used
    }
}
