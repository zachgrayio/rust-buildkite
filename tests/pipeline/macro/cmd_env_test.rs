use rust_buildkite::{CmdEnv, CommandStepCommand, Step, cmd, pipeline};

#[cfg(feature = "bazel")]
use rust_buildkite::{bazel, inline_upload};

const DEV_CI_S3: CmdEnv<'static> = CmdEnv {
    unset: &["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY"],
    set: &[("AWS_PROFILE", "dev-ci"), ("S3_BUCKET", "my-bucket")],
};

#[test]
fn standalone_cmd_with_named_env() {
    let c = cmd!("echo hi", env: DEV_CI_S3);
    assert_eq!(
        c,
        "env -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY AWS_PROFILE=dev-ci S3_BUCKET=my-bucket echo hi"
    );
}

#[test]
fn standalone_cmd_with_inline_env() {
    let c = cmd!(
        "echo hi",
        env: {
            unset: ["AWS_PROFILE"],
            set: { FOO: "bar baz", PLAIN: "ok_1" },
        }
    );
    assert_eq!(c, "env -u AWS_PROFILE FOO='bar baz' PLAIN=ok_1 echo hi");
}

#[test]
fn standalone_cmd_with_inline_env_unset_only() {
    let c = cmd!("echo hi", env: { unset: ["FOO"] });
    assert_eq!(c, "env -u FOO echo hi");
}

#[test]
fn pipeline_cmd_with_env_in_command_and_commands() {
    let p = pipeline! {
        steps: [
            command {
                label: "single",
                command: cmd!("echo \"$GREETING\"", env: { set: { GREETING: "hello" } }),
            },
            command {
                label: "multi",
                commands: [
                    cmd!("echo one", env: DEV_CI_S3),
                    cmd!("echo two", env: { unset: ["SECRET"] }),
                ],
            },
        ]
    };

    let Step::CommandStep(s0) = &p.steps[0] else {
        panic!("expected command step");
    };
    let Some(CommandStepCommand::String(cmd0)) = &s0.command else {
        panic!("expected command string");
    };
    assert_eq!(cmd0, "env GREETING=hello echo \"$GREETING\"");

    let Step::CommandStep(s1) = &p.steps[1] else {
        panic!("expected command step");
    };
    let Some(CommandStepCommand::Array(cmds1)) = &s1.commands else {
        panic!("expected commands array");
    };
    assert_eq!(
        cmds1,
        &vec![
            "env -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY AWS_PROFILE=dev-ci S3_BUCKET=my-bucket echo one".to_string(),
            "env -u SECRET echo two".to_string(),
        ]
    );
}

#[cfg(feature = "bazel")]
#[test]
fn standalone_bazel_with_env_forwards_test_env_only_for_test() {
    let run_cmd = bazel!("run //pkg:tool", env: DEV_CI_S3);
    assert_eq!(
        run_cmd,
        "env -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY AWS_PROFILE=dev-ci S3_BUCKET=my-bucket bazel run //pkg:tool"
    );

    let test_cmd = bazel!("test //pkg:unit", env: DEV_CI_S3);
    assert_eq!(
        test_cmd,
        "env -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY AWS_PROFILE=dev-ci S3_BUCKET=my-bucket bazel test --test_env=AWS_PROFILE --test_env=S3_BUCKET //pkg:unit"
    );
}

