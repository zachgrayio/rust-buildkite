//! Declarative inline dynamic pipeline upload helpers.
//!
//! When a Buildkite step needs to conditionally upload a static sub-pipeline mid-build
//! (for example, scheduling an expensive follow-up job only when a fast gate step exits
//! with a specific status), [`InlineUpload`] lets you declare that sub-pipeline with
//! [`pipeline!`](crate::pipeline) or [`inline_upload!`](crate::inline_upload) and compile
//! it directly into a safe `buildkite-agent pipeline upload` shell command.

use crate::{
    Agents, AgentsObject, Env, GroupStep, GroupSteps, GroupStepsItem, Pipeline, PipelineSteps, Step,
};
use serde_json::Value;

/// Serialization format used for an inline pipeline upload payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadFormat {
    /// Compact single-line JSON (default; keeps embedded YAML commands compact).
    Json,
    /// Multi-line YAML.
    Yaml,
}

type JsonTransform = Box<dyn FnOnce(&mut Value)>;
type PipelineTransform = Box<dyn FnOnce(&mut Pipeline)>;

/// Buildkite step states returned by `buildkite-agent step get state` that indicate a
/// previously scheduled step ended in failure or cancellation and cannot be reused.
pub const TERMINAL_FAILURE_STATES: &[&str] = &[
    "failed",
    "timed_out",
    "expired",
    "canceled",
    "broken",
    "skipped",
    "waiting_failed",
    "blocked_failed",
    "unblocked_failed",
];

/// Condition that gates an [`InlineUpload`] on a check command's exit status and
/// optionally reuses an already-scheduled step in the same build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadGate {
    command: String,
    exit_status: i32,
    reuse_step: Option<String>,
    on_reuse_failure: Option<String>,
    on_upload_failure: Option<String>,
    check_label: Option<String>,
}

impl UploadGate {
    /// Runs `command` and triggers the inline upload only when it exits with `exit_status`.
    /// Any other exit code is propagated directly without uploading.
    #[must_use]
    pub fn on_exit(command: impl Into<String>, exit_status: i32) -> Self {
        Self {
            command: command.into(),
            exit_status,
            reuse_step: None,
            on_reuse_failure: None,
            on_upload_failure: None,
            check_label: None,
        }
    }

    /// Checks `buildkite-agent step get state --step <step_key>` before uploading.
    ///
    /// If the step already exists in a healthy state (e.g. `waiting`, `running`, `passed`),
    /// the upload is skipped and the gate exits with `exit_status`. If it is in one of
    /// [`TERMINAL_FAILURE_STATES`], `on_reuse_failure` (if set) runs and the gate exits `1`.
    #[must_use]
    pub fn reuse_step(mut self, step_key: impl Into<String>) -> Self {
        self.reuse_step = Some(step_key.into());
        self
    }

    /// Command to run (best-effort) before exiting `1` when [`Self::reuse_step`] is in a
    /// terminal failure state.
    #[must_use]
    pub fn on_reuse_failure(mut self, command: impl Into<String>) -> Self {
        self.on_reuse_failure = Some(command.into());
        self
    }

    /// Command to run (best-effort) before exiting `1` when `buildkite-agent pipeline upload`
    /// fails.
    #[must_use]
    pub fn on_upload_failure(mut self, command: impl Into<String>) -> Self {
        self.on_upload_failure = Some(command.into());
        self
    }

    /// Optional Buildkite log-group heading (`--- <label>`) printed before running `command`.
    #[must_use]
    pub fn check_label(mut self, label: impl Into<String>) -> Self {
        self.check_label = Some(label.into());
        self
    }
}

/// Builder that turns a declarative [`Pipeline`] into a `buildkite-agent pipeline upload`
/// shell command (or rendered payload for testing).
pub struct InlineUpload {
    pipeline: Pipeline,
    format: UploadFormat,
    escape_outer_interpolation: bool,
    fold_into_group: Option<String>,
    gate: Option<UploadGate>,
    pipeline_transforms: Vec<PipelineTransform>,
    transforms: Vec<JsonTransform>,
}

impl std::fmt::Debug for InlineUpload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineUpload")
            .field("pipeline", &self.pipeline)
            .field("format", &self.format)
            .field(
                "escape_outer_interpolation",
                &self.escape_outer_interpolation,
            )
            .field("fold_into_group", &self.fold_into_group)
            .field("gate", &self.gate)
            .field("pipeline_transforms_count", &self.pipeline_transforms.len())
            .field("transforms_count", &self.transforms.len())
            .finish()
    }
}

impl Pipeline {
    /// Converts this pipeline into an [`InlineUpload`] builder for mid-build dynamic upload.
    #[must_use]
    pub fn inline_upload(self) -> InlineUpload {
        InlineUpload::new(self)
    }
}

