use proc_macro2::TokenStream as TokenStream2;
use quote::{ToTokens, quote};
use syn::{
    Error, Ident, LitStr, Result, Token, braced, bracketed,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
};

use crate::buildkite_conditional;
#[cfg(feature = "bazel")]
use crate::cmd::{
    BazelArgItem, BazelBepOverrides, BazelExpr, BazelFlagItem, BazelMacroInput, CmdEnvSpec,
    CommandSource,
};
use crate::cmd::{BazelCodegenConfig, CmdExpr, CmdMacroInput, CommandValue};
use crate::env::strip_raw_ident;
use crate::fields::{
    ArtifactPathEntry, CacheConfig, ConcurrencyValue, DependsOnEntry, FieldDef, RetryConfig,
    SkipValue, SoftFailDef, TimeoutValue,
};
use crate::pipeline::parse_steps;
use crate::steps::{
    BlockStepDef, CommandStepDef, GroupStepDef, InputStepDef, TriggerBuildConfig, TriggerStepDef,
    WaitStepDef,
};
use crate::value::{DynamicValue, IfChangedValue, KeyValue, NestedValue, PluginConfigValue};
#[cfg(feature = "bazel")]
use crate::{bazel, targets};

/// Individual step definition
#[allow(clippy::large_enum_variant)]
pub(crate) enum StepDef {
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
    pub(crate) fn parse_control_or_splice(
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

    pub(crate) fn parse_with_custom_verbs(
        input: ParseStream,
        custom_verbs: &[String],
    ) -> Result<Self> {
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
            #[cfg(feature = "bazel")]
            "bazel_command" => {
                Self::parse_bazel_command_step(input, None, ident.span(), custom_verbs)
            }
            #[cfg(feature = "bazel")]
            "bazel_build" => {
                Self::parse_bazel_command_step(input, Some("build"), ident.span(), custom_verbs)
            }
            #[cfg(feature = "bazel")]
            "bazel_test" => {
                Self::parse_bazel_command_step(input, Some("test"), ident.span(), custom_verbs)
            }
            #[cfg(feature = "bazel")]
            "bazel_run" => {
                Self::parse_bazel_command_step(input, Some("run"), ident.span(), custom_verbs)
            }
            #[cfg(feature = "bazel")]
            "bazel_query" => {
                Self::parse_bazel_command_step(input, Some("query"), ident.span(), custom_verbs)
            }
            #[cfg(feature = "bazel")]
            "bazel_cquery" => {
                Self::parse_bazel_command_step(input, Some("cquery"), ident.span(), custom_verbs)
            }
            #[cfg(feature = "bazel")]
            "bazel_aquery" => {
                Self::parse_bazel_command_step(input, Some("aquery"), ident.span(), custom_verbs)
            }
            #[cfg(feature = "bazel")]
            "bazel_coverage" => {
                Self::parse_bazel_command_step(input, Some("coverage"), ident.span(), custom_verbs)
            }
            #[cfg(feature = "bazel")]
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
            other => {
                #[cfg(feature = "bazel")]
                let expected = "command, wait, block, input, trigger, group, bazel_command, bazel_build, bazel_test, bazel_run";
                #[cfg(not(feature = "bazel"))]
                let expected = "command, wait, block, input, trigger, group";
                Err(Error::new(
                    ident.span(),
                    format!("unknown step type: '{other}'. Expected: {expected}"),
                ))
            }
        }
    }

