use std::num::NonZeroU64;

use rust_buildkite::{
    CommandStepArtifactPaths, CommandStepCommand, DependsOn, DependsOnListItem, Plugins, SoftFail,
    Step, pipeline, serde_json, steps,
};

fn shared_plugins() -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({ "vault-secrets#v2.4.0": { "path": "secret/ci" } }),
        serde_json::json!({ "./.buildkite/plugins/bazel": {} }),
    ]
}

#[test]
fn commands_spread_interleaves_static_and_dynamic() {
    let middle = vec!["echo middle-1", "echo middle-2"];
    let tail: Option<&str> = Some("echo tail");

    let p = pipeline! {
        steps: [
            command {
                label: "spread commands",
                commands: [
                    cmd!("echo start"),
                    ..middle,
                    ..tail,
                    cmd!("echo end"),
                ],
            },
        ]
    };

    let Step::CommandStep(step) = &p.steps[0] else {
        panic!("expected command step");
    };
    let Some(CommandStepCommand::Array(cmds)) = &step.commands else {
        panic!("expected commands array");
    };
    assert_eq!(
        cmds,
        &vec![
            "echo start".to_string(),
            "echo middle-1".to_string(),
            "echo middle-2".to_string(),
            "echo tail".to_string(),
            "echo end".to_string(),
        ]
    );
}

#[test]
fn depends_on_spread_and_runtime_handle_empty_and_nonempty() {
    let opt_some: Option<&str> = Some("dep_b");
    let opt_none: Option<&str> = None;
    let empty_vec: Vec<String> = Vec::new();
    let group_deps = vec!["dep_a".to_string()];

    let p = pipeline! {
        steps: [
            command {
                label: "dep a",
                key: "dep_a",
                command: cmd!("echo a"),
            },
            command {
                label: "dep b",
                key: "dep_b",
                command: cmd!("echo b"),
            },
            command {
                label: "mixed",
                command: cmd!("echo mixed"),
                depends_on: ["dep_a", ..opt_some],
            },
            command {
                label: "none spread omits depends_on",
                command: cmd!("echo none"),
                depends_on: [..opt_none],
            },
            command {
                label: "runtime empty omits depends_on",
                command: cmd!("echo runtime empty"),
                depends_on: runtime!(empty_vec),
            },
            command {
                label: "explicit empty preserved",
                command: cmd!("echo explicit empty"),
                depends_on: [],
            },
            group {
                group: "grouped",
                depends_on: [..group_deps],
                steps: [
                    command {
                        label: "inner",
                        command: cmd!("echo inner"),
                    },
                ],
            },
        ]
    };

    let Step::CommandStep(mixed) = &p.steps[2] else {
        panic!("expected command step");
    };
    let Some(DependsOn::DependsOnList(list)) = &mixed.depends_on else {
        panic!("expected depends_on list");
    };
    let names: Vec<&str> = list
        .0
        .iter()
        .map(|item| match item {
            DependsOnListItem::String(s) => s.as_str(),
            _ => panic!("expected string dep"),
        })
        .collect();
    assert_eq!(names, vec!["dep_a", "dep_b"]);

    let Step::CommandStep(none_step) = &p.steps[3] else {
        panic!("expected command step");
    };
    assert!(none_step.depends_on.is_none());

    let Step::CommandStep(rt_empty) = &p.steps[4] else {
        panic!("expected command step");
    };
    assert!(rt_empty.depends_on.is_none());

    let Step::CommandStep(explicit_empty) = &p.steps[5] else {
        panic!("expected command step");
    };
    let Some(DependsOn::DependsOnList(empty_list)) = &explicit_empty.depends_on else {
        panic!("expected explicit empty depends_on list");
    };
    assert!(empty_list.0.is_empty());

    let Step::GroupStep(grp) = &p.steps[6] else {
        panic!("expected group step");
    };
    assert!(grp.depends_on.is_some());
}

#[test]
fn plugins_default_plugins_and_extra_plugins_support_spread() {
    let extra = Some(serde_json::json!({ "docker#v5.0.0": { "image": "alpine" } }));
    let none_plugin: Option<serde_json::Value> = None;

    let built_steps = steps! {
        default_plugins: [..shared_plugins()],
        steps: [
            command {
                label: "inherits default_plugins",
                command: cmd!("echo a"),
            },
            command {
                label: "extra_plugins appends",
                command: cmd!("echo b"),
                extra_plugins: [..extra],
            },
            command {
                label: "override with empty spread omits plugins",
                command: cmd!("echo c"),
                plugins: [..none_plugin],
            },
        ]
    };

    let plugin_len = |step: &Step| -> usize {
        let Step::CommandStep(cs) = step else {
            panic!("expected command step");
        };
        match &cs.plugins {
            None => 0,
            Some(Plugins::List(list)) => list.0.len(),
            Some(_) => panic!("expected plugin list"),
        }
    };

    assert_eq!(plugin_len(&built_steps[0]), 2);
    assert_eq!(plugin_len(&built_steps[1]), 3);
    assert_eq!(plugin_len(&built_steps[2]), 0);
}

