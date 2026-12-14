use rust_buildkite::{Agents, AgentsObject, Env, inline_upload, pipeline};
use serde_json::{Value, json};

#[test]
fn inline_upload_folds_steps_into_keyless_group() {
    let value = inline_upload! {
        steps: [
            command(cmd!("echo record")).label("Record").key("record_job"),
        ]
    }
    .in_group("AI Assistant")
    .to_value();

    let steps = value["steps"].as_array().expect("steps array");
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0]["group"], "AI Assistant");
    assert!(
        steps[0].get("key").is_none(),
        "folded group must be keyless so Buildkite merges it into the existing group"
    );
    assert_eq!(steps[0]["steps"][0]["key"], "record_job");
}

#[test]
fn inline_upload_does_not_double_wrap_matching_keyless_group() {
    let value = inline_upload! {
        steps: [
            group {
                group: "AI Assistant",
                steps: [
                    command(cmd!("echo record")).label("Record").key("record_job"),
                ]
            }
        ]
    }
    .in_group("AI Assistant")
    .to_value();

    let steps = value["steps"].as_array().expect("steps array");
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0]["group"], "AI Assistant");
    assert_eq!(steps[0]["steps"][0]["key"], "record_job");
}

#[test]
fn inline_upload_inherits_parent_env_and_agents_without_overwriting_child() {
    let mut parent = pipeline! {
        steps: [
            command(cmd!("echo gate")).label("Gate"),
        ]
    };
    parent.env = Some(Env(serde_json::from_value(json!({
        "SHARED": "from-parent",
        "OVERRIDDEN": "parent-val"
    }))
    .unwrap()));
    parent.agents = Some(Agents::Object(AgentsObject(
        serde_json::from_value(json!({
            "queue": "default",
            "arch": "arm64"
        }))
        .unwrap(),
    )));

    let child_env = Env(serde_json::from_value(json!({
        "OVERRIDDEN": "child-val"
    }))
    .unwrap());
    let child_agents = Agents::Object(AgentsObject(
        serde_json::from_value(json!({
            "queue": "hz-8xl"
        }))
        .unwrap(),
    ));

    let value = inline_upload! {
        steps: [
            command(cmd!("echo record")).label("Record"),
        ]
    }
    .with_env(child_env)
    .with_agents(child_agents)
    .inherit_env(&parent)
    .inherit_agents(&parent)
    .to_value();

    assert_eq!(value["env"]["SHARED"], "from-parent");
    assert_eq!(value["env"]["OVERRIDDEN"], "child-val");
    assert_eq!(value["agents"]["queue"], "hz-8xl");
    assert_eq!(value["agents"]["arch"], "arm64");
}

#[test]
fn inline_upload_applies_json_transform_and_escapes_outer_interpolation() {
    let cmd = inline_upload! {
        steps: [
            command(cmd!("echo record")).label("Record").key("record_job"),
        ]
    }
    .transform_json(|value| {
        value["steps"][0]["agents"] = json!({ "queue": "hz-8xl" });
        value["steps"][0]["concurrency_group"] = json!("my-group/$BUILDKITE_BUILD_ID");
    })
    .command();

    assert!(cmd.starts_with("buildkite-agent pipeline upload <<'BUILDKITE_INLINE_PIPELINE_EOF'\n"));
    assert!(cmd.ends_with("\nBUILDKITE_INLINE_PIPELINE_EOF"));
    assert!(
        cmd.contains("$$BUILDKITE_BUILD_ID"),
        "expected `$` escaped to `$$` for outer pipeline upload: {cmd}"
    );

    let payload = cmd.lines().nth(1).expect("payload line").replace("$$", "$");
    let parsed: Value = serde_json::from_str(&payload).expect("valid JSON payload");
    assert_eq!(parsed["steps"][0]["agents"]["queue"], "hz-8xl");
    assert_eq!(
        parsed["steps"][0]["concurrency_group"],
        "my-group/$BUILDKITE_BUILD_ID"
    );
}

#[test]
fn inline_upload_supports_yaml_and_avoids_heredoc_marker_collision() {
    let cmd = inline_upload! {
        steps: [
            command(cmd!("echo hi")).label("Record"),
        ]
    }
    .as_yaml()
    .escape_outer_interpolation(false)
    .command();

    assert!(cmd.starts_with("buildkite-agent pipeline upload <<'BUILDKITE_INLINE_PIPELINE_EOF'\n"));

    let colliding = inline_upload! {
        steps: [
            command(cmd!("echo hi")).label("Record"),
        ]
    }
    .transform_json(|value| {
        value["steps"][0]["label"] = json!("Record\nBUILDKITE_INLINE_PIPELINE_EOF");
    })
    .as_yaml()
    .command();
    assert!(
        colliding
            .starts_with("buildkite-agent pipeline upload <<'BUILDKITE_INLINE_PIPELINE_EOF_1'\n"),
        "expected suffix when payload contains marker line: {colliding}"
    );
}

