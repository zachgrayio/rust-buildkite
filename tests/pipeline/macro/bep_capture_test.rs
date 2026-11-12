//! Tests for the BEP capture flag injection that the `pipeline!` macro
//! performs on every supported `bazel_*` step.
//!
//! Three pipeline-level booleans control the injection (all default `true`,
//! overridable per call):
//!   * `use_buildkite_job_invocation_id`     -> `--invocation_id=$$BUILDKITE_JOB_ID`
//!   * `set_build_event_binary_file_path`    -> `--build_event_binary_file=$$BUILDKITE_BUILD_PATH/bep/$$BUILDKITE_JOB_ID/bep-{n}.pb`
//!   * `set_execution_log_compact_file_path` -> `--execution_log_compact_file=$$BUILDKITE_BUILD_PATH/bep/$$BUILDKITE_JOB_ID/exec-{n}.log`
//!
//! Injection only fires for verbs that produce a useful Bazel invocation
//! (`build`/`test`/`run`/`coverage`/`cquery`/`aquery`); metadata verbs like
//! `info` / `version` / `mod` are skipped. The execution log is further
//! limited to verbs that execute actions (`build`/`test`/`run`/`coverage`).

#![allow(unused_imports)]

use rust_buildkite::pipeline;

const INVOCATION_ID_FLAG: &str = "--invocation_id=$$BUILDKITE_JOB_ID";
const BEP_FILE_FLAG: &str =
    "--build_event_binary_file=$$BUILDKITE_BUILD_PATH/bep/$$BUILDKITE_JOB_ID/bep-0.pb";

mod defaults {
    use super::*;

