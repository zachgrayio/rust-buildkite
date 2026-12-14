use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::LitStr;

#[cfg(feature = "bazel")]
use crate::cmd::BazelExpr;
use crate::cmd::{BazelCodegenConfig, CmdExpr, CommandSource, CommandValue};
use crate::fields::{
    ArtifactPathEntry, CacheConfig, ConcurrencyValue, DependsOnEntry, FieldDef, RetryConfig,
    SkipValue, SoftFailDef, TimeoutValue,
};
use crate::step_def::StepDef;
use crate::value::{
    DynamicValue, IfChangedValue, KeyValue, NestedValue, PluginConfigValue, if_changed_tokens,
};

#[derive(Default)]
pub(crate) struct WaitStepDef {
    pub(crate) continue_on_failure: bool,
    pub(crate) depends_on: Vec<(String, proc_macro2::Span)>,
    pub(crate) if_condition: Option<String>,
}

impl WaitStepDef {
    pub(crate) fn to_tokens_inner(&self) -> TokenStream2 {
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

    pub(crate) fn to_group_step_tokens(&self) -> TokenStream2 {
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

#[derive(Default)]
pub(crate) struct CommandStepDef {
    pub(crate) commands: Vec<CommandValue>,
    pub(crate) runtime_commands: Option<syn::Expr>,
    pub(crate) label: Option<syn::Expr>,
    pub(crate) key: Option<KeyValue>,
    pub(crate) depends_on: Vec<DependsOnEntry>,
    pub(crate) explicit_empty_depends_on: bool,
    pub(crate) env: Vec<(String, DynamicValue)>,
    pub(crate) timeout_in_minutes: Option<TimeoutValue>,
    pub(crate) soft_fail: SoftFailDef,
    pub(crate) parallelism: Option<syn::LitInt>,
    pub(crate) artifact_paths: Vec<ArtifactPathEntry>,
    pub(crate) agents: Vec<(String, DynamicValue)>,
    pub(crate) branches: Vec<LitStr>,
    pub(crate) if_condition: Option<DynamicValue>,
    pub(crate) cache: Option<CacheConfig>,
    pub(crate) retry: Option<RetryConfig>,
    pub(crate) plugins: Vec<PluginConfigValue>,
    pub(crate) extra_plugins: Vec<PluginConfigValue>,
    /// Skip `default_plugins` for this step only. A host-only step — an image build that
    /// needs the agent's own Docker daemon, say — cannot run inside the default `docker`
    /// plugin, and nothing else in the macro can express that.
    pub(crate) no_default_plugins: bool,
    /// Name of a `presets:` entry whose `env`, `cache` and `timeout_in_minutes` this
    /// step inherits, with its own attributes winning.
    pub(crate) preset: Option<LitStr>,
    /// Glob(s) that skip this step when no changed file matches; agent-applied at upload.
    pub(crate) if_changed: Option<IfChangedValue>,
    pub(crate) notify: Vec<NestedValue>,
    pub(crate) matrix: Option<NestedValue>,
    pub(crate) concurrency: Option<ConcurrencyValue>,
    pub(crate) concurrency_group: Option<DynamicValue>,
    pub(crate) skip: Option<SkipValue>,
    pub(crate) priority: Option<syn::LitInt>,
    pub(crate) allow_dependency_failure: bool,
}

impl CommandStepDef {
    pub(crate) fn new_with_cmd(cmd_expr: CmdExpr) -> Self {
        Self {
            commands: vec![CommandValue::from_cmd(cmd_expr)],
            ..Self::default()
        }
    }

    #[cfg(feature = "bazel")]
    pub(crate) fn new_with_bazel(bazel_expr: BazelExpr) -> Self {
        Self {
            commands: vec![CommandValue::from_bazel(bazel_expr)],
            ..Self::default()
        }
    }

    pub(crate) fn new_empty() -> Self {
        Self::default()
    }

    pub(crate) fn get_command_names(&self) -> Vec<(String, proc_macro2::Span)> {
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

    pub(crate) fn command_tokens_with_bazel_config(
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

    pub(crate) fn depends_on_tokens(&self) -> TokenStream2 {
        DependsOnEntry::list_tokens(&self.depends_on, self.explicit_empty_depends_on)
    }

    pub(crate) fn timeout_tokens(&self) -> TokenStream2 {
        self.timeout_in_minutes
            .as_ref()
            .map(TimeoutValue::to_tokens)
            .unwrap_or_default()
    }

    pub(crate) fn concurrency_tokens(&self) -> TokenStream2 {
        self.concurrency
            .as_ref()
            .map(ConcurrencyValue::to_tokens)
            .unwrap_or_default()
    }

    pub(crate) fn plugins_tokens(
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

    pub(crate) fn if_tokens(&self) -> TokenStream2 {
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

    pub(crate) fn concurrency_group_tokens(&self) -> TokenStream2 {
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

    pub(crate) fn artifact_paths_tokens(&self) -> TokenStream2 {
        ArtifactPathEntry::list_tokens(&self.artifact_paths)
    }

    /// Embeds this step as a serde_json::Value for use in another plugins' config,
    /// reusing the normal step codegen and unwrapping its step wrapper.
    pub(crate) fn to_embedded_json_tokens(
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

    pub(crate) fn to_tokens_with_default_plugins_and_bazel_config(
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

    /// Generate tokens for GroupStepsItem::CommandStep with default plugins
    pub(crate) fn to_group_step_tokens_with_default_plugins_and_bazel_config(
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

pub(crate) struct BlockStepDef {
    pub(crate) prompt: Option<DynamicValue>,
    pub(crate) key: Option<KeyValue>,
    pub(crate) depends_on: Vec<DependsOnEntry>,
    pub(crate) explicit_empty_depends_on: bool,
    pub(crate) fields: Vec<FieldDef>,
    pub(crate) allowed_teams: Vec<String>,
    pub(crate) blocked_state: Option<String>,
    pub(crate) branches: Vec<LitStr>,
    pub(crate) if_condition: Option<LitStr>,
    pub(crate) prompt_text: Option<DynamicValue>,
    pub(crate) allow_dependency_failure: bool,
}

impl BlockStepDef {
    pub(crate) fn new(prompt: DynamicValue) -> Self {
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

    pub(crate) fn new_empty() -> Self {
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

    pub(crate) fn build_step_tokens(&self) -> TokenStream2 {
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

    pub(crate) fn to_tokens_inner(&self) -> TokenStream2 {
        let step = self.build_step_tokens();
        quote! {
            ::rust_buildkite::PipelineStepsItem::BlockStep(#step)
        }
    }

    pub(crate) fn to_group_step_tokens(&self) -> TokenStream2 {
        let step = self.build_step_tokens();
        quote! {
            ::rust_buildkite::GroupStepsItem::BlockStep(#step)
        }
    }
}

pub(crate) struct InputStepDef {
    pub(crate) prompt: Option<LitStr>,
    pub(crate) key: Option<KeyValue>,
    pub(crate) depends_on: Vec<(String, proc_macro2::Span)>,
    pub(crate) fields: Vec<FieldDef>,
    pub(crate) allowed_teams: Vec<String>,
    pub(crate) blocked_state: Option<String>,
    pub(crate) branches: Vec<LitStr>,
    pub(crate) if_condition: Option<LitStr>,
    pub(crate) prompt_text: Option<LitStr>,
    pub(crate) allow_dependency_failure: bool,
}

impl InputStepDef {
    pub(crate) fn new(prompt: LitStr) -> Self {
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

    pub(crate) fn new_empty() -> Self {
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

    pub(crate) fn to_tokens_inner(&self) -> TokenStream2 {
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

    pub(crate) fn to_group_step_tokens(&self) -> TokenStream2 {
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

pub(crate) struct TriggerStepDef {
    pub(crate) pipeline: Option<LitStr>,
    pub(crate) label: Option<syn::Expr>,
    pub(crate) key: Option<KeyValue>,
    pub(crate) depends_on: Vec<(String, proc_macro2::Span)>,
    pub(crate) async_trigger: bool,
    pub(crate) build: Option<TriggerBuildConfig>,
    pub(crate) branches: Vec<LitStr>,
    pub(crate) if_condition: Option<LitStr>,
    pub(crate) skip: Option<SkipValue>,
    pub(crate) soft_fail: bool,
    pub(crate) allow_dependency_failure: bool,
}

/// Build configuration for trigger step
#[derive(Clone, Default)]
pub(crate) struct TriggerBuildConfig {
    pub(crate) branch: Option<String>,
    pub(crate) commit: Option<String>,
    pub(crate) message: Option<String>,
    pub(crate) env: Vec<(String, String)>,
    pub(crate) meta_data: Vec<(String, String)>,
}

impl TriggerStepDef {
    pub(crate) fn new(pipeline: LitStr) -> Self {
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

    pub(crate) fn new_empty() -> Self {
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

    pub(crate) fn to_tokens_inner(&self) -> TokenStream2 {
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

    pub(crate) fn to_group_step_tokens(&self) -> TokenStream2 {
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

pub(crate) struct GroupStepDef {
    pub(crate) label: Option<syn::Expr>,
    pub(crate) key: Option<KeyValue>,
    pub(crate) depends_on: Vec<DependsOnEntry>,
    pub(crate) steps: Vec<StepDef>,
    pub(crate) if_condition: Option<LitStr>,
    pub(crate) skip: Option<SkipValue>,
    pub(crate) notify: Vec<NestedValue>,
    pub(crate) allow_dependency_failure: bool,
}

impl GroupStepDef {
    pub(crate) fn new(label: syn::Expr) -> Self {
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

    pub(crate) fn new_empty() -> Self {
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

    /// Generate tokens with default plugins applied to nested steps
    pub(crate) fn to_tokens_with_default_plugins_and_bazel_config(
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