impl InlineUpload {
    /// Creates a new inline upload from a [`Pipeline`].
    ///
    /// Defaults to [`UploadFormat::Json`] with outer `$` interpolation escaping enabled
    /// (since the resulting command is typically embedded inside a parent pipeline's
    /// `command`/`commands` that will itself be uploaded by `buildkite-agent`).
    #[must_use]
    pub fn new(pipeline: Pipeline) -> Self {
        Self {
            pipeline,
            format: UploadFormat::Json,
            escape_outer_interpolation: true,
            fold_into_group: None,
            gate: None,
            pipeline_transforms: Vec::new(),
            transforms: Vec::new(),
        }
    }

    /// Gates the upload on a check command's exit status (and optional step reuse).
    #[must_use]
    pub fn on_exit(mut self, gate: UploadGate) -> Self {
        self.gate = Some(gate);
        self
    }

    /// Folds the uploaded steps into an existing Buildkite group with the given label.
    ///
    /// Buildkite merges dynamically uploaded steps into an existing group when they are
    /// wrapped in a **keyless** group with the same `group` label (reusing the parent's
    /// `key` would fail as a duplicate step key).
    #[must_use]
    pub fn in_group(mut self, label: impl Into<String>) -> Self {
        self.fold_into_group = Some(label.into());
        self
    }