#[test]
fn runtime_timeout_concurrency_soft_fail_and_artifact_paths() {
    let some_timeout: Option<u64> = Some(25);
    let no_timeout: Option<u64> = None;
    let some_concurrency: Option<u32> = Some(3);
    let no_concurrency: Option<i64> = None;
    let extra_artifacts = vec!["out/report.xml"];
    let empty_artifacts: Vec<String> = Vec::new();

    let p = pipeline! {
        steps: [
            command {
                label: "set",
                command: cmd!("echo set"),
                timeout_in_minutes: runtime!(some_timeout),
                concurrency: runtime!(some_concurrency),
                soft_fail: runtime!(true),
                artifact_paths: ["out/summary.json", ..extra_artifacts],
            },
            command {
                label: "unset",
                command: cmd!("echo unset"),
                timeout_in_minutes: runtime!(no_timeout),
                concurrency: runtime!(no_concurrency),
                soft_fail: runtime!(false),
                artifact_paths: runtime!(empty_artifacts),
            },
            command {
                label: "direct scalar",
                command: cmd!("echo direct"),
                timeout_in_minutes: runtime!(15u64),
                concurrency: runtime!(1i64),
                soft_fail: runtime!(Some(SoftFail::Boolean(true))),
            },
        ]
    };

    let Step::CommandStep(s0) = &p.steps[0] else {
        panic!("expected command step");
    };
    assert_eq!(s0.timeout_in_minutes, NonZeroU64::new(25));
    assert_eq!(s0.concurrency, Some(3));
    assert!(matches!(s0.soft_fail, Some(SoftFail::Boolean(true))));
    let Some(CommandStepArtifactPaths::Array(paths)) = &s0.artifact_paths else {
        panic!("expected artifact_paths array");
    };
    assert_eq!(
        paths,
        &vec!["out/summary.json".to_string(), "out/report.xml".to_string()]
    );

    let Step::CommandStep(s1) = &p.steps[1] else {
        panic!("expected command step");
    };
    assert_eq!(s1.timeout_in_minutes, None);
    assert_eq!(s1.concurrency, None);
    assert!(s1.soft_fail.is_none());
    assert!(s1.artifact_paths.is_none());

    let Step::CommandStep(s2) = &p.steps[2] else {
        panic!("expected command step");
    };
    assert_eq!(s2.timeout_in_minutes, NonZeroU64::new(15));
    assert_eq!(s2.concurrency, Some(1));
    assert!(matches!(s2.soft_fail, Some(SoftFail::Boolean(true))));
}

