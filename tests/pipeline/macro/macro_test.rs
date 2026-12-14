//! Comprehensive tests for the pipeline! macro
//!
//! This module tests:
//! 1. Basic object-literal syntax for all step types
//! 2. Fluent syntax for all step types
//! 3. All fields for all step types
//! 4. Mixed syntax pipelines
//! 5. Complex real-world scenarios
//!
//! Note: Parity tests between macro and builder API are in parity.rs

use rust_buildkite::pipeline;

mod object_literal {
    use super::*;

    #[test]
    fn command_basic() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("echo hello"),
                    label: "Say Hello",
                    key: "hello"
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("command: echo hello"));
        assert!(yaml.contains("label: Say Hello"));
        assert!(yaml.contains("key: hello"));
    }

    #[test]
    fn command_with_env() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("npm test"),
                    label: "Tests",
                    env: {
                        NODE_ENV: "test",
                        CI: "true"
                    }
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("NODE_ENV: test"));
        assert!(yaml.contains("CI: 'true'"));
    }

    #[test]
    fn command_with_depends_on() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("echo first"),
                    key: "first"
                },
                command {
                    command: cmd!("echo second"),
                    depends_on: ["first"]
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("depends_on:"));
        assert!(yaml.contains("- first"));
    }

    #[test]
    fn command_with_agents_branches_cache() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("npm test"),
                    agents: { queue: "default", os: "linux" },
                    branches: ["main", "release/*"],
                    cache: ["node_modules", ".npm"],
                    condition: "build.branch == 'main'"
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("agents:"));
        assert!(yaml.contains("branches:"));
        assert!(yaml.contains("cache:"));
        assert!(yaml.contains("if: build.branch == 'main'"));
    }

    #[test]
    fn command_with_retry_and_plugins() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("npm test"),
                    retry: {
                        automatic: { limit: 3 },
                        manual: { allowed: true }
                    },
                    plugins: [
                        { "docker#v5.0.0": { image: "node:18" } }
                    ]
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("retry:"));
        assert!(yaml.contains("plugins:"));
    }

    #[test]
    fn default_plugins_applied_when_plugins_absent_or_empty() {
        let pipeline = pipeline! {
            default_plugins: [
                { "vault-secrets#v2.4.0": { server: "https://vault.example.com", path: "secret/ci" } }
            ],
            steps: [
                command {
                    command: cmd!("npm install"),
                    label: "install"
                    // no plugins: field at all — treated the same as an empty one
                },
                command {
                    command: cmd!("npm test"),
                    label: "test",
                    plugins: []
                },
                wait,
                command {
                    command: cmd!("npm run deploy"),
                    label: "deploy"
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert_eq!(
            yaml.matches("vault-secrets#v2.4.0").count(),
            3,
            "every step with no plugins of its own should get the defaults"
        );
        assert!(yaml.contains("https://vault.example.com"));
    }

    #[test]
    fn plugins_with_content_is_a_full_override() {
        // Since this step wrote its own plugin, default_plugins is not applied at all —
        // no merge, no partial combination. This is a full replacement.
        let pipeline = pipeline! {
            default_plugins: [
                { "vault-secrets#v2.4.0": { server: "https://vault.example.com" } }
            ],
            steps: [
                command {
                    command: cmd!("npm test"),
                    label: "test",
                    plugins: [
                        { "docker#v5.0.0": { image: "node:18" } }
                    ]
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(
            !yaml.contains("vault-secrets#v2.4.0"),
            "defaults must not apply once plugins: has content"
        );
        assert!(yaml.contains("docker#v5.0.0"));
    }

    #[test]
    fn embedded_command_step_in_plugin_config_gets_defaults_when_plugins_absent() {
        // A non-empty `{ ... }` value written anywhere inside a plugin's own config (here,
        // monorepo-diff's watch[].config) that fully parses as a command step is a real,
        // embedded CommandStepDef — it follows the exact same default_plugins rule a top-level
        // step does, automatically, with no flag or special case: no plugins: field at all
        // means "give me the defaults". Nothing about this is specific to monorepo-diff — it's
        // recognized purely by shape (no marker keyword needed), not by plugin name or field
        // name.
        let pipeline = pipeline! {
            default_plugins: [
                { "vault-secrets#v2.4.0": { server: "https://vault.example.com" } }
            ],
            steps: [
                command {
                    command: cmd!("true"),
                    label: "diff",
                    plugins: [
                        { "monorepo-diff#v1.10.0": {
                            diff: "cat changed_files.txt",
                            watch: [
                                {
                                    path: "tools/**",
                                    config: {
                                        label: "nested_step",
                                        command: cmd!("echo hi"),
                                    },
                                },
                            ],
                        }},
                    ]
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert_eq!(
            yaml.matches("vault-secrets#v2.4.0").count(),
            1,
            "a nested config with no plugins: field should get default_plugins automatically"
        );
    }

    #[test]
    fn embedded_command_step_in_plugin_config_plugins_with_content_is_full_override() {
        // Same rule as a top-level step: once this embedded step declares its own plugins:,
        // default_plugins is not applied at all — full replacement, not a merge.
        let pipeline = pipeline! {
            default_plugins: [
                { "vault-secrets#v2.4.0": { server: "https://vault.example.com" } }
            ],
            steps: [
                command {
                    command: cmd!("true"),
                    label: "diff",
                    plugins: [
                        { "monorepo-diff#v1.10.0": {
                            diff: "cat changed_files.txt",
                            watch: [
                                {
                                    path: "tools/**",
                                    config: {
                                        label: "nested_step",
                                        command: cmd!("echo hi"),
                                        plugins: [
                                            { "docker#v5.0.0": { image: "node:18" } }
                                        ],
                                    },
                                },
                            ],
                        }},
                    ]
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert_eq!(yaml.matches("vault-secrets#v2.4.0").count(), 0);
        assert!(yaml.contains("docker#v5.0.0"));
    }

    #[test]
    fn embedded_command_step_in_plugin_config_supports_full_command_step_syntax() {
        // An embedded step value is a genuine, reused CommandStepDef — not a
        // reduced special-purpose schema. Confirm fields that have nothing to do with
        // default_plugins (retry, env, artifact_paths, multiple commands) work exactly as
        // they do on a top-level command step.
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("true"),
                    label: "diff",
                    plugins: [
                        { "monorepo-diff#v1.10.0": {
                            diff: "cat changed_files.txt",
                            watch: [
                                {
                                    path: "tools/**",
                                    config: {
                                        label: "nested_step",
                                        key: "nested_step",
                                        commands: [
                                            cmd!("echo one"),
                                            cmd!("echo two"),
                                        ],
                                        env: {
                                            NODE_ENV: "test"
                                        },
                                        artifact_paths: ["out/**"],
                                        retry: {
                                            automatic: { limit: 2 }
                                        },
                                    },
                                },
                            ],
                        }},
                    ]
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("nested_step"));
        assert!(yaml.contains("echo one"));
        assert!(yaml.contains("echo two"));
        assert!(yaml.contains("NODE_ENV"));
        assert!(yaml.contains("out/**"));
        assert!(yaml.contains("retry:"));
    }

    #[test]
    fn embedded_command_step_recognized_by_shape_not_by_plugin_name() {
        // Recognition is purely structural (a non-empty object that fully parses as a command
        // step with at least one command), not tied to monorepo-diff or any other specific
        // plugin, and not tied to a field named "config". A made-up plugin embedding a step
        // under an arbitrary field name gets exactly the same treatment, with no code changes
        // anywhere in the crate.
        let pipeline = pipeline! {
            default_plugins: [
                { "vault-secrets#v2.4.0": { server: "https://vault.example.com" } }
            ],
            steps: [
                command {
                    command: cmd!("true"),
                    label: "diff",
                    plugins: [
                        { "some-made-up-plugin#v1.0.0": {
                            on_match: {
                                label: "made_up_nested_step",
                                command: cmd!("echo made up"),
                            },
                        }},
                    ]
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("made_up_nested_step"));
        assert!(yaml.contains("echo made up"));
        assert_eq!(
            yaml.matches("vault-secrets#v2.4.0").count(),
            1,
            "the embedded step should get default_plugins automatically, exactly like monorepo-diff's does"
        );
    }

    #[test]
    fn empty_plugin_config_object_is_not_treated_as_embedded_step() {
        // Speculative embedded-step recognition must never misfire on a plugin with no
        // arguments at all (an extremely common, real shape — e.g. the bazel plugin in this
        // repo's own premerge pipeline) — an empty `{}` is always an ordinary empty object,
        // never an embedded step.
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("true"),
                    label: "diff",
                    plugins: [
                        { "./.buildkite/plugins/bazel": {} }
                    ]
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("./.buildkite/plugins/bazel"));
    }

    #[test]
    fn plugin_config_object_without_a_command_is_not_treated_as_embedded_step() {
        // A plugin config object that happens to share some field names with CommandStepDef
        // (e.g. "label") but never actually defines a command must fall back to being an
        // ordinary generic object, not a commandless embedded step.
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("true"),
                    label: "diff",
                    plugins: [
                        { "some-plugin#v1.0.0": { label: "not-a-step", key: "not-a-step-either" } }
                    ]
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("not-a-step"));
        assert!(yaml.contains("not-a-step-either"));
    }

    #[test]
    fn default_plugins_not_applied_to_non_command_steps() {
        let pipeline = pipeline! {
            default_plugins: [
                { "vault-secrets#v2.4.0": { server: "https://vault.example.com" } }
            ],
            steps: [
                command {
                    command: cmd!("npm test"),
                    label: "test"
                },
                wait,
                block("Deploy to production?")
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        let count = yaml.matches("vault-secrets#v2.4.0").count();
        assert_eq!(
            count, 1,
            "vault-secrets plugin should only be applied to command step"
        );
    }

    #[test]
    fn command_with_timeout_parallelism_artifacts() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("npm test"),
                    timeout_in_minutes: 30,
                    parallelism: 4,
                    artifact_paths: ["coverage/**/*", "test-results/*.xml"]
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("timeout_in_minutes: 30"));
        assert!(yaml.contains("parallelism: 4"));
        assert!(yaml.contains("artifact_paths:"));
    }

    #[test]
    fn command_with_concurrency_skip_priority() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("echo deploy"),
                    concurrency: 1,
                    concurrency_group: "deploy/prod",
                    skip: "Temporarily disabled",
                    priority: 10
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("concurrency: 1"));
        assert!(yaml.contains("concurrency_group: deploy/prod"));
        assert!(yaml.contains("skip: Temporarily disabled"));
        assert!(yaml.contains("priority: 10"));
    }

    #[test]
    fn command_with_soft_fail_and_allow_dependency_failure() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("npm test"),
                    soft_fail: true,
                    allow_dependency_failure: true
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("soft_fail: true"));
        assert!(yaml.contains("allow_dependency_failure: true"));
    }

    #[test]
    fn command_with_matrix() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("npm test"),
                    matrix: ["node:16", "node:18", "node:20"]
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("matrix:"));
    }

    #[test]
    fn command_with_notify() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("npm test"),
                    notify: [
                        { slack: "#builds" }
                    ]
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("notify:"));
        assert!(yaml.contains("slack:"));
    }

    #[test]
    fn block_basic() {
        let pipeline = pipeline! {
            steps: [
                block {
                    block: "Deploy?",
                    key: "approval"
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("block: Deploy?"));
        assert!(yaml.contains("key: approval"));
    }

    #[test]
    fn block_with_fields() {
        let pipeline = pipeline! {
            steps: [
                block {
                    block: "Deploy?",
                    fields: [
                        text { key: "reason", text: "Reason", required: true, hint: "Enter reason", default: "None", format: "[a-z]+" },
                        select {
                            key: "env",
                            select: "Environment",
                            hint: "Select target",
                            required: true,
                            multiple: false,
                            default: "staging",
                            options: [
                                { label: "Staging", value: "staging" },
                                { label: "Prod", value: "prod" }
                            ]
                        }
                    ],
                    allowed_teams: ["admins"],
                    blocked_state: "running"
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("fields:"));
        assert!(yaml.contains("allowed_teams:"));
        assert!(yaml.contains("blocked_state: running"));
        assert!(yaml.contains("hint:"));
    }

    #[test]
    fn block_with_branches_prompt_allow_dependency_failure() {
        let pipeline = pipeline! {
            steps: [
                block {
                    block: "Deploy?",
                    branches: ["main", "release/*"],
                    prompt: "Are you sure you want to deploy?",
                    allow_dependency_failure: true,
                    r#if: "build.branch == 'main'"
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("branches:"));
        assert!(yaml.contains("prompt: Are you sure you want to deploy?"));
        assert!(yaml.contains("allow_dependency_failure: true"));
        assert!(yaml.contains("if: build.branch == 'main'"));
    }

    #[test]
    fn input_basic() {
        let pipeline = pipeline! {
            steps: [
                input {
                    input: "Enter version",
                    key: "version"
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("input: Enter version"));
    }

    #[test]
    fn input_comprehensive() {
        let pipeline = pipeline! {
            steps: [
                input {
                    input: "Enter details",
                    key: "details",
                    fields: [
                        text { key: "version", text: "Version" },
                        select {
                            key: "region",
                            select: "Region",
                            options: [
                                { label: "US", value: "us" },
                                { label: "EU", value: "eu" }
                            ]
                        }
                    ],
                    allowed_teams: ["platform"],
                    blocked_state: "running",
                    branches: ["main"],
                    prompt: "Please fill in the details",
                    allow_dependency_failure: true,
                    r#if: "build.branch == 'main'"
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("input: Enter details"));
        assert!(yaml.contains("fields:"));
        assert!(yaml.contains("allowed_teams:"));
        assert!(yaml.contains("blocked_state: running"));
        assert!(yaml.contains("branches:"));
        assert!(yaml.contains("prompt:"));
        assert!(yaml.contains("allow_dependency_failure: true"));
    }

    #[test]
    fn trigger_basic() {
        let pipeline = pipeline! {
            steps: [
                trigger {
                    trigger: "deploy",
                    label: "Deploy",
                    soft_fail: true
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("trigger: deploy"));
        assert!(yaml.contains("soft_fail: true"));
    }

    #[test]
    fn trigger_comprehensive() {
        let pipeline = pipeline! {
            steps: [
                command { command: cmd!("echo build"), key: "build" },
                trigger {
                    trigger: "deploy-service",
                    label: "Deploy",
                    key: "deploy",
                    r#async: true,
                    depends_on: ["build"],
                    build: {
                        branch: "main",
                        commit: "HEAD",
                        message: "Triggered deploy",
                        env: { TARGET: "prod" },
                        meta_data: { deployment_id: "123" }
                    },
                    branches: ["main", "release/*"],
                    r#if: "build.branch == 'main'",
                    skip: false,
                    soft_fail: true,
                    allow_dependency_failure: true
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("trigger: deploy-service"));
        assert!(yaml.contains("async: true"));
        assert!(yaml.contains("build:"));
        assert!(yaml.contains("branch: main"));
        assert!(yaml.contains("commit: HEAD"));
        assert!(yaml.contains("message: Triggered deploy"));
        assert!(yaml.contains("meta_data:"));
    }

    #[test]
    fn wait_simple() {
        let pipeline = pipeline! {
            steps: [
                command { command: cmd!("echo test") },
                wait
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("wait"));
    }

    #[test]
    fn wait_with_options() {
        let pipeline = pipeline! {
            steps: [
                wait { continue_on_failure: true, r#if: "build.branch == 'main'" }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("continue_on_failure: true"));
        assert!(yaml.contains("if: build.branch == 'main'"));
    }

    #[test]
    fn group_basic() {
        let pipeline = pipeline! {
            steps: [
                group {
                    group: "Tests",
                    key: "tests",
                    steps: [
                        command { command: cmd!("npm test") }
                    ]
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("group: Tests"));
        assert!(yaml.contains("key: tests"));
    }

    #[test]
    fn group_comprehensive() {
        let pipeline = pipeline! {
            steps: [
                command { command: cmd!("npm run unit"), key: "unit-tests" },
                group {
                    group: "Integration Tests",
                    key: "integration",
                    depends_on: ["unit-tests"],
                    steps: [
                        command { command: cmd!("npm run integration") }
                    ],
                    r#if: "build.branch == 'main'",
                    skip: false,
                    notify: [
                        { slack: "#builds" }
                    ],
                    allow_dependency_failure: true
                }
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("group: Integration Tests"));
        assert!(yaml.contains("depends_on:"));
        assert!(yaml.contains("if: build.branch == 'main'"));
        assert!(yaml.contains("notify:"));
        assert!(yaml.contains("allow_dependency_failure: true"));
    }
}

mod fluent {
    use super::*;

    #[test]
    fn command_basic() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("echo hello")).label("Hello").key("hello")
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("command: echo hello"));
        assert!(yaml.contains("label: Hello"));
    }

    #[test]
    fn command_with_env() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("npm test"))
                    .env(NODE_ENV, "test")
                    .env(CI, "true")
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("env:"));
    }

    #[test]
    fn command_with_agents() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("echo deploy")).agents({ queue: "deploy" })
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("agents:"));
    }

    #[test]
    fn command_with_retry() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("echo test")).retry_automatic(3)
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("retry:"));
        assert!(yaml.contains("limit: 3"));
    }

    #[test]
    fn command_with_concurrency() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("echo deploy"))
                    .concurrency(1)
                    .concurrency_group("deploy/prod")
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("concurrency: 1"));
        assert!(yaml.contains("concurrency_group: deploy/prod"));
    }

    #[test]
    fn command_with_skip_and_priority() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("echo test"))
                    .skip("Temporarily disabled")
                    .priority(10)
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("skip: Temporarily disabled"));
        assert!(yaml.contains("priority: 10"));
    }

    #[test]
    fn command_with_timeout_parallelism_artifacts() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("npm test"))
                    .timeout_in_minutes(30)
                    .parallelism(4)
                    .artifact_paths("coverage/**/*")
                    .artifact_paths("test-results/*.xml")
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("timeout_in_minutes: 30"));
        assert!(yaml.contains("parallelism: 4"));
        assert!(yaml.contains("artifact_paths:"));
    }

    #[test]
    fn command_with_branches_cache_if() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("npm test"))
                    .branches("main")
                    .branches("release/*")
                    .cache("node_modules")
                    .r#if("build.branch == 'main'")
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("branches:"));
        assert!(yaml.contains("cache:"));
        assert!(yaml.contains("if: build.branch == 'main'"));
    }

    #[test]
    fn command_with_depends_on() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("npm install")).key("install"),
                command(cmd!("npm test"))
                    .depends_on("install")
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("depends_on:"));
    }

    #[test]
    fn command_with_soft_fail_and_allow_dependency_failure() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("npm test"))
                    .soft_fail()
                    .allow_dependency_failure()
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("soft_fail: true"));
        assert!(yaml.contains("allow_dependency_failure: true"));
    }

    #[test]
    fn command_with_matrix() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("npm test"))
                    .matrix(["node:16", "node:18", "node:20"])
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("matrix:"));
    }

    #[test]
    fn command_with_plugin() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("npm test"))
                    .plugin("docker#v5.0.0", { image: "node:18" })
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("plugins:"));
        assert!(yaml.contains("docker#v5.0.0"));
    }

    #[test]
    fn command_with_notify_slack() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("npm test"))
                    .notify_slack("#builds")
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("notify:"));
        assert!(yaml.contains("slack:"));
    }

    #[test]
    fn command_with_retry_full() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("npm test"))
                    .retry({ automatic: { limit: 3 }, manual: { allowed: true } })
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("retry:"));
        assert!(yaml.contains("automatic:"));
        assert!(yaml.contains("manual:"));
    }

    #[test]
    fn block_basic() {
        let pipeline = pipeline! {
            steps: [
                block("Approve?").key("approval")
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("block: Approve?"));
    }

    #[test]
    fn block_comprehensive() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("npm run build")).key("build"),
                block("Deploy?")
                    .key("approval")
                    .depends_on("build")
                    .allowed_teams("admins")
                    .blocked_state("running")
                    .branches("main")
                    .r#if("build.branch == 'main'")
                    .prompt("Are you sure?")
                    .allow_dependency_failure()
                    .field(text { key: "reason", text: "Reason" })
                    .field(select { key: "env", select: "Environment", options: [{ label: "Prod", value: "prod" }] })
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("block: Deploy?"));
        assert!(yaml.contains("depends_on:"));
        assert!(yaml.contains("allowed_teams:"));
        assert!(yaml.contains("blocked_state: running"));
        assert!(yaml.contains("branches:"));
        assert!(yaml.contains("prompt: Are you sure?"));
        assert!(yaml.contains("allow_dependency_failure: true"));
        assert!(yaml.contains("fields:"));
    }

    #[test]
    fn input_basic() {
        let pipeline = pipeline! {
            steps: [
                input("Enter version").key("version")
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("input: Enter version"));
    }

    #[test]
    fn input_comprehensive() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("npm run build")).key("build"),
                input("Enter details")
                    .key("details")
                    .depends_on("build")
                    .allowed_teams("platform")
                    .blocked_state("running")
                    .branches("main")
                    .r#if("build.branch == 'main'")
                    .prompt("Fill in the form")
                    .allow_dependency_failure()
                    .field(text { key: "version", text: "Version" })
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("input: Enter details"));
        assert!(yaml.contains("depends_on:"));
        assert!(yaml.contains("allowed_teams:"));
        assert!(yaml.contains("prompt: Fill in the form"));
    }

    #[test]
    fn trigger_basic() {
        let pipeline = pipeline! {
            steps: [
                trigger("deploy").label("Deploy")
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("trigger: deploy"));
    }

    #[test]
    fn trigger_with_async_and_build() {
        let pipeline = pipeline! {
            steps: [
                trigger("deploy")
                    .r#async()
                    .build({
                        branch: "main",
                        message: "Auto deploy",
                        env: { TARGET: "prod" }
                    })
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("async: true"));
        assert!(yaml.contains("build:"));
        assert!(yaml.contains("branch: main"));
    }

    #[test]
    fn group_with_async_trigger() {
        let pipeline = pipeline! {
            steps: [
                group("Deploy").steps([
                    trigger("deploy")
                        .label("Async deploy")
                        .r#async()
                ])
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("group: Deploy"));
        assert!(yaml.contains("trigger: deploy"));
        assert!(yaml.contains("async: true"));
    }

    #[test]
    fn trigger_comprehensive() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("npm run build")).key("build"),
                trigger("deploy-service")
                    .key("deploy")
                    .label("Deploy")
                    .depends_on("build")
                    .r#async()
                    .build({
                        branch: "main",
                        commit: "HEAD",
                        message: "Deploy",
                        env: { TARGET: "prod" },
                        meta_data: { id: "123" }
                    })
                    .branches("main")
                    .r#if("build.branch == 'main'")
                    .skip("Disabled")
                    .soft_fail()
                    .allow_dependency_failure()
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("trigger: deploy-service"));
        assert!(yaml.contains("key: deploy"));
        assert!(yaml.contains("depends_on:"));
        assert!(yaml.contains("async: true"));
        assert!(yaml.contains("build:"));
        assert!(yaml.contains("branches:"));
        assert!(yaml.contains("skip: Disabled"));
        assert!(yaml.contains("soft_fail: true"));
        assert!(yaml.contains("allow_dependency_failure: true"));
    }

    #[test]
    fn group_basic() {
        let pipeline = pipeline! {
            steps: [
                group("Tests")
                    .key("tests")
                    .r#if("build.branch == 'main'")
                    .steps([])
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("group: Tests"));
        assert!(yaml.contains("if: build.branch == 'main'"));
    }

    #[test]
    fn group_comprehensive() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("npm run unit")).key("unit"),
                group("Integration")
                    .key("integration")
                    .depends_on("unit")
                    .steps([
                        command(cmd!("npm run integration")).key("int-test")
                    ])
                    .r#if("build.branch == 'main'")
                    .skip("Disabled")
                    .notify_slack("#builds")
                    .allow_dependency_failure()
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("group: Integration"));
        assert!(yaml.contains("depends_on:"));
        assert!(yaml.contains("skip: Disabled"));
        assert!(yaml.contains("notify:"));
        assert!(yaml.contains("allow_dependency_failure: true"));
    }
}

