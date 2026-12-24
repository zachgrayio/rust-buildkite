use rust_buildkite::{CommandStepCommand, Pipeline, Step, pipeline};

fn commands(p: &Pipeline) -> &[String] {
    let [Step::CommandStep(step)] = p.steps.as_slice() else {
        panic!("expected one step")
    };
    let Some(CommandStepCommand::Array(commands)) = &step.commands else {
        panic!("expected command list")
    };
    commands
}

#[test]
fn nested_commands_keep_source_order_and_rust_bindings() {
    for count in 0..=2 {
        let p = pipeline! {
            allowed_commands: ["echo"],
            steps: [command {
                commands: [
                    cmd!("echo start"),
                    if count == 0 {
                        cmd!("echo none")
                    } else if count == 1 {
                        ..["echo one"]
                    } else {
                        for (i, name) in ["a", "b"].iter().enumerate() {
                            if i > 0 { cmd!("echo next") },
                            runtime!(format!("echo {name}"))
                        }
                    },
                    for _ in 0..count { cmd!("echo tick") },
                    cmd!("echo end")
                ]
            }]
        };
        let expected: &[&str] = match count {
            0 => &["echo start", "echo none", "echo end"],
            1 => &["echo start", "echo one", "echo tick", "echo end"],
            _ => &[
                "echo start",
                "echo a",
                "echo next",
                "echo b",
                "echo tick",
                "echo tick",
                "echo end",
            ],
        };
        assert_eq!(commands(&p), expected);
    }
}

#[cfg(feature = "bazel")]
#[test]
fn benchmarks_use_their_emitted_index_for_capture_files() {
    for benchmark in [false, true] {
        let p = pipeline! {
            allowed_commands: ["bazel"],
            steps: [command {
                commands: [
                    bazel_test! { target_patterns: runtime!("//...") },
                    if benchmark {
                        bazel_build! { target_patterns: runtime!("//src:app") },
                        for target in ["parse", "inspect"] {
                            bazel_run! {
                                target_patterns: runtime!(format!("//bench:{target}")),
                                args: ["--bench"]
                            }
                        }
                    },
                    bazel_run { target_patterns: runtime!("//:package") }
                ]
            }]
        };
        let cmds = commands(&p);
        assert_eq!(cmds.len(), if benchmark { 5 } else { 2 });
        for (index, cmd) in cmds.iter().enumerate() {
            assert!(cmd.contains(&format!("/bep-{index}.pb")), "{cmd}");
            assert!(cmd.contains(&format!("/exec-{index}.log")), "{cmd}");
            assert!(!cmd.contains("--invocation_id"), "{cmd}");
        }
        if benchmark {
            assert!(cmds.iter().any(|c| c.ends_with("//bench:parse -- --bench")));
            assert!(
                cmds.iter()
                    .any(|c| c.ends_with("//bench:inspect -- --bench"))
            );
        }
    }
}

#[cfg(feature = "bazel")]
#[test]
fn a_single_repeated_command_gets_distinct_logs_before_run_args() {
    let p = pipeline! {
        allowed_commands: ["bazel"],
        steps: [command {
            commands: [
                ..["echo one", "echo two"],
                for _ in 0..2 {
                    bazel_run! { target_patterns: "@example//:app", args: ["--check"] }
                }
            ]
        }]
    };
    let [_, _, first, second] = commands(&p) else {
        panic!("expected two runs")
    };
    assert!(first.ends_with("exec-2.log -- --check"), "{first}");
    assert!(second.ends_with("exec-3.log -- --check"), "{second}");
    assert!(!first.contains("--invocation_id"));
}

#[cfg(feature = "bazel")]
#[test]
fn mutually_exclusive_commands_respect_pipeline_capture_defaults() {
    for build in [true, false] {
        let p = pipeline! {
            allowed_commands: ["bazel"],
            set_build_event_binary_file_path: false,
            set_execution_log_compact_file_path: false,
            steps: [command {
                commands: [
                    if build {
                        bazel_build! { target_patterns: runtime!("//:app") }
                    } else {
                        bazel_test! { target_patterns: runtime!("//..."), use_buildkite_job_invocation_id: false }
                    }
                ]
            }]
        };
        let [cmd] = commands(&p) else {
            panic!("expected one command")
        };
        assert_eq!(cmd.contains("--invocation_id"), build);
        assert!(!cmd.contains(".pb") && !cmd.contains(".log"));
    }
}