#[test]
fn test_optional_condition_env_and_depends_on() {
    let some_cond: Option<String> = Some(r#"build.branch == "main""#.to_string());
    let no_cond: Option<String> = None;
    let some_env: Option<&str> = Some("report-label");
    let no_env: Option<&str> = None;
    let empty_deps: &[&str] = &[];
    let non_empty_deps: &[&str] = &["build"];
    let no_deps: Option<&[&str]> = None;

    let p = pipeline! {
        steps: [
            command {
                label: "set",
                command: cmd!("echo set"),
                condition: runtime!(some_cond),
                depends_on: runtime!(Some(non_empty_deps)),
                env: {
                    PRENV_REPORT_LABEL: runtime!(some_env),
                    OMITTED_VAR: runtime!(no_env),
                },
            },
            command {
                label: "explicit-empty-deps",
                command: cmd!("echo empty"),
                condition: runtime!(no_cond),
                depends_on: runtime!(Some(empty_deps)),
                env: {
                    PRENV_REPORT_LABEL: runtime!(no_env),
                },
            },
            command {
                label: "omitted-deps",
                command: cmd!("echo omitted"),
                depends_on: runtime!(no_deps),
            },
        ]
    };

    let v = serde_json::to_value(&p).unwrap();
    let steps = v["steps"].as_array().unwrap();

    assert_eq!(steps[0]["if"], r#"build.branch == "main""#);
    assert_eq!(steps[0]["depends_on"], serde_json::json!(["build"]));
    assert_eq!(
        steps[0]["env"],
        serde_json::json!({ "PRENV_REPORT_LABEL": "report-label" })
    );

    assert!(steps[1].get("if").is_none());
    assert_eq!(steps[1]["depends_on"], serde_json::json!([]));
    assert!(steps[1].get("env").is_none());

    assert!(steps[2].get("depends_on").is_none());
}

#[test]
fn test_dynamic_block_fields_depends_on_and_agents() {
    let block_label = ":rocket: Deploy staging";
    let prompt_text: Option<&str> = Some("Choose target");
    let no_prompt: Option<&str> = None;
    let dep_key = "build-step";
    let opt_queue: Option<&str> = Some("deploy-queue");
    let no_queue: Option<&str> = None;
    let select_opts: Vec<(&str, &str)> = vec![("Staging", "stg"), ("Production", "prod")];
    let text_key = "target-sha";
    let text_default: Option<&str> = Some("HEAD");
    let text_hint: Option<&str> = None;

    let p = pipeline! {
        steps: [
            block {
                block: runtime!(block_label),
                key: "deploy-block",
                prompt: runtime!(prompt_text),
                depends_on: [
                    runtime!(dep_key),
                    { step: runtime!("verify-step"), allow_failure: true },
                ],
                fields: [
                    select {
                        key: runtime!("env"),
                        select: runtime!("Environment"),
                        default: runtime!(Some("stg")),
                        hint: runtime!(no_prompt),
                        options: [..select_opts],
                    },
                    text {
                        key: runtime!(text_key),
                        text: runtime!("Commit SHA"),
                        default: runtime!(text_default),
                        hint: runtime!(text_hint),
                        required: false,
                    },
                ],
            },
            command {
                label: "with-agent",
                command: cmd!("echo with-agent"),
                depends_on: [
                    runtime!(dep_key),
                    { step: runtime!("deploy-block"), allow_failure: false },
                ],
                agents: {
                    queue: runtime!(opt_queue),
                    unused: runtime!(no_queue),
                },
            },
            command {
                label: "without-agent",
                command: cmd!("echo without-agent"),
                agents: {
                    queue: runtime!(no_queue),
                },
            },
        ]
    };

    let v = serde_json::to_value(&p).unwrap();
    let steps = v["steps"].as_array().unwrap();

    assert_eq!(steps[0]["block"], ":rocket: Deploy staging");
    assert_eq!(steps[0]["key"], "deploy-block");
    assert_eq!(steps[0]["prompt"], "Choose target");
    assert_eq!(
        steps[0]["depends_on"],
        serde_json::json!([
            "build-step",
            { "step": "verify-step", "allow_failure": true },
        ])
    );
    let fields = steps[0]["fields"].as_array().unwrap();
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0]["key"], "env");
    assert_eq!(fields[0]["select"], "Environment");
    assert_eq!(fields[0]["default"], "stg");
    assert!(fields[0].get("hint").is_none());
    assert_eq!(
        fields[0]["options"],
        serde_json::json!([
            { "label": "Staging", "required": true, "value": "stg" },
            { "label": "Production", "required": true, "value": "prod" },
        ])
    );
    assert_eq!(fields[1]["key"], "target-sha");
    assert_eq!(fields[1]["text"], "Commit SHA");
    assert_eq!(fields[1]["default"], "HEAD");
    assert!(fields[1].get("hint").is_none());
    assert_eq!(fields[1]["required"], false);

    assert_eq!(
        steps[1]["depends_on"],
        serde_json::json!([
            "build-step",
            { "step": "deploy-block", "allow_failure": false },
        ])
    );
    assert_eq!(
        steps[1]["agents"],
        serde_json::json!({ "queue": "deploy-queue" })
    );

    assert!(steps[2].get("agents").is_none());
}

#[test]
fn test_step_and_field_macros_and_key_accessor() {
    use rust_buildkite::{GroupStepsItem, field, step};

    let options = vec![("Staging", "stg"), ("Production", "prod")];
    let env_field = field! {
        select {
            select: "Environment",
            key: "env",
            required: true,
            multiple: false,
            default: "stg",
            hint: "Target env",
            options: [..options],
        }
    };
    let sha_field = field! {
        text {
            text: "SHA",
            key: "sha",
            required: false,
        }
    };

    let blk = step! {
        block {
            block: "Deploy?",
            key: "deploy-block",
            fields: [..[env_field, sha_field]],
        }
    };
    assert_eq!(blk.key(), Some("deploy-block"));

    let cmd_step = step! {
        additional_commands: ["my-custom-tool"],
        command {
            label: "Run",
            key: "run-step",
            command: cmd!("my-custom-tool --flag"),
        }
    };
    assert_eq!(cmd_step.key(), Some("run-step"));

    let child: GroupStepsItem = cmd_step.try_into().expect("command fits in group");
    assert_eq!(child.key(), Some("run-step"));

    let grp = step! {
        group {
            group: "All",
            key: "all-group",
            steps: [..[blk, child.into()]],
        }
    };
    assert_eq!(grp.key(), Some("all-group"));

    let mut p = pipeline! {
        steps: [
            ..[grp],
            command {
                label: "Top",
                key: "top-step",
                command: cmd!("echo hi"),
            },
        ]
    };
    let mut visited = Vec::new();
    p.visit_command_steps_mut(|cmd| {
        visited.push(
            cmd.key
                .as_deref()
                .map(String::as_str)
                .unwrap_or("")
                .to_string(),
        );
    });
    assert_eq!(visited, vec!["run-step", "top-step"]);
}