mod complex {
    use super::*;

    #[test]
    fn mixed_syntax_pipeline() {
        let pipeline = pipeline! {
            env: {
                CI: "true",
                NODE_ENV: "test"
            },
            steps: [
                command(cmd!("npm install")).label("Install").key("install"),
                command {
                    command: cmd!("npm test"),
                    label: "Test",
                    key: "test",
                    depends_on: ["install"]
                },
                wait,
                block {
                    block: "Deploy?",
                    key: "approval"
                },
                trigger("deploy").r#async()
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("CI:"));
        assert!(yaml.contains("npm install"));
        assert!(yaml.contains("npm test"));
        assert!(yaml.contains("wait"));
        assert!(yaml.contains("block: Deploy?"));
        assert!(yaml.contains("trigger: deploy"));
    }

    #[test]
    fn realistic_cicd_pipeline() {
        let pipeline = pipeline! {
            env: { CI: "true" },
            steps: [
                command {
                    command: cmd!("cargo fmt --check && cargo clippy"),
                    label: ":rust: Lint",
                    key: "lint"
                },
                command {
                    command: cmd!("cargo test"),
                    label: ":test_tube: Tests",
                    key: "test",
                    retry: { automatic: { limit: 2 } },
                    artifact_paths: ["target/test-results/**/*"]
                },
                command {
                    command: cmd!("cargo build --release"),
                    label: ":package: Build",
                    key: "build",
                    depends_on: ["lint", "test"]
                },
                wait,
                block {
                    block: "Deploy to Production?",
                    key: "prod-approval",
                    allowed_teams: ["platform-team"],
                    fields: [
                        select {
                            key: "region",
                            select: "Region",
                            options: [
                                { label: "US East", value: "us-east-1" },
                                { label: "EU West", value: "eu-west-1" }
                            ]
                        }
                    ]
                },
                trigger("deploy-service")
                    .label(":rocket: Deploy")
                    .build({ branch: "main", env: { TARGET: "production" } })
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("cargo fmt"));
        assert!(yaml.contains("cargo test"));
        assert!(yaml.contains("cargo build"));
        assert!(yaml.contains("Deploy to Production?"));
        assert!(yaml.contains("deploy-service"));
    }

    #[test]
    fn all_step_types() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("echo hello")).key("cmd"),
                wait,
                block("Approve?").key("block"),
                input("Enter value").key("input"),
                trigger("other-pipeline").key("trigger"),
                group("Test Group").key("group").steps([])
            ]
        };

        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("command:"));
        assert!(yaml.contains("wait"));
        assert!(yaml.contains("block:"));
        assert!(yaml.contains("input:"));
        assert!(yaml.contains("trigger:"));
        assert!(yaml.contains("group:"));
    }
}

