//! Tests for `cron { ... }` blocks inside `pipeline!`.
//!
//! `inventory` is global per test binary, so every cron key here is unique to this file.

use rust_buildkite::{check_unique_cron_keys, find_cron, pipeline, registered_crons};

fn mobile_pipeline() -> rust_buildkite::JsonSchemaForBuildkitePipelineConfigurationFiles {
    pipeline! {
        env: { PLATFORM: "ios" },
        notify: [
            { slack: "#ci-all" }
        ],
        cron {
            key: "cron_test_deep_link",
            schedule: "10 * * * *",
            owner: "mobile-qa",
            steps: [
                command {
                    command: cmd!("echo \"deep link $PLATFORM\""),
                    key: "deep_link",
                },
            ],
        },
        cron {
            key: "cron_test_nightly",
            schedule: "0 3 * * * Europe/Bucharest",
            branch: "release/next",
            enabled: false,
            steps: [
                command(cmd!("echo nightly")).key("nightly"),
            ],
        },
        cron {
            key: "cron_test_on_commit",
            steps: [
                command(cmd!("echo on commit")).key("on_commit"),
            ],
        },
        steps: [
            command(cmd!("echo main")).key("main"),
        ]
    }
}

#[allow(dead_code)]
fn never_called() {
    let _ = pipeline! {
        cron {
            key: "cron_test_never_called",
            schedule: "@daily",
            steps: [
                command(cmd!("echo daily")),
            ],
        }
    };
}

fn cron_yaml(key: &str) -> String {
    let cron = find_cron(key).unwrap_or_else(|| panic!("cron {key} should be registered"));
    serde_yaml::to_string(&(cron.pipeline)()).unwrap()
}

#[test]
fn registers_without_calling_the_enclosing_fn() {
    let cron = find_cron("cron_test_never_called").expect("registered at load time");
    assert_eq!(cron.schedule, Some("@daily"));
    assert!(cron.enabled);
    assert_eq!(cron.branch, None);
    assert_eq!(cron.owner, None);
}

#[test]
fn records_metadata() {
    let cron = find_cron("cron_test_deep_link").unwrap();
    assert_eq!(cron.schedule, Some("10 * * * *"));
    assert_eq!(cron.owner, Some("mobile-qa"));
    assert!(cron.enabled);

    let nightly = find_cron("cron_test_nightly").unwrap();
    assert_eq!(nightly.schedule, Some("0 3 * * * Europe/Bucharest"));
    assert_eq!(nightly.branch, Some("release/next"));
    assert!(!nightly.enabled);

    assert_eq!(find_cron("cron_test_on_commit").unwrap().schedule, None);
}

#[test]
fn cron_pipeline_inherits_top_level_settings() {
    let yaml = cron_yaml("cron_test_deep_link");
    assert!(yaml.contains("PLATFORM: ios"), "{yaml}");
    assert!(yaml.contains("key: deep_link"), "{yaml}");
    assert!(!yaml.contains("key: main"), "{yaml}");
    assert!(yaml.contains("slack: '#ci-all'"), "{yaml}");
}

#[test]
fn main_pipeline_excludes_cron_steps() {
    let yaml = serde_yaml::to_string(&mobile_pipeline()).unwrap();
    assert!(yaml.contains("key: main"), "{yaml}");
    assert!(!yaml.contains("deep_link"), "{yaml}");
    assert!(!yaml.contains("nightly"), "{yaml}");
}

#[test]
fn cron_only_pipeline_has_no_main_steps() {
    let main = pipeline! {
        cron {
            key: "cron_test_cron_only",
            schedule: "@weekly",
            steps: [
                command(cmd!("echo weekly")),
            ],
        }
    };
    assert!(main.steps.0.is_empty());
    assert!(find_cron("cron_test_cron_only").is_some());
}

#[test]
fn keys_are_unique_across_the_binary() {
    assert_eq!(check_unique_cron_keys(), Ok(()));
    assert!(registered_crons().any(|cron| cron.key == "cron_test_deep_link"));
}

rust_buildkite::link_pipelines!(mobile_pipeline, never_called);

#[test]
fn link_pipelines_accepts_functions_returning_a_pipeline() {
    link_pipelines();
}

#[test]
fn find_cron_returns_none_for_unknown_key() {
    assert!(find_cron("cron_test_missing").is_none());
}

#[cfg(feature = "bazel")]
#[test]
fn cron_steps_support_bazel_verbs() {
    let _ = pipeline! {
        env: {},
        cron {
            key: "cron_test_bazel",
            schedule: "0 6 * * 1-5",
            steps: [
                bazel_test {
                    target_patterns: "//test/mobile:deep_link_ios",
                    key: "deep_link_ios"
                },
            ],
        }
    };
    let yaml = cron_yaml("cron_test_bazel");
    assert!(
        yaml.contains("bazel test //test/mobile:deep_link_ios"),
        "{yaml}"
    );
}

#[cfg(feature = "bazel")]
#[test]
fn cron_sees_custom_verbs_declared_after_it() {
    let _ = pipeline! {
        cron {
            key: "cron_test_custom_verb",
            schedule: "@daily",
            steps: [
                bazel_configure { label: "configure", key: "configure" },
            ],
        },
        custom_verbs: ["configure"],
    };
    let yaml = cron_yaml("cron_test_custom_verb");
    assert!(yaml.contains("command: bazel configure"), "{yaml}");
}