#[cfg(feature = "bazel")]
#[test]
fn pipeline_bazel_with_env_and_inline_upload() {
    let p = pipeline! {
        steps: [
            command {
                label: "gate",
                commands: [
                    bazel!("run //pkg:record", env: DEV_CI_S3),
                    runtime!(inline_upload! {
                        when: {
                            command: bazel!("run //pkg:gate", env: DEV_CI_S3),
                            status: 2,
                        },
                        steps: [
                            command {
                                label: "follow-up",
                                command: bazel!("test //pkg:suite", env: { set: { MODE: "ci" } }),
                            },
                        ],
                    }.command()),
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
    assert!(cmds[0].starts_with(
        "env -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY AWS_PROFILE=dev-ci S3_BUCKET=my-bucket bazel run //pkg:record"
    ));
    assert!(cmds[1].contains(
        "env -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY AWS_PROFILE=dev-ci S3_BUCKET=my-bucket bazel run //pkg:gate"
    ));
    assert!(cmds[1].contains("env MODE=ci bazel test --test_env=MODE //pkg:suite"));
}

#[cfg(feature = "bazel")]
#[test]
fn bazel_steps_support_cmd_env_startup_flags_target_pattern_file_and_shell_args() {
    let target = "//pkg:deploy";
    let creds = vec!["--token=\"$TOKEN\"".to_string()];
    let extra_flags = vec!["--nocache_test_results".to_string()];
    let extra_args = vec!["--mocha_args=--output out --tests @smoke".to_string()];
    let tpf = "targets.txt";

    let p = pipeline! {
        steps: [
            bazel_run {
                label: "deploy",
                startup_flags: "--block_for_lock",
                target_patterns: runtime!(target),
                flags: ["--//tools/ci:deploy_env=stage"],
                args: [
                    ..shell!(creds),
                    shell!("--branch=\"$BUILDKITE_BRANCH\""),
                    "--plain=1",
                    ..runtime!(extra_args),
                ],
                cmd_env: DEV_CI_S3,
            },
            bazel_test {
                label: "ci-test",
                flags: ["--skip_incompatible_explicit_targets", ..runtime!(extra_flags)],
                target_pattern_file: runtime!(tpf),
                cmd_env: DEV_CI_S3,
            },
            command {
                label: "inline",
                commands: [
                    bazel_run {
                        target_patterns: "//pkg:tool",
                        validate_targets: false,
                        env: DEV_CI_S3,
                        args: [shell!("--sha=\"$BUILDKITE_COMMIT\""), "*.csv"],
                    },
                ],
            },
        ]
    };

    let Step::CommandStep(deploy) = &p.steps[0] else {
        panic!("expected deploy step");
    };
    let Some(CommandStepCommand::String(deploy_cmd)) = &deploy.command else {
        panic!("expected scalar command");
    };
    assert!(deploy_cmd.starts_with(
        "env -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY AWS_PROFILE=dev-ci S3_BUCKET=my-bucket \
         bazel --block_for_lock run --//tools/ci:deploy_env=stage"
    ));
    assert!(deploy_cmd.contains("--invocation_id=$$BUILDKITE_JOB_ID"));
    assert!(deploy_cmd.contains(
        "--build_event_binary_file=$$BUILDKITE_BUILD_PATH/bep/$$BUILDKITE_JOB_ID/bep-0.pb"
    ));
    assert!(deploy_cmd.contains(
        "--execution_log_compact_file=$$BUILDKITE_BUILD_PATH/bep/$$BUILDKITE_JOB_ID/exec-0.log"
    ));
    assert!(deploy_cmd.ends_with(
        "//pkg:deploy -- --token=\"$$TOKEN\" --branch=\"$$BUILDKITE_BRANCH\" --plain=1 '--mocha_args=--output out --tests @smoke'"
    ));

    let Step::CommandStep(test) = &p.steps[1] else {
        panic!("expected test step");
    };
    let Some(CommandStepCommand::String(test_cmd)) = &test.command else {
        panic!("expected scalar command");
    };
    assert!(test_cmd.contains("--test_env=AWS_PROFILE --test_env=S3_BUCKET"));
    assert!(test_cmd.contains("--skip_incompatible_explicit_targets --nocache_test_results --target_pattern_file=targets.txt"));
    assert!(test_cmd.contains(
        "--execution_log_compact_file=$$BUILDKITE_BUILD_PATH/bep/$$BUILDKITE_JOB_ID/exec-0.log"
    ));

    let Step::CommandStep(inline) = &p.steps[2] else {
        panic!("expected inline step");
    };
    let Some(CommandStepCommand::String(inline_cmd)) = &inline.command else {
        panic!("expected scalar command");
    };
    assert!(inline_cmd.starts_with(
        "env -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY AWS_PROFILE=dev-ci S3_BUCKET=my-bucket bazel run"
    ));
    assert!(inline_cmd.ends_with("//pkg:tool -- --sha=\"$$BUILDKITE_COMMIT\" '*.csv'"));
}

#[cfg(feature = "bazel")]
#[test]
fn standalone_bazel_expression_macros_work_outside_pipeline() {
    use rust_buildkite::{bazel_build, bazel_query, bazel_run, bazel_test};

    let target = "//apps/foo:deploy";
    let run_cmd = bazel_run! {
        startup_flags: "--block_for_lock",
        flags: ["--//tools/ci:deploy_env=pr"],
        target_patterns: runtime!(target),
        cmd_env: DEV_CI_S3,
        bep_index: 1,
        args: [shell!("--sha=\"$BUILDKITE_COMMIT\""), "--plain=1"],
    };
    assert!(run_cmd.starts_with(
        "env -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY AWS_PROFILE=dev-ci S3_BUCKET=my-bucket \
         bazel --block_for_lock run --//tools/ci:deploy_env=pr"
    ));
    assert!(run_cmd.contains("bep-1.pb"));
    assert!(run_cmd.contains("exec-1.log"));
    assert!(run_cmd.ends_with("//apps/foo:deploy -- --sha=\"$$BUILDKITE_COMMIT\" --plain=1"));

    let test_cmd = bazel_test! {
        flags: ["--skip_incompatible_explicit_targets"],
        target_pattern_file: "targets.txt",
        cmd_env: DEV_CI_S3,
    };
    assert!(test_cmd.contains("--test_env=AWS_PROFILE --test_env=S3_BUCKET"));
    assert!(test_cmd.contains("--target_pattern_file=targets.txt"));
    assert!(test_cmd.contains("exec-0.log"));

    let build_cmd = bazel_build! {
        target_patterns: "//pkg:lib",
    };
    assert!(build_cmd.contains("bazel build"));
    assert!(build_cmd.contains("bep-0.pb"));

    let query_cmd = bazel_query! {
        flags: ["--output=label"],
        query: "attr(tags, 'prenv-deploy-k8s|prenv-deploy-app-bundle', //apps/deployments/...)",
    };
    assert_eq!(
        query_cmd,
        "bazel query --output=label \"attr(tags, 'prenv-deploy-k8s|prenv-deploy-app-bundle', //apps/deployments/...)\""
    );
}