mod if_conditions {
    use super::*;

    #[test]
    fn simple_branch_condition() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("echo deploy"),
                    label: "Deploy",
                    key: "deploy",
                    r#if: "build.branch == 'main'"
                }
            ]
        };
        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("if:"));
    }

    #[test]
    fn regex_condition() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("echo test"),
                    label: "Test",
                    key: "test",
                    r#if: "build.branch =~ /^feature\\//"
                }
            ]
        };
        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("if:"));
    }

    #[test]
    fn logical_and_condition() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("echo deploy"),
                    label: "Deploy",
                    key: "deploy",
                    r#if: "build.branch == 'main' && build.state == 'passed'"
                }
            ]
        };
        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("if:"));
    }

    #[test]
    fn env_function_condition() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("echo test"),
                    label: "Test",
                    key: "test",
                    r#if: "env('CI') == 'true'"
                }
            ]
        };
        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("if:"));
    }

    #[test]
    fn negation_condition() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("echo test"),
                    label: "Test",
                    key: "test",
                    r#if: "!build.pull_request.draft"
                }
            ]
        };
        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("if:"));
    }

    #[test]
    fn group_with_condition() {
        let pipeline = pipeline! {
            steps: [
                group("Deploy")
                    .key("deploy-group")
                    .r#if("build.branch == 'main'")
                    .steps([
                        command(cmd!("echo deploy")).key("deploy")
                    ])
            ]
        };
        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("if:"));
    }

    #[test]
    fn trigger_with_condition() {
        let pipeline = pipeline! {
            steps: [
                trigger("downstream-pipeline")
                    .key("trigger-downstream")
                    .r#if("build.branch == 'main'")
            ]
        };
        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("if:"));
    }
}