    pub(crate) fn get_key(&self) -> Option<(String, proc_macro2::Span)> {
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

    pub(crate) fn get_depends_on(&self) -> Vec<(String, proc_macro2::Span)> {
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
    pub(crate) fn parse_command_object_literal(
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
    pub(crate) fn parse_structured_bazel_body(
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
                    cmd_env = Some(CmdEnvSpec::parse(cmd_content)?);
                }
                "target_patterns" | "query" => {
                    target_patterns_span = Some(cmd_field.span());
                    target_patterns = Some(DynamicValue::parse(cmd_content)?);
                }
                "target_pattern_file" => {
                    let tpf = DynamicValue::parse(cmd_content)?;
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
                        flags_value = Some(DynamicValue::parse(cmd_content)?);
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
                    BazelArgItem::parse_field(cmd_content, &mut cmd_args)?;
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

#[derive(Clone, Copy)]
enum StepTarget {
    TopLevel,
    Group,
}

#[derive(Clone, Copy)]
struct StepExpandCtx<'a> {
    default_plugins: &'a [PluginConfigValue],
    bazel_config: BazelCodegenConfig,
    target: StepTarget,
}

impl<'a> StepExpandCtx<'a> {
    fn top_level(
        default_plugins: &'a [PluginConfigValue],
        bazel_config: BazelCodegenConfig,
    ) -> Self {
        Self {
            default_plugins,
            bazel_config,
            target: StepTarget::TopLevel,
        }
    }

    fn group(default_plugins: &'a [PluginConfigValue], bazel_config: BazelCodegenConfig) -> Self {
        Self {
            default_plugins,
            bazel_config,
            target: StepTarget::Group,
        }
    }
}

impl ToTokens for StepDef {
    fn to_tokens(&self, tokens: &mut TokenStream2) {
        let ctx = StepExpandCtx::top_level(&[], BazelCodegenConfig::DEFAULT);
        tokens.extend(self.to_item_tokens(ctx));
    }
}

impl StepDef {
    fn to_item_tokens(&self, ctx: StepExpandCtx<'_>) -> TokenStream2 {
        match (self, ctx.target) {
            (StepDef::Command(c), StepTarget::TopLevel) => c
                .to_tokens_with_default_plugins_and_bazel_config(
                    ctx.default_plugins,
                    ctx.bazel_config,
                ),
            (StepDef::Command(c), StepTarget::Group) => c
                .to_group_step_tokens_with_default_plugins_and_bazel_config(
                    ctx.default_plugins,
                    ctx.bazel_config,
                ),
            (StepDef::Wait(w), StepTarget::TopLevel) => w.to_tokens_inner(),
            (StepDef::Wait(w), StepTarget::Group) => w.to_group_step_tokens(),
            (StepDef::Block(b), StepTarget::TopLevel) => b.to_tokens_inner(),
            (StepDef::Block(b), StepTarget::Group) => b.to_group_step_tokens(),
            (StepDef::Input(i), StepTarget::TopLevel) => i.to_tokens_inner(),
            (StepDef::Input(i), StepTarget::Group) => i.to_group_step_tokens(),
            (StepDef::Trigger(t), StepTarget::TopLevel) => t.to_tokens_inner(),
            (StepDef::Trigger(t), StepTarget::Group) => t.to_group_step_tokens(),
            (StepDef::Group(g), StepTarget::TopLevel) => g
                .to_tokens_with_default_plugins_and_bazel_config(
                    ctx.default_plugins,
                    ctx.bazel_config,
                ),
            (StepDef::Group(_), StepTarget::Group) => {
                quote! { compile_error!("Groups cannot be nested inside other groups") }
            }
            (StepDef::Splice(_) | StepDef::Conditional { .. } | StepDef::ForLoop { .. }, _) => {
                quote! { compile_error!("splice, if, and for are only valid inside a steps list") }
            }
        }
    }

    /// Generate tokens for this step with default plugins merged in
    pub(crate) fn to_tokens_with_default_plugins_and_bazel_config(
        &self,
        default_plugins: &[PluginConfigValue],
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        self.to_item_tokens(StepExpandCtx::top_level(default_plugins, bazel_config))
    }

    /// Emit a statement appending this step (or splice/if/for) into `__steps`.
    fn to_push_tokens(&self, ctx: StepExpandCtx<'_>) -> TokenStream2 {
        match self {
            StepDef::Splice(expr) => match ctx.target {
                StepTarget::TopLevel => quote! {
                    __steps.extend((#expr).into_iter().map(::std::convert::Into::into));
                },
                StepTarget::Group => quote! {
                    for __item in #expr {
                        __steps.push(
                            ::std::convert::TryInto::try_into(__item)
                                .expect("cannot splice a group step inside another group"),
                        );
                    }
                },
            },
            StepDef::Conditional {
                cond,
                then_steps,
                else_steps,
            } => {
                let then_stmts: Vec<TokenStream2> =
                    then_steps.iter().map(|s| s.to_push_tokens(ctx)).collect();
                if else_steps.is_empty() {
                    quote! { if #cond { #(#then_stmts)* } }
                } else {
                    let else_stmts: Vec<TokenStream2> =
                        else_steps.iter().map(|s| s.to_push_tokens(ctx)).collect();
                    quote! { if #cond { #(#then_stmts)* } else { #(#else_stmts)* } }
                }
            }
            StepDef::ForLoop { pat, iter, body } => {
                let body_stmts: Vec<TokenStream2> =
                    body.iter().map(|s| s.to_push_tokens(ctx)).collect();
                quote! { for #pat in #iter { #(#body_stmts)* } }
            }
            other => {
                let item = other.to_item_tokens(ctx);
                quote! { __steps.push(#item); }
            }
        }
    }

    /// Emit a statement appending this step (or splice/if/for) into `__steps`.
    pub(crate) fn to_push_tokens_with_default_plugins_and_bazel_config(
        &self,
        default_plugins: &[PluginConfigValue],
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        self.to_push_tokens(StepExpandCtx::top_level(default_plugins, bazel_config))
    }

    /// Emit a statement appending this step (or splice/if/for) into a group's `__steps`.
    pub(crate) fn to_group_push_tokens_with_default_plugins_and_bazel_config(
        &self,
        default_plugins: &[PluginConfigValue],
        bazel_config: BazelCodegenConfig,
    ) -> TokenStream2 {
        self.to_push_tokens(StepExpandCtx::group(default_plugins, bazel_config))
    }
}