    #[test]
    fn bazel_build_carries_both_flags() {
        let p = pipeline! {
            steps: [
                bazel_build {
                    target_patterns: "//...",
                    label: "build all",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(
            yaml.contains(INVOCATION_ID_FLAG),
            "expected --invocation_id flag in:\n{yaml}"
        );
        assert!(
            yaml.contains(BEP_FILE_FLAG),
            "expected --build_event_binary_file flag in:\n{yaml}"
        );
    }

    #[test]
    fn bazel_test_carries_both_flags() {
        let p = pipeline! {
            steps: [
                bazel_test {
                    target_patterns: "//...",
                    label: "test all",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains(INVOCATION_ID_FLAG));
        assert!(yaml.contains(BEP_FILE_FLAG));
    }

    #[test]
    fn bazel_run_carries_both_flags() {
        let p = pipeline! {
            steps: [
                bazel_run {
                    target_patterns: "//foo:bar",
                    label: "run",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains(INVOCATION_ID_FLAG));
        assert!(yaml.contains(BEP_FILE_FLAG));
    }

    #[test]
    fn bazel_coverage_carries_both_flags() {
        let p = pipeline! {
            steps: [
                bazel_coverage {
                    target_patterns: "//...",
                    label: "coverage",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains(INVOCATION_ID_FLAG));
        assert!(yaml.contains(BEP_FILE_FLAG));
    }

    #[test]
    fn bazel_cquery_carries_both_flags() {
        let p = pipeline! {
            steps: [
                bazel_cquery {
                    target_patterns: "//...",
                    label: "cquery",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains(INVOCATION_ID_FLAG));
        assert!(yaml.contains(BEP_FILE_FLAG));
    }

    #[test]
    fn bazel_aquery_carries_both_flags() {
        let p = pipeline! {
            steps: [
                bazel_aquery {
                    target_patterns: "//...",
                    label: "aquery",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains(INVOCATION_ID_FLAG));
        assert!(yaml.contains(BEP_FILE_FLAG));
    }

    #[test]
    fn invocation_id_uses_literal_buildkite_job_id() {
        // The literal `$$BUILDKITE_JOB_ID` reference must survive codegen
        // intact: Buildkite's bash expands it before Bazel parses argv.
        let p = pipeline! {
            steps: [
                bazel_build {
                    target_patterns: "//...",
                    label: "x",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(
            yaml.contains("--invocation_id=$$BUILDKITE_JOB_ID"),
            "expected literal $$BUILDKITE_JOB_ID:\n{yaml}"
        );
    }

    #[test]
    fn bep_file_path_uses_literal_buildkite_env_vars() {
        let p = pipeline! {
            steps: [
                bazel_build {
                    target_patterns: "//...",
                    label: "x",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(
            yaml.contains("$$BUILDKITE_BUILD_PATH/bep/$$BUILDKITE_JOB_ID/bep-0.pb"),
            "expected per-job folder layout:\n{yaml}"
        );
    }
}

mod multi_bazel_step_default {
    use super::*;

    #[test]
    fn three_chained_bazel_runs_default_off_invocation_id() {
        let p = pipeline! {
            steps: [
                command {
                    commands: [
                        bazel_run { target_patterns: "//a:1" },
                        bazel_run { target_patterns: "//b:2" },
                        bazel_run { target_patterns: "//c:3" },
                    ],
                    label: "lint",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(
            !yaml.contains("--invocation_id="),
            "multi-bazel step should default invocation_id off:\n{yaml}"
        );
        for n in 0..3 {
            assert!(yaml.contains(&format!("/bep-{n}.pb")), "yaml:\n{yaml}");
        }
    }

    #[test]
    fn single_bazel_step_keeps_invocation_id() {
        let p = pipeline! {
            steps: [
                command {
                    commands: [
                        bazel_run { target_patterns: "//a:1" },
                        cmd!("echo done"),
                    ],
                    label: "one",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains(INVOCATION_ID_FLAG), "yaml:\n{yaml}");
    }

    #[test]
    fn explicit_opt_in_wins_over_multi_bazel_default() {
        let p = pipeline! {
            steps: [
                command {
                    commands: [
                        bazel_run {
                            target_patterns: "//a:1",
                            use_buildkite_job_invocation_id: true,
                        },
                        bazel_run { target_patterns: "//b:2" },
                    ],
                    label: "force-on",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        let count = yaml.matches("--invocation_id=").count();
        assert_eq!(count, 1, "yaml:\n{yaml}");
    }
}

mod per_step_ordinal {
    use super::*;

    #[test]
    fn three_chained_bazel_runs_get_distinct_bep_paths() {
        let p = pipeline! {
            steps: [
                command {
                    commands: [
                        bazel_run { target_patterns: "//a:1" },
                        bazel_run { target_patterns: "//b:2" },
                        bazel_run { target_patterns: "//c:3" },
                    ],
                    label: "lint",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        for n in 0..3 {
            let needle = format!(
                "--build_event_binary_file=$$BUILDKITE_BUILD_PATH/bep/$$BUILDKITE_JOB_ID/bep-{n}.pb"
            );
            assert!(
                yaml.contains(&needle),
                "missing BEP file for cmd_idx={n}:\n{yaml}"
            );
        }
    }

    /// Each command in a multi-command step writes its own `bep-{n}.pb` and `exec-{n}.log`, with
    /// the same `n` for both and `n` increasing in command order, so no invocation overwrites
    /// another's files and consumers can pair them by index.
    #[test]
    fn chained_bazel_commands_pair_bep_and_execlog_by_increasing_index() {
        let p = pipeline! {
            steps: [
                command {
                    commands: [
                        bazel_build { target_patterns: "//a:1" },
                        bazel_test { target_patterns: "//b:2" },
                        bazel_run { target_patterns: "//c:3" },
                    ],
                    label: "chain",
                }
            ]
        };
        let value: serde_yaml::Value = serde_yaml::to_value(&p).unwrap();
        let commands = value["steps"][0]["commands"]
            .as_sequence()
            .expect("commands list");
        let index_of = |cmd: &str, prefix: &str, suffix: &str| -> usize {
            let start = cmd
                .find(prefix)
                .unwrap_or_else(|| panic!("{prefix} missing: {cmd}"))
                + prefix.len();
            let end = start + cmd[start..].find(suffix).unwrap();
            cmd[start..end].parse().unwrap()
        };
        let indexes: Vec<usize> = commands
            .iter()
            .map(|c| {
                let cmd = c.as_str().unwrap();
                let bep = index_of(cmd, "$$BUILDKITE_JOB_ID/bep-", ".pb");
                let exec = index_of(cmd, "$$BUILDKITE_JOB_ID/exec-", ".log");
                assert_eq!(bep, exec, "BEP and execution log indexes differ: {cmd}");
                bep
            })
            .collect();
        assert_eq!(indexes, [0, 1, 2]);
    }
}

mod verb_gating {
    use super::*;

    #[test]
    fn bazel_command_info_skips_flags() {
        let p = pipeline! {
            steps: [
                bazel_command {
                    verb: "info",
                    label: "info",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(
            !yaml.contains(INVOCATION_ID_FLAG),
            "info must skip:\n{yaml}"
        );
        assert!(!yaml.contains(BEP_FILE_FLAG), "info must skip:\n{yaml}");
    }

    #[test]
    fn bazel_command_version_skips_flags() {
        let p = pipeline! {
            steps: [
                bazel_command {
                    verb: "version",
                    label: "version",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(!yaml.contains(INVOCATION_ID_FLAG));
        assert!(!yaml.contains(BEP_FILE_FLAG));
    }

    #[test]
    fn bazel_command_clean_skips_flags() {
        let p = pipeline! {
            steps: [
                bazel_command {
                    verb: "clean",
                    label: "clean",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(!yaml.contains(INVOCATION_ID_FLAG));
        assert!(!yaml.contains(BEP_FILE_FLAG));
    }
}

mod opt_outs {
    //! Pipeline-level booleans flip injection off independently.

    use super::*;

    #[test]
    fn opt_out_of_invocation_id_only() {
        let p = pipeline! {
            use_buildkite_job_invocation_id: false,
            steps: [
                bazel_build {
                    target_patterns: "//...",
                    label: "x",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(
            !yaml.contains(INVOCATION_ID_FLAG),
            "invocation_id should be suppressed:\n{yaml}"
        );
        assert!(
            yaml.contains(BEP_FILE_FLAG),
            "bep file should still be set:\n{yaml}"
        );
    }

    #[test]
    fn opt_out_of_bep_file_only() {
        let p = pipeline! {
            set_build_event_binary_file_path: false,
            steps: [
                bazel_build {
                    target_patterns: "//...",
                    label: "x",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(
            yaml.contains(INVOCATION_ID_FLAG),
            "invocation_id should still be set:\n{yaml}"
        );
        assert!(
            !yaml.contains(BEP_FILE_FLAG),
            "bep file should be suppressed:\n{yaml}"
        );
    }

    #[test]
    fn opt_out_of_both() {
        let p = pipeline! {
            use_buildkite_job_invocation_id: false,
            set_build_event_binary_file_path: false,
            steps: [
                bazel_build {
                    target_patterns: "//...",
                    label: "x",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(!yaml.contains(INVOCATION_ID_FLAG));
        assert!(!yaml.contains(BEP_FILE_FLAG));
        // The user's command should still be intact.
        assert!(yaml.contains("bazel build //..."), "user cmd lost:\n{yaml}");
    }

    #[test]
    fn opt_outs_apply_to_test_verb_too() {
        let p = pipeline! {
            use_buildkite_job_invocation_id: false,
            set_build_event_binary_file_path: false,
            steps: [
                bazel_test {
                    target_patterns: "//foo/...",
                    label: "test foo",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(!yaml.contains(INVOCATION_ID_FLAG));
        assert!(!yaml.contains(BEP_FILE_FLAG));
    }

    #[test]
    fn explicit_true_matches_default() {
        let p_default = pipeline! {
            steps: [
                bazel_build {
                    target_patterns: "//...",
                    label: "x",
                }
            ]
        };
        let p_explicit = pipeline! {
            use_buildkite_job_invocation_id: true,
            set_build_event_binary_file_path: true,
            steps: [
                bazel_build {
                    target_patterns: "//...",
                    label: "x",
                }
            ]
        };
        assert_eq!(
            serde_yaml::to_string(&p_default).unwrap(),
            serde_yaml::to_string(&p_explicit).unwrap(),
        );
    }
}

mod dynamic_bazel {
    use super::*;

    #[test]
    fn dynamic_bazel_test_with_flags_carries_both_flags() {
        let p = pipeline! {
            steps: [
                bazel_test {
                    target_patterns: "//...",
                    flags: "--test_output=errors",
                    label: "x",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains(INVOCATION_ID_FLAG));
        assert!(yaml.contains(BEP_FILE_FLAG));
        assert!(yaml.contains("--test_output=errors"));
    }

    #[test]
    fn dynamic_bazel_respects_opt_out() {
        let p = pipeline! {
            use_buildkite_job_invocation_id: false,
            set_build_event_binary_file_path: false,
            steps: [
                bazel_test {
                    target_patterns: "//...",
                    flags: "--test_output=errors",
                    label: "x",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(!yaml.contains(INVOCATION_ID_FLAG));
        assert!(!yaml.contains(BEP_FILE_FLAG));
        assert!(yaml.contains("--test_output=errors"));
    }
}

mod per_call_overrides {
    use super::*;

    #[test]
    fn per_call_opt_out_invocation_id_only() {
        let p = pipeline! {
            steps: [
                bazel_run {
                    target_patterns: "//foo:bar",
                    use_buildkite_job_invocation_id: false,
                    label: "no-iid",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(!yaml.contains(INVOCATION_ID_FLAG), "yaml:\n{yaml}");
        assert!(yaml.contains(BEP_FILE_FLAG), "yaml:\n{yaml}");
    }

    #[test]
    fn per_call_opt_out_bep_file_only() {
        let p = pipeline! {
            steps: [
                bazel_run {
                    target_patterns: "//foo:bar",
                    set_build_event_binary_file_path: false,
                    label: "no-bep",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains(INVOCATION_ID_FLAG), "yaml:\n{yaml}");
        assert!(!yaml.contains(BEP_FILE_FLAG), "yaml:\n{yaml}");
    }

    #[test]
    fn per_call_opt_out_both() {
        let p = pipeline! {
            steps: [
                bazel_run {
                    target_patterns: "//foo:bar",
                    use_buildkite_job_invocation_id: false,
                    set_build_event_binary_file_path: false,
                    label: "none",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(!yaml.contains(INVOCATION_ID_FLAG), "yaml:\n{yaml}");
        assert!(!yaml.contains(BEP_FILE_FLAG), "yaml:\n{yaml}");
    }

    #[test]
    fn per_call_override_wins_over_pipeline_default_on() {
        let p = pipeline! {
            steps: [
                bazel_run {
                    target_patterns: "//foo:keep",
                    label: "keep",
                },
                bazel_run {
                    target_patterns: "//foo:skip",
                    use_buildkite_job_invocation_id: false,
                    set_build_event_binary_file_path: false,
                    label: "skip",
                },
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains("//foo:keep"));
        assert!(yaml.contains("//foo:skip"));
        let count = yaml.matches("--invocation_id=").count();
        assert_eq!(
            count, 1,
            "expected exactly 1 --invocation_id, yaml:\n{yaml}"
        );
        let bep_count = yaml.matches("--build_event_binary_file=").count();
        assert_eq!(
            bep_count, 1,
            "expected exactly 1 --build_event_binary_file, yaml:\n{yaml}"
        );
    }

    #[test]
    fn per_call_override_wins_over_pipeline_default_off() {
        let p = pipeline! {
            use_buildkite_job_invocation_id: false,
            set_build_event_binary_file_path: false,
            steps: [
                bazel_run {
                    target_patterns: "//foo:bar",
                    use_buildkite_job_invocation_id: true,
                    set_build_event_binary_file_path: true,
                    label: "force-on",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains(INVOCATION_ID_FLAG), "yaml:\n{yaml}");
        assert!(yaml.contains(BEP_FILE_FLAG), "yaml:\n{yaml}");
    }
}

mod execution_log {
    use super::*;

    const EXECLOG_FLAG: &str =
        "--execution_log_compact_file=$$BUILDKITE_BUILD_PATH/bep/$$BUILDKITE_JOB_ID/exec-0.log";

    #[test]
    fn executing_verbs_carry_execlog_flag_by_default() {
        let p = pipeline! {
            steps: [
                bazel_build { target_patterns: "//...", label: "b" },
                bazel_test { target_patterns: "//...", label: "t" },
                bazel_run { target_patterns: "//foo:bar", label: "r" },
                bazel_coverage { target_patterns: "//...", label: "c" },
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert_eq!(yaml.matches(EXECLOG_FLAG).count(), 4, "yaml:\n{yaml}");
    }

    #[test]
    fn query_and_metadata_verbs_skip_execlog_flag() {
        let p = pipeline! {
            steps: [
                bazel_cquery { target_patterns: "//...", label: "cq" },
                bazel_aquery { target_patterns: "//...", label: "aq" },
                bazel_command { verb: "info", label: "info" },
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(
            !yaml.contains("--execution_log_compact_file="),
            "yaml:\n{yaml}"
        );
        assert!(yaml.contains(BEP_FILE_FLAG), "cquery keeps BEP:\n{yaml}");
    }

    #[test]
    fn chained_bazel_commands_get_distinct_execlog_paths() {
        let p = pipeline! {
            steps: [
                command {
                    commands: [
                        bazel_run { target_patterns: "//a:1" },
                        bazel_run { target_patterns: "//b:2" },
                        bazel_run { target_patterns: "//c:3" },
                    ],
                    label: "lint",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        for n in 0..3 {
            assert!(
                yaml.contains(&format!("$$BUILDKITE_JOB_ID/exec-{n}.log")),
                "missing execlog for cmd_idx={n}:\n{yaml}"
            );
        }
    }

    #[test]
    fn pipeline_opt_out_leaves_other_flags() {
        let p = pipeline! {
            set_execution_log_compact_file_path: false,
            steps: [
                bazel_build { target_patterns: "//...", label: "x" }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(
            !yaml.contains("--execution_log_compact_file="),
            "yaml:\n{yaml}"
        );
        assert!(yaml.contains(INVOCATION_ID_FLAG));
        assert!(yaml.contains(BEP_FILE_FLAG));
    }

    #[test]
    fn per_call_override_wins_over_pipeline_default() {
        let p = pipeline! {
            set_execution_log_compact_file_path: false,
            steps: [
                bazel_test {
                    target_patterns: "//on/...",
                    set_execution_log_compact_file_path: true,
                    label: "on",
                },
                bazel_test { target_patterns: "//off/...", label: "off" },
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert_eq!(
            yaml.matches("--execution_log_compact_file=").count(),
            1,
            "yaml:\n{yaml}"
        );
    }

    #[test]
    fn per_call_override_in_commands_list() {
        let p = pipeline! {
            steps: [
                command {
                    commands: [
                        bazel_run {
                            target_patterns: "//a:1",
                            set_execution_log_compact_file_path: false,
                        },
                        bazel_run { target_patterns: "//b:2" },
                    ],
                    label: "mixed",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(!yaml.contains("/exec-0.log"), "yaml:\n{yaml}");
        assert!(yaml.contains("/exec-1.log"), "yaml:\n{yaml}");
    }

    #[test]
    fn execlog_flag_precedes_arg_separator() {
        let p = pipeline! {
            steps: [
                bazel_run {
                    target_patterns: "//foo:bar",
                    args: ["--x", "y"],
                    label: "r",
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        let line = yaml.lines().find(|l| l.contains("bazel run")).unwrap();
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let dd = tokens.iter().position(|t| *t == "--").unwrap();
        let ex = tokens
            .iter()
            .position(|t| t.starts_with("--execution_log_compact_file="))
            .unwrap();
        assert!(ex < dd, "line: {line}");
    }
}

mod arg_separator_placement {
    use super::*;

    fn bazel_cmd(p: &rust_buildkite::JsonSchemaForBuildkitePipelineConfigurationFiles) -> String {
        let yaml = serde_yaml::to_string(p).unwrap();
        for line in yaml.lines() {
            let trimmed = line.trim_start().trim_start_matches("- ");
            if let Some(rest) = trimmed.strip_prefix("command: bazel ") {
                return format!("bazel {}", rest);
            }
        }
        panic!("no `command: bazel ...` line in:\n{yaml}");
    }

    #[test]
    fn bazel_run_with_args_places_bep_flags_before_double_dash() {
        let p = pipeline! {
            steps: [
                bazel_run {
                    target_patterns: "//tools/sonarqube-scanner:scan",
                    args: ["--branch", "x", "--pr", "y"],
                    label: "scan",
                }
            ]
        };
        let cmd = bazel_cmd(&p);

        let dd_idx = cmd
            .split_whitespace()
            .position(|t| t == "--")
            .unwrap_or_else(|| panic!("no -- separator in: {cmd}"));
        let inv_idx = cmd
            .split_whitespace()
            .position(|t| t.starts_with("--invocation_id="))
            .unwrap_or_else(|| panic!("no --invocation_id in: {cmd}"));
        let bep_idx = cmd
            .split_whitespace()
            .position(|t| t.starts_with("--build_event_binary_file="))
            .unwrap_or_else(|| panic!("no --build_event_binary_file in: {cmd}"));

        assert!(
            inv_idx < dd_idx,
            "--invocation_id must precede `--` separator (inv={inv_idx}, dd={dd_idx})\n  cmd: {cmd}"
        );
        assert!(
            bep_idx < dd_idx,
            "--build_event_binary_file must precede `--` separator (bep={bep_idx}, dd={dd_idx})\n  cmd: {cmd}"
        );
    }

    #[test]
    fn bazel_test_without_double_dash_appends_at_end() {
        let p = pipeline! {
            steps: [
                bazel_test {
                    target_patterns: "//...",
                    label: "test",
                }
            ]
        };
        let cmd = bazel_cmd(&p);
        assert!(!cmd.split_whitespace().any(|t| t == "--"), "cmd: {cmd}");
        assert!(cmd.contains(INVOCATION_ID_FLAG), "cmd: {cmd}");
        assert!(cmd.contains(BEP_FILE_FLAG), "cmd: {cmd}");
    }

    #[test]
    fn bazel_run_with_args_program_args_remain_after_double_dash() {
        let p = pipeline! {
            steps: [
                bazel_run {
                    target_patterns: "//tools/sonarqube-scanner:scan",
                    args: ["--branch", "main", "--pr", "42"],
                    label: "scan",
                }
            ]
        };
        let cmd = bazel_cmd(&p);
        let tokens: Vec<&str> = cmd.split_whitespace().collect();
        let dd = tokens.iter().position(|t| *t == "--").unwrap();
        let post: &[&str] = tokens.get(dd + 1..).unwrap_or_default();
        assert!(
            post.contains(&"--branch"),
            "--branch should remain in program args (after --), got post={post:?}"
        );
        assert!(
            post.contains(&"--pr"),
            "--pr should remain in program args (after --), got post={post:?}"
        );
    }
}