#[test]
fn soft_fail_exit_status_and_depends_on_objects_work_in_macros() {
    let outer = pipeline! {
        steps: [
            command {
                label: "Gate",
                key: "gate",
                command: cmd!("echo gate"),
                soft_fail: [{ exit_status: 10 }, { exit_status: "*" }],
            },
            command {
                label: "After",
                key: "after",
                command: cmd!("echo after"),
                depends_on: [{ step: "gate", allow_failure: true }],
            },
        ]
    };
    let outer_json = serde_json::to_value(&outer).unwrap();
    assert_eq!(
        outer_json["steps"][0]["soft_fail"],
        json!([{ "exit_status": 10 }, { "exit_status": "*" }])
    );
    assert_eq!(
        outer_json["steps"][1]["depends_on"],
        json!([{ "step": "gate", "allow_failure": true }])
    );

    // `inline_upload!` can depend on steps defined in the outer pipeline.
    let upload = inline_upload! {
        steps: [
            command {
                label: "Record",
                key: "record",
                command: cmd!("echo record"),
                depends_on: [{ step: "outer_gate", allow_failure: true }],
                timeout_in_minutes: 120,
            }
        ]
    }
    .in_group("AI Assistant");
    let upload_json = upload.to_value();
    assert_eq!(
        upload_json["steps"][0]["steps"][0]["depends_on"],
        json!([{ "step": "outer_gate", "allow_failure": true }])
    );
    assert_eq!(
        upload_json["steps"][0]["steps"][0]["timeout_in_minutes"],
        120
    );
}

#[test]
fn declarative_inline_upload_supports_group_and_on_exit_gate() {
    let cmd = inline_upload! {
        group: "Checks",
        when: {
            command: "check-cmd",
            status: 10,
            reuse_step: "record_job",
            on_reuse_failure: "echo report:record",
            on_upload_failure: "echo report:upload",
            check_label: "Run gate check",
        },
        steps: [
            command {
                label: "Record",
                key: "record_job",
                command: cmd!("echo record"),
                depends_on: [{ step: "gate_job", allow_failure: true }],
            }
        ]
    }
    .command();

    // Outer `$` interpolation escaping is applied by default.
    assert!(cmd.contains("rc=0; check-cmd || rc=$$?"));
    assert!(cmd.contains("if [[ $$rc -ne 10 ]]; then exit $$rc; fi"));
    assert!(cmd.contains("buildkite-agent step get state --step record_job"));
    assert!(cmd.contains("buildkite-agent pipeline upload <<'BUILDKITE_INLINE_PIPELINE_EOF'"));

    // Simulate outer pipeline upload unescaping `$$` -> `$` and exercise all branches in bash.
    let unescaped = cmd.replace("$$", "$");
    let uploaded_file = std::env::temp_dir().join(format!(
        "rust-buildkite-upload-test-{}.json",
        std::process::id()
    ));

    let run_case = |check_exit: i32, record_state: &str| {
        let script = format!(
            r#"
check-cmd() {{ return {check_exit}; }}
buildkite-agent() {{
    case "$*" in
        "step get state --step record_job")
            [[ "{record_state}" != missing && "{record_state}" != missing_upload_ok ]] || return 1
            printf '%s' "{record_state}" ;;
        "pipeline upload")
            [[ "{record_state}" == missing_upload_ok ]] || return 92
            cat > "{uploaded}" ;;
        *) return 92 ;;
    esac
}}
{unescaped}
"#,
            uploaded = uploaded_file.display(),
        );
        std::process::Command::new("bash")
            .args(["-c", &script])
            .output()
            .expect("bash")
    };

    // Non-matching exit codes pass through without touching buildkite-agent.
    for code in [0, 1, 2] {
        let out = run_case(code, "missing");
        assert_eq!(out.status.code(), Some(code));
        assert!(!String::from_utf8_lossy(&out.stdout).contains("Upload pipeline"));
    }

    // Matching exit code reuses healthy steps, fails on terminal states, or uploads when missing.
    for (state, expected_exit, expected_report) in [
        ("waiting", 10, None),
        ("running", 10, None),
        ("passed", 10, None),
        ("failed", 1, Some("report:record")),
        ("canceled", 1, Some("report:record")),
        ("timed_out", 1, Some("report:record")),
        ("missing", 1, Some("report:upload")),
        ("missing_upload_ok", 10, None),
    ] {
        let out = run_case(10, state);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(expected_exit), "{state}: {stdout}");
        if let Some(report) = expected_report {
            assert!(stdout.contains(report), "{state}: {stdout}");
        } else {
            assert!(!stdout.contains("report:"), "{state}: {stdout}");
        }
    }

    let uploaded: Value =
        serde_json::from_str(&std::fs::read_to_string(&uploaded_file).unwrap()).unwrap();
    let _ = std::fs::remove_file(&uploaded_file);
    assert_eq!(uploaded["steps"][0]["group"], "Checks");
    assert!(uploaded["steps"][0].get("key").is_none());
    assert_eq!(uploaded["steps"][0]["steps"][0]["key"], "record_job");
}

#[test]
fn inline_upload_check_label_escapes_dollars_only_when_outer_escaping_enabled() {
    let escaped = inline_upload! {
        when: {
            command: "check-cmd",
            status: 10,
            check_label: "Cost $USD",
        },
        steps: [
            command(cmd!("echo record")).key("record_job"),
        ]
    }
    .command();
    assert!(escaped.contains("echo '--- Cost $$USD'"), "{escaped}");

    let unescaped = inline_upload! {
        when: {
            command: "check-cmd",
            status: 10,
            check_label: "Cost $USD",
        },
        steps: [
            command(cmd!("echo record")).key("record_job"),
        ]
    }
    .escape_outer_interpolation(false)
    .command();
    assert!(unescaped.contains("echo '--- Cost $USD'"), "{unescaped}");
    assert!(!unescaped.contains("$$USD"), "{unescaped}");
}