mod multiple_commands {
    use super::*;

    #[test]
    fn object_literal_commands_array() {
        let pipeline = pipeline! {
            steps: [
                command {
                    commands: [
                        cmd!("npm install"),
                        cmd!("npm test"),
                        cmd!("npm build")
                    ],
                    label: "Build",
                    key: "build"
                }
            ]
        };
        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("commands:"));
        assert!(yaml.contains("- npm install"));
        assert!(yaml.contains("- npm test"));
        assert!(yaml.contains("- npm build"));
    }

    #[test]
    fn fluent_chained_commands() {
        let pipeline = pipeline! {
            steps: [
                command(cmd!("npm install"))
                    .command(cmd!("npm test"))
                    .label("Test")
                    .key("test")
            ]
        };
        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("commands:"));
        assert!(yaml.contains("- npm install"));
        assert!(yaml.contains("- npm test"));
    }

    #[test]
    fn single_command_uses_command_field() {
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("echo hello"),
                    label: "Hello",
                    key: "hello"
                }
            ]
        };
        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("command: echo hello"));
        assert!(!yaml.contains("commands:"));
    }

    #[test]
    fn multiple_commands_with_env() {
        let pipeline = pipeline! {
            steps: [
                command {
                    commands: [
                        cmd!("npm install"),
                        cmd!("npm test")
                    ],
                    label: "Test",
                    key: "test",
                    env: {
                        NODE_ENV: "test"
                    }
                }
            ]
        };
        let yaml = serde_yaml::to_string(&pipeline).unwrap();
        assert!(yaml.contains("commands:"));
        assert!(yaml.contains("NODE_ENV: test"));
    }
}