    /// Inherits top-level `env` entries from `parent` without overwriting entries already
    /// set on this sub-pipeline.
    #[must_use]
    pub fn inherit_env(mut self, parent: &Pipeline) -> Self {
        if let Some(parent_env) = &parent.env {
            let child_env = self
                .pipeline
                .env
                .get_or_insert_with(|| Env(serde_json::Map::new()));
            for (k, v) in &parent_env.0 {
                child_env.0.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        self
    }

    /// Inherits top-level `agents` from `parent`.
    ///
    /// If this sub-pipeline has no `agents`, `parent.agents` is cloned directly.
    /// If both are key-value maps (`Agents::Object`), missing keys are filled in from
    /// `parent` while keeping any keys already set on the sub-pipeline.
    #[must_use]
    pub fn inherit_agents(mut self, parent: &Pipeline) -> Self {
        if let Some(parent_agents) = &parent.agents {
            match (&mut self.pipeline.agents, parent_agents) {
                (None, _) => {
                    self.pipeline.agents = Some(parent_agents.clone());
                }
                (
                    Some(Agents::Object(AgentsObject(child_map))),
                    Agents::Object(AgentsObject(parent_map)),
                ) => {
                    for (k, v) in parent_map {
                        child_map.entry(k.clone()).or_insert_with(|| v.clone());
                    }
                }
                (Some(Agents::Object(_)), Agents::List(_))
                | (Some(Agents::List(_)), Agents::Object(_) | Agents::List(_)) => {}
            }
        }
        self
    }

    /// Sets top-level `agents` on this sub-pipeline.
    #[must_use]
    pub fn with_agents(mut self, agents: Agents) -> Self {
        self.pipeline.agents = Some(agents);
        self
    }

    /// Sets top-level `env` on this sub-pipeline.
    #[must_use]
    pub fn with_env(mut self, env: Env) -> Self {
        self.pipeline.env = Some(env);
        self
    }

    /// Selects the serialization format for the uploaded payload.
    #[must_use]
    pub fn format(mut self, format: UploadFormat) -> Self {
        self.format = format;
        self
    }

    /// Serializes the uploaded payload as compact JSON.
    #[must_use]
    pub fn as_json(self) -> Self {
        self.format(UploadFormat::Json)
    }

    /// Serializes the uploaded payload as YAML.
    #[must_use]
    pub fn as_yaml(self) -> Self {
        self.format(UploadFormat::Yaml)
    }

    /// Controls whether `$` is escaped as `$$` in [`Self::command`].
    ///
    /// Enabled by default so that when the generated command is embedded inside a parent
    /// pipeline, the parent's `buildkite-agent pipeline upload` leaves `$VAR` intact for
    /// the inner upload. Set to `false` if the command will be executed directly outside
    /// a parent pipeline upload.
    #[must_use]
    pub fn escape_outer_interpolation(mut self, escape: bool) -> Self {
        self.escape_outer_interpolation = escape;
        self
    }

    /// Registers a typed post-processing transform applied to the [`Pipeline`] before
    /// serialization (useful for queue allocation, policy checks, etc.).
    #[must_use]
    pub fn transform_pipeline(mut self, f: impl FnOnce(&mut Pipeline) + 'static) -> Self {
        self.pipeline_transforms.push(Box::new(f));
        self
    }

    /// Registers a post-processing transform applied to the serialized JSON [`Value`]
    /// before final rendering (useful for queue allocation, policy checks, etc.).
    #[must_use]
    pub fn transform_json(mut self, f: impl FnOnce(&mut Value) + 'static) -> Self {
        self.transforms.push(Box::new(f));
        self
    }

    /// Consumes the builder, applies group folding and transforms, and returns the final
    /// JSON [`Value`].
    ///
    /// # Panics
    /// Panics if [`Self::in_group`] is set and the pipeline contains nested `GroupStep`s,
    /// or if serialization fails.
    #[must_use]
    pub fn to_value(mut self) -> Value {
        if let Some(label) = self.fold_into_group.take() {
            wrap_steps_in_keyless_group(&mut self.pipeline, label);
        }
        for transform in self.pipeline_transforms {
            transform(&mut self.pipeline);
        }
        let mut value =
            serde_json::to_value(&self.pipeline).expect("inline upload pipeline to json");
        for transform in self.transforms {
            transform(&mut value);
        }
        value
    }

    /// Renders the final payload string (without heredoc wrapper or `$` escaping).
    ///
    /// Useful for unit-testing the uploaded pipeline structure directly.
    ///
    /// # Panics
    /// Panics if [`Self::to_value`] or YAML serialization fails.
    #[must_use]
    pub fn render(self) -> String {
        let format = self.format;
        let value = self.to_value();
        match format {
            UploadFormat::Json => value.to_string(),
            UploadFormat::Yaml => {
                serde_yaml::to_string(&value).expect("inline upload pipeline to yaml")
            }
        }
    }

    /// Renders a shell command that pipes the payload into `buildkite-agent pipeline upload`
    /// via a single-quoted heredoc. When [`Self::on_exit`] is configured, wraps the upload in
    /// the gate check, optional step-state reuse, and failure hooks.
    ///
    /// # Panics
    /// Panics if [`Self::render`] fails.
    #[must_use]
    pub fn command(mut self) -> String {
        let escape = self.escape_outer_interpolation;
        let gate = self.gate.take();
        let rendered = self.render();
        let body = if escape {
            rendered.replace('$', "$$")
        } else {
            rendered
        };
        let body = body.trim_end_matches('\n');
        let marker = choose_heredoc_marker(body);
        let upload_cmd = format!("buildkite-agent pipeline upload <<'{marker}'\n{body}\n{marker}");

        let Some(gate) = gate else {
            return upload_cmd;
        };

        render_gated_command(&gate, &upload_cmd, escape)
    }
}

fn render_gated_command(gate: &UploadGate, upload_cmd: &str, escape_outer: bool) -> String {
    let d = if escape_outer { "$$" } else { "$" };
    let status = gate.exit_status;
    let check_cmd = &gate.command;
    let mut lines = vec!["set -uo pipefail".to_string()];

    if let Some(label) = &gate.check_label {
        let escaped = label.replace('\'', "'\\''");
        let escaped = if escape_outer {
            escaped.replace('$', "$$")
        } else {
            escaped
        };
        lines.push(format!("echo '--- {escaped}'"));
    }
    lines.push(format!("rc=0; {check_cmd} || rc={d}?"));
    lines.push(format!("if [[ {d}rc -ne {status} ]]; then exit {d}rc; fi"));

    if let Some(step_key) = &gate.reuse_step {
        let terminal = TERMINAL_FAILURE_STATES.join("|");
        let on_reuse_failure = gate
            .on_reuse_failure
            .as_deref()
            .map(|cmd| format!("\n        {cmd} || true"))
            .unwrap_or_default();
        lines.push(format!(
            "if __bk_step_state={d}(buildkite-agent step get state --step {step_key}); then\n\
             \x20   echo '--- Reuse existing step {step_key}'\n\
             \x20   case {d}__bk_step_state in {terminal})\n\
             \x20       echo \"{step_key} is {d}__bk_step_state: retry that step instead of this gate.\"{on_reuse_failure}\n\
             \x20       exit 1 ;;\n\
             \x20   esac\n\
             \x20   exit {status}\n\
             fi"
        ));
    }

    lines.push("echo '--- Upload pipeline'".to_string());
    let upload_failure_clause = match &gate.on_upload_failure {
        Some(cmd) => format!("{{ {cmd} || true; exit 1; }}"),
        None => "{ exit 1; }".to_string(),
    };
    lines.push(format!("{{\n{upload_cmd}\n}} || {upload_failure_clause}"));
    lines.push(format!("exit {status}"));
    lines.join("\n")
}

fn wrap_steps_in_keyless_group(pipeline: &mut Pipeline, label: String) {
    let steps = std::mem::take(&mut pipeline.steps.0);
    // Avoid double-wrapping if the caller already wrapped the pipeline in a single
    // keyless group with the exact same label.
    if let [Step::GroupStep(existing)] = steps.as_slice()
        && existing.key.is_none()
        && existing.group.as_deref() == Some(label.as_str())
    {
        pipeline.steps.0 = steps;
        return;
    }

    let group_items: Vec<GroupStepsItem> = steps
        .into_iter()
        .map(|step| {
            GroupStepsItem::try_from(step)
                .expect("in_group cannot wrap a pipeline that already contains a group step")
        })
        .collect();

    let group = GroupStep::try_from(
        GroupStep::builder()
            .group(Some(label))
            .steps(GroupSteps(group_items)),
    )
    .expect("valid keyless group step");

    pipeline.steps = PipelineSteps(vec![Step::GroupStep(group)]);
}

fn choose_heredoc_marker(body: &str) -> String {
    const BASE: &str = "BUILDKITE_INLINE_PIPELINE_EOF";
    if !body.contains(BASE) {
        return BASE.to_string();
    }
    let mut suffix: u64 = 1;
    loop {
        let candidate = format!("{BASE}_{suffix}");
        if !body.contains(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}
