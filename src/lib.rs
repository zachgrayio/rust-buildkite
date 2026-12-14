//! A Rust library for the Buildkite API.
//!
//! This library provides a client for the Buildkite API with typed requests and responses.
//!
//! # Pipeline DSL
//!
//! Use the `pipeline!` macro for declarative, type-safe pipeline definitions with
//! compile-time command validation:
//!
//! ```no_run
//! use rust_buildkite::pipeline;
//!
//! let p = pipeline! {
//!     env: { CI: "true" },
//!     expect_paths: ["./deploy.sh"],
//!     steps: [
//!         command(cmd!("echo hello")).label("Say Hello").key("hello"),
//!         command(cmd!("cat README.md")).key("tests").depends_on("hello"),
//!         wait,
//!         block("Deploy?"),
//!         command(cmd!("./deploy.sh")).depends_on("tests")
//!     ]
//! };
//! ```
//!
//! # Type-Checked Commands
//!
//! All commands must use `cmd!("...")` for compile-time validation:
//!
//! - **bashrs validation**: Shell syntax and anti-patterns are checked at compile time
//! - **Allowlist validation**: By default, commands are checked against host PATH
//! - **Path validation**: `./script.sh` and `/path/to/cmd` are validated to exist
//!
//! ```no_run
//! use rust_buildkite::pipeline;
//!
//! let p = pipeline! {
//!     steps: [
//!         // Commands are validated against host PATH (the default)
//!         command(cmd!("echo install")).key("install"),
//!         command(cmd!("cargo build --release")).key("build"),
//!     ]
//! };
//! ```
//!
//! ## Custom Allowed Commands
//!
//! Override the default host PATH discovery with an explicit list:
//!
//! ```no_run
//! use rust_buildkite::pipeline;
//!
//! let p = pipeline! {
//!     // Only these commands are allowed (overrides host PATH default)
//!     allowed_commands: ["echo", "cargo"],
//!     steps: [
//!         command(cmd!("echo install")).key("install"),
//!         command(cmd!("cargo build")).key("build"),
//!     ]
//! };
//! ```
//!
//! ## Path Validation
//!
//! Path-based commands (`./script.sh`, `/usr/bin/env`) are validated to exist
//! at compile time. For paths that only exist at runtime, use `expect_paths`:
//!
//! ```no_run
//! use rust_buildkite::pipeline;
//!
//! let p = pipeline! {
//!     // Skip validation for paths that don't exist on the build machine
//!     expect_paths: ["./deploy.sh", "./scripts/setup.sh"],
//!     steps: [
//!         command(cmd!("./deploy.sh production")).key("deploy"),
//!     ]
//! };
//! ```
//!
//! # Command Validation
//!
//! By default, `pipeline!` validates commands against the host PATH at compile time.
//! You can override this with an explicit `allowed_commands` list:
//!
//! ```no_run
//! use rust_buildkite::pipeline;
//!
//! // Default: uses host PATH commands (echo, cargo, etc. must be on build machine)
//! let p = pipeline! {
//!     steps: [
//!         command(cmd!("echo install")).key("install"),
//!     ]
//! };
//!
//! // Explicit: only allow specific commands (useful for CI/CD consistency)
//! let p = pipeline! {
//!     allowed_commands: ["echo", "cargo"],
//!     steps: [
//!         command(cmd!("echo install")).key("install"),
//!     ]
//! };
//! ```
//!
//! # Conditional Expressions
//!
//! Buildkite `if` conditions are validated at compile time:
//!
//! ```no_run
//! use rust_buildkite::pipeline;
//!
//! let p = pipeline! {
//!     steps: [
//!         // Branch conditions
//!         command(cmd!("echo deploy"))
//!             .label("Deploy")
//!             .key("deploy")
//!             .r#if("build.branch == 'main'"),
//!
//!         // Regex matching
//!         command(cmd!("echo feature"))
//!             .key("feature")
//!             .r#if("build.branch =~ /^feature\\//"),
//!
//!         // Logical operators
//!         command(cmd!("echo prod"))
//!             .key("prod")
//!             .r#if("build.branch == 'main' && build.state == 'passed'"),
//!
//!         // Environment functions
//!         command(cmd!("echo ci"))
//!             .key("ci")
//!             .r#if("env('CI') == 'true'"),
//!     ]
//! };
//! ```
//!
//! Invalid conditions produce compile errors:
//! - Unknown references (e.g., `unknown.field`)
//! - Invalid regex patterns
//! - Syntax errors in expressions
//!
//! Skipping Compile-Time Validation
//!
//! For Bazel builds or other sandboxed environments where file paths aren't
//! available at compile time, set `BUILDKITE_SKIP_COMPTIME_VALIDATION=1`:

// nb: re-export required because the pipeline macro needs this for the unconstrainted raw json
// allowed in fields like env, retry, plugins, etc. maybe can clean those types up later.
pub use serde_json;

pub use rust_buildkite_macros::{
    cmd, define_pipeline, field, inline_upload, pipeline, pipeline_fragment, register, step, steps,
};

#[cfg(feature = "bazel")]
pub use rust_buildkite_macros::{
    bazel, bazel_build, bazel_query, bazel_run, bazel_test, comptime, comptime_shell, runtime,
};

#[cfg(feature = "bazel")]
pub use rust_buildkite_bep as bep;

pub use inventory;

pub mod registry;
pub use registry::*;

pub mod validation;

/// Discovers all available commands from the host machine's PATH at compile time.
///
/// Note: The `pipeline!` macro automatically uses host PATH discovery by default,
/// so you typically don't need to call this macro directly. It's provided for
/// advanced use cases where you need direct access to the host commands list.
#[allow(unused)]
#[crabtime::function]
pub fn host_path_commands() {
    use std::collections::HashSet;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let mut commands = HashSet::new();
    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(':') {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_file() {
                        if let Ok(metadata) = path.metadata() {
                            let mode = metadata.permissions().mode();
                            if mode & 0o111 != 0 {
                                if let Some(name) = path.file_name() {
                                    if let Some(name_str) = name.to_str() {
                                        commands.insert(name_str.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let mut sorted: Vec<_> = commands.into_iter().collect();
    sorted.sort();
    let items: Vec<String> = sorted
        .iter()
        .map(|s| format!("\"{}\".to_string()", s))
        .collect();

    let output = format!("vec![{}]", items.join(", "));
    crabtime::output_str!("{}", output);
}

#[allow(
    dead_code,
    clippy::derivable_impls,
    clippy::must_use_candidate,
    clippy::infallible_try_from,
    clippy::large_enum_variant
)]
mod codegen {
    include!(concat!(env!("OUT_DIR"), "/codegen.rs"));
}
pub use codegen::*;

/// Ergonomic alias for the generated Buildkite pipeline schema type.
pub type Pipeline = JsonSchemaForBuildkitePipelineConfigurationFiles;
/// Ergonomic alias for a step in a [`Pipeline`].
pub type Step = PipelineStepsItem;

impl NestedCommandStep {
    fn inner_command_step(&self) -> Option<&CommandStep> {
        self.command
            .as_ref()
            .or(self.commands.as_ref())
            .or(self.script.as_ref())
    }

    fn visit_command_steps_mut_ref(&mut self, f: &mut impl FnMut(&mut CommandStep)) {
        if let Some(cmd) = self.command.as_mut() {
            f(cmd);
        }
        if let Some(cmd) = self.commands.as_mut() {
            f(cmd);
        }
        if let Some(cmd) = self.script.as_mut() {
            f(cmd);
        }
    }
}

impl NestedWaitStep {
    fn inner_wait_step(&self) -> Option<&WaitStep> {
        self.wait.as_ref().or(self.waiter.as_ref())
    }
}

impl PipelineStepsItem {
    /// Returns this step's `key`, if set.
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::CommandStep(s) => s.key.as_deref().map(String::as_str),
            Self::NestedCommandStep(s) => s
                .inner_command_step()
                .and_then(|c| c.key.as_deref().map(String::as_str)),
            Self::GroupStep(s) => s.key.as_deref().map(String::as_str),
            Self::BlockStep(s) => s.key.as_deref().map(String::as_str),
            Self::NestedBlockStep(s) => s
                .block
                .as_ref()
                .and_then(|b| b.key.as_deref().map(String::as_str)),
            Self::InputStep(s) => s.key.as_deref().map(String::as_str),
            Self::NestedInputStep(s) => s
                .input
                .as_ref()
                .and_then(|i| i.key.as_deref().map(String::as_str)),
            Self::TriggerStep(s) => s.key.as_deref().map(String::as_str),
            Self::NestedTriggerStep(s) => s
                .trigger
                .as_ref()
                .and_then(|t| t.key.as_deref().map(String::as_str)),
            Self::WaitStep(s) => s.key.as_deref().map(String::as_str),
            Self::NestedWaitStep(s) => s
                .inner_wait_step()
                .and_then(|w| w.key.as_deref().map(String::as_str)),
            Self::StringWaitStep(_) | Self::StringBlockStep(_) | Self::StringInputStep(_) => None,
        }
    }

    /// Visits every [`CommandStep`] contained in this step (including children of a `GroupStep`
    /// and `NestedCommandStep`), calling `f` on each in order.
    pub fn visit_command_steps_mut(&mut self, mut f: impl FnMut(&mut CommandStep)) {
        self.visit_command_steps_mut_ref(&mut f);
    }

    fn visit_command_steps_mut_ref(&mut self, f: &mut impl FnMut(&mut CommandStep)) {
        match self {
            Self::CommandStep(cmd) => f(cmd),
            Self::NestedCommandStep(nested) => nested.visit_command_steps_mut_ref(f),
            Self::GroupStep(group) => {
                for child in &mut group.steps.0 {
                    child.visit_command_steps_mut_ref(f);
                }
            }
            _ => {}
        }
    }
}

impl Pipeline {
    /// Visits every [`CommandStep`] in the pipeline (top-level and inside `GroupStep`s), calling
    /// `f` on each in order.
    pub fn visit_command_steps_mut(&mut self, mut f: impl FnMut(&mut CommandStep)) {
        for step in &mut self.steps.0 {
            step.visit_command_steps_mut_ref(&mut f);
        }
    }
}

impl GroupStepsItem {
    /// Returns this group child step's `key`, if set.
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::CommandStep(s) => s.key.as_deref().map(String::as_str),
            Self::NestedCommandStep(s) => s
                .inner_command_step()
                .and_then(|c| c.key.as_deref().map(String::as_str)),
            Self::BlockStep(s) => s.key.as_deref().map(String::as_str),
            Self::NestedBlockStep(s) => s
                .block
                .as_ref()
                .and_then(|b| b.key.as_deref().map(String::as_str)),
            Self::InputStep(s) => s.key.as_deref().map(String::as_str),
            Self::NestedInputStep(s) => s
                .input
                .as_ref()
                .and_then(|i| i.key.as_deref().map(String::as_str)),
            Self::TriggerStep(s) => s.key.as_deref().map(String::as_str),
            Self::NestedTriggerStep(s) => s
                .trigger
                .as_ref()
                .and_then(|t| t.key.as_deref().map(String::as_str)),
            Self::WaitStep(s) => s.key.as_deref().map(String::as_str),
            Self::NestedWaitStep(s) => s
                .inner_wait_step()
                .and_then(|w| w.key.as_deref().map(String::as_str)),
            Self::StringWaitStep(_) | Self::StringBlockStep(_) | Self::StringInputStep(_) => None,
        }
    }

    /// Visits this item if it is a [`CommandStep`] (direct or nested).
    pub fn visit_command_steps_mut(&mut self, mut f: impl FnMut(&mut CommandStep)) {
        self.visit_command_steps_mut_ref(&mut f);
    }

    fn visit_command_steps_mut_ref(&mut self, f: &mut impl FnMut(&mut CommandStep)) {
        match self {
            Self::CommandStep(cmd) => f(cmd),
            Self::NestedCommandStep(nested) => nested.visit_command_steps_mut_ref(f),
            _ => {}
        }
    }
}

impl From<GroupStepsItem> for PipelineStepsItem {
    fn from(item: GroupStepsItem) -> Self {
        match item {
            GroupStepsItem::BlockStep(v) => Self::BlockStep(v),
            GroupStepsItem::NestedBlockStep(v) => Self::NestedBlockStep(v),
            GroupStepsItem::StringBlockStep(v) => Self::StringBlockStep(v),
            GroupStepsItem::InputStep(v) => Self::InputStep(v),
            GroupStepsItem::NestedInputStep(v) => Self::NestedInputStep(v),
            GroupStepsItem::StringInputStep(v) => Self::StringInputStep(v),
            GroupStepsItem::CommandStep(v) => Self::CommandStep(v),
            GroupStepsItem::NestedCommandStep(v) => Self::NestedCommandStep(v),
            GroupStepsItem::WaitStep(v) => Self::WaitStep(v),
            GroupStepsItem::NestedWaitStep(v) => Self::NestedWaitStep(v),
            GroupStepsItem::StringWaitStep(v) => Self::StringWaitStep(v),
            GroupStepsItem::TriggerStep(v) => Self::TriggerStep(v),
            GroupStepsItem::NestedTriggerStep(v) => Self::NestedTriggerStep(v),
        }
    }
}

impl TryFrom<PipelineStepsItem> for GroupStepsItem {
    type Error = &'static str;

    fn try_from(item: PipelineStepsItem) -> Result<Self, Self::Error> {
        match item {
            PipelineStepsItem::BlockStep(v) => Ok(Self::BlockStep(v)),
            PipelineStepsItem::NestedBlockStep(v) => Ok(Self::NestedBlockStep(v)),
            PipelineStepsItem::StringBlockStep(v) => Ok(Self::StringBlockStep(v)),
            PipelineStepsItem::InputStep(v) => Ok(Self::InputStep(v)),
            PipelineStepsItem::NestedInputStep(v) => Ok(Self::NestedInputStep(v)),
            PipelineStepsItem::StringInputStep(v) => Ok(Self::StringInputStep(v)),
            PipelineStepsItem::CommandStep(v) => Ok(Self::CommandStep(v)),
            PipelineStepsItem::NestedCommandStep(v) => Ok(Self::NestedCommandStep(v)),
            PipelineStepsItem::WaitStep(v) => Ok(Self::WaitStep(v)),
            PipelineStepsItem::NestedWaitStep(v) => Ok(Self::NestedWaitStep(v)),
            PipelineStepsItem::StringWaitStep(v) => Ok(Self::StringWaitStep(v)),
            PipelineStepsItem::TriggerStep(v) => Ok(Self::TriggerStep(v)),
            PipelineStepsItem::NestedTriggerStep(v) => Ok(Self::NestedTriggerStep(v)),
            PipelineStepsItem::GroupStep(_) => Err("nested groups are not supported by Buildkite"),
        }
    }
}

impl Env {
    /// Builds an [`Env`] map from string `(key, value)` pairs without requiring callers to
    /// construct `serde_json::Value::String` directly.
    #[must_use]
    pub fn from_strings<K, V>(pairs: impl IntoIterator<Item = (K, V)>) -> Self
    where
        K: Into<String>,
        V: Into<String>,
    {
        Self(
            pairs
                .into_iter()
                .map(|(k, v)| (k.into(), serde_json::Value::String(v.into())))
                .collect(),
        )
    }
}

pub mod cmd_env;
pub use cmd_env::CmdEnv;

#[doc(hidden)]
pub mod macro_support;

pub mod error;
pub use error::*;

pub mod graph;
pub use graph::{GraphError, validate_graph, validate_graph_structure, validate_graph_value};

pub mod upload;
pub use upload::{InlineUpload, TERMINAL_FAILURE_STATES, UploadFormat, UploadGate};

pub mod client;
pub mod services;
pub mod types;
pub mod webhook;

pub use client::{Client, ClientBuilder, Response, ResponseExt};
pub use types::*;
pub use webhook::*;

#[cfg(test)]
mod step_helper_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn key_and_visitor_handle_nested_command_aliases_and_wait_steps() {
        let mut pipeline: Pipeline = serde_json::from_value(json!({
            "steps": [
                { "commands": { "key": "nested_cmds", "commands": ["echo a"] } },
                { "script": { "key": "nested_script", "command": "echo b" } },
                { "wait": "~", "key": "wait_direct" },
                { "wait": { "key": "wait_nested" } },
                { "waiter": { "key": "waiter_nested" } },
                {
                    "group": "G",
                    "key": "grp",
                    "steps": [
                        { "commands": { "key": "grp_cmds", "commands": ["echo c"] } },
                        { "script": { "key": "grp_script", "command": "echo d" } },
                        { "wait": "~", "key": "grp_wait" },
                        { "waiter": { "key": "grp_waiter" } }
                    ]
                }
            ]
        }))
        .expect("valid pipeline");

        let top_keys: Vec<Option<&str>> = pipeline.steps.0.iter().map(Step::key).collect();
        assert_eq!(
            top_keys,
            vec![
                Some("nested_cmds"),
                Some("nested_script"),
                Some("wait_direct"),
                Some("wait_nested"),
                Some("waiter_nested"),
                Some("grp"),
            ]
        );

        let Step::GroupStep(group) = &pipeline.steps.0[5] else {
            panic!("expected group step");
        };
        let group_keys: Vec<Option<&str>> = group.steps.0.iter().map(GroupStepsItem::key).collect();
        assert_eq!(
            group_keys,
            vec![
                Some("grp_cmds"),
                Some("grp_script"),
                Some("grp_wait"),
                Some("grp_waiter"),
            ]
        );

        let mut visited = Vec::new();
        pipeline.visit_command_steps_mut(|cmd| {
            visited.push(cmd.key.as_deref().map(String::as_str).unwrap().to_string());
        });
        assert_eq!(
            visited,
            vec!["nested_cmds", "nested_script", "grp_cmds", "grp_script"]
        );
    }
}