mod dynamic_label_and_key {
    use rust_buildkite::pipeline;

    #[test]
    fn dynamic_label_with_format() {
        let name = "myapp";
        let p = pipeline! {
            steps: [
                command {
                    command: cmd!("echo test"),
                    label: format!("{} build", name)
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains("label: myapp build"));
    }

    #[test]
    fn dynamic_label_with_variable() {
        let label_text = "dynamic label";
        let p = pipeline! {
            steps: [
                command {
                    command: cmd!("echo test"),
                    label: label_text.to_string()
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains("label: dynamic label"));
    }

    #[test]
    fn dynamic_key_with_runtime() {
        let key_name = "dynamic_key";
        let p = pipeline! {
            steps: [
                command {
                    command: cmd!("echo test"),
                    key: runtime!(format!("{}_step", key_name))
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains("key: dynamic_key_step"));
    }

    #[test]
    fn static_key_still_validates() {
        let p = pipeline! {
            steps: [
                command {
                    command: cmd!("echo first"),
                    key: "first_step"
                },
                command {
                    command: cmd!("echo second"),
                    depends_on: ["first_step"]
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains("key: first_step"));
        assert!(yaml.contains("depends_on:"));
    }

    #[test]
    fn group_with_dynamic_label() {
        let group_name = "my_group";
        let p = pipeline! {
            steps: [
                group(format!("{} steps", group_name)).steps([
                    command {
                        command: cmd!("echo inner"),
                        label: "inner"
                    }
                ])
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains("group: my_group steps"));
    }

    #[test]
    fn trigger_with_dynamic_label() {
        let pipeline_name = "downstream";
        let p = pipeline! {
            steps: [
                trigger {
                    trigger: "downstream-pipeline",
                    label: format!("Trigger {}", pipeline_name)
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains("label: Trigger downstream"));
    }

    #[test]
    fn extra_plugins_appends_to_default_plugins() {
        let p = pipeline! {
            default_plugins: [
                { "base-plugin#v1.0.0": { key: "base" } }
            ],
            steps: [
                command {
                    command: cmd!("echo hi"),
                    label: "With extra",
                    extra_plugins: [
                        { "extra-plugin#v2.0.0": { flag: true } }
                    ]
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        let base_pos = yaml
            .find("base-plugin#v1.0.0")
            .expect("base plugin missing");
        let extra_pos = yaml
            .find("extra-plugin#v2.0.0")
            .expect("extra plugin missing");
        assert!(
            base_pos < extra_pos,
            "extra_plugins should append after default_plugins"
        );
    }

    #[test]
    fn build_env_condition_is_accepted() {
        let p = pipeline! {
            steps: [
                command {
                    command: cmd!("echo hi"),
                    label: "Conditional",
                    r#if: "build.env(\"SKIP_STEP\") != \"true\""
                }
            ]
        };
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains("build.env(\"SKIP_STEP\") != \"true\""));
    }

    #[test]
    fn define_pipeline_generates_catalog_entry() {
        #[rust_buildkite::define_pipeline(branch = Exact("main"), id = "CustomMain")]
        fn sample_main() -> Result<rust_buildkite::Pipeline, String> {
            Ok(pipeline! {
                steps: [
                    command {
                        command: cmd!("echo ok"),
                        label: "OK"
                    }
                ]
            })
        }

        assert_eq!(sample_main_DEFINITION.id, "CustomMain");
        assert_eq!(sample_main_DEFINITION.name, "Sample Main");
        assert_eq!(
            sample_main_DEFINITION.branch,
            Some(rust_buildkite::BranchPattern::Exact("main"))
        );

        let catalog = rust_buildkite::Catalog::new(&[sample_main_DEFINITION]).unwrap();
        let sel = catalog.select(None, Some("main"), None).unwrap();
        assert_eq!(sel.def.id, "CustomMain");
        let built = (sel.def.build)().unwrap();
        let yaml = serde_yaml::to_string(&built).unwrap();
        assert!(yaml.contains("label: OK"));
    }

    #[test]
    fn steps_macro_splices_conditionals_and_loops_into_pipeline() {
        fn helper_steps(include_extra: bool) -> Vec<rust_buildkite::Step> {
            rust_buildkite::steps! {
                command {
                    command: cmd!("echo helper"),
                    label: "Helper",
                    key: "helper",
                },
                if include_extra {
                    command {
                        command: cmd!("echo extra"),
                        label: "Extra",
                        key: "extra",
                        depends_on: ["helper"],
                    }
                }
            }
        }

        fn helper_group_steps(targets: &[&str]) -> Vec<rust_buildkite::Step> {
            rust_buildkite::steps! {
                for target in targets {
                    command {
                        command: cmd!("echo running"),
                        label: format!("Run {target}"),
                        key: runtime!(format!("run_{target}")),
                    }
                }
            }
        }

        let include_branch = true;
        let targets = ["alpha", "beta"];
        let p = pipeline! {
            steps: [
                ..helper_steps(true),
                if include_branch {
                    group {
                        group: "Dynamic",
                        key: "dyn_group",
                        steps: [
                            ..helper_group_steps(&targets),
                        ]
                    }
                } else {
                    command {
                        command: cmd!("echo fallback"),
                        label: "Fallback",
                        key: "fallback",
                    }
                }
            ]
        };

        assert!(rust_buildkite::validate_graph(&p, &[]).is_ok());
        let yaml = serde_yaml::to_string(&p).unwrap();
        assert!(yaml.contains("key: helper"));
        assert!(yaml.contains("key: extra"));
        assert!(yaml.contains("key: run_alpha"));
        assert!(yaml.contains("key: run_beta"));
        assert!(!yaml.contains("key: fallback"));
    }

    #[test]
    #[should_panic(expected = "DuplicateKey")]
    fn spliced_duplicate_key_is_caught_automatically_by_pipeline_macro() {
        let extra = rust_buildkite::steps! {
            command {
                command: cmd!("echo dup"),
                key: "same_key",
            }
        };
        let _ = pipeline! {
            steps: [
                command {
                    command: cmd!("echo first"),
                    key: "same_key",
                },
                ..extra,
            ]
        };
    }

    #[test]
    fn cmd_allows_buildkite_deferred_dollar_escapes_and_preserves_them() {
        // Deferred `$$` variables are evaluated on the Buildkite agent, not the
        // pipeline generator host, so no `expect_env` is required and runtime
        // validation must not panic when they are unset locally.
        let pipeline = pipeline! {
            steps: [
                command {
                    command: cmd!("echo \"$$BUILDKITE_BRANCH\" \"$${DEFERRED_ONLY_UNSET_VAR}\" \"$$(git rev-parse HEAD)\""),
                    key: "escaped_vars",
                }
            ]
        };
        let json = serde_json::to_value(&pipeline).unwrap();
        assert_eq!(
            json["steps"][0]["command"],
            "echo \"$$BUILDKITE_BRANCH\" \"$${DEFERRED_ONLY_UNSET_VAR}\" \"$$(git rev-parse HEAD)\""
        );
    }

    #[test]
    fn runtime_commands_and_explicit_empty_depends_on() {
        let cmds = vec!["echo one".to_string(), "echo two".to_string()];
        let group = "my-group/prod";
        let cond = "build.branch == \"main\"";
        let pipeline = pipeline! {
            steps: [
                command {
                    label: "dynamic list",
                    key: "dyn_list",
                    commands: runtime!(cmds),
                    depends_on: [],
                    concurrency: 1,
                    concurrency_group: runtime!(group),
                    condition: runtime!(cond),
                },
                command {
                    label: "mixed array",
                    key: "mixed",
                    commands: [cmd!("echo a"), runtime!("echo b")],
                },
            ]
        };
        let json = serde_json::to_value(&pipeline).unwrap();
        assert_eq!(
            json["steps"][0]["commands"],
            serde_json::json!(["echo one", "echo two"])
        );
        assert_eq!(json["steps"][0]["depends_on"], serde_json::json!([]));
        assert_eq!(json["steps"][0]["concurrency_group"], "my-group/prod");
        assert_eq!(json["steps"][0]["if"], "build.branch == \"main\"");
        assert_eq!(
            json["steps"][1]["commands"],
            serde_json::json!(["echo a", "echo b"])
        );
    }
}
