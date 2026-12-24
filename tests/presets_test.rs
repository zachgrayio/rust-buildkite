use rust_buildkite::{
    GroupStepsItem, IfChanged, IfChangedObjectExclude, IfChangedObjectInclude, Step, pipeline,
};

#[test]
fn a_step_inherits_a_named_preset() {
    let p = pipeline! {
        allowed_commands: ["echo"],
        presets: {
            primary: {
                env: { SHARED: "from-preset", OVERRIDDEN: "preset-value" },
                cache: { name: "primary", paths: ["target"], size: "100g" },
                timeout_in_minutes: 90
            },
            release: {
                env: { PROFILE_DEBUG: "0" },
                cache: { name: "release", paths: ["target"], size: "100g" },
                timeout_in_minutes: 240
            }
        },
        steps: [
            command {
                command: cmd!("echo a"),
                label: "Inherits",
                preset: "primary"
            },
            command {
                command: cmd!("echo b"),
                label: "Overrides",
                preset: "primary",
                env: { OVERRIDDEN: "step-value" },
                timeout_in_minutes: 5
            },
            command {
                command: cmd!("echo c"),
                label: "Own cache",
                preset: "release"
            }
        ]
    };
    let yaml = serde_yaml::to_string(&p).unwrap();

    // Preset cache, timeout and env arrive on the steps that name them.
    assert_eq!(
        yaml.matches("name: primary\n").count(),
        2,
        "both primary steps"
    );
    assert_eq!(yaml.matches("name: release\n").count(), 1);
    assert_eq!(yaml.matches("size: 100g").count(), 3);
    assert_eq!(yaml.matches("SHARED: from-preset").count(), 2);

    // A step's own env and timeout win: each overridden value appears exactly once.
    assert_eq!(yaml.matches("OVERRIDDEN: preset-value").count(), 1);
    assert_eq!(yaml.matches("OVERRIDDEN: step-value").count(), 1);
    assert_eq!(yaml.matches("timeout_in_minutes: 90").count(), 1);
    assert!(yaml.contains("timeout_in_minutes: 5"));
    assert!(yaml.contains("timeout_in_minutes: 240"));
}

/// `presets:` may be declared after the steps that reference it.
#[test]
fn presets_may_be_declared_after_the_steps() {
    let p = pipeline! {
        allowed_commands: ["echo"],
        steps: [
            command {
                command: cmd!("echo a"),
                label: "Later",
                preset: "late"
            }
        ],
        presets: {
            late: { timeout_in_minutes: 12 }
        }
    };
    let yaml = serde_yaml::to_string(&p).unwrap();
    assert!(yaml.contains("timeout_in_minutes: 12"));
}

#[test]
fn presets_reach_commands_inside_branches_and_loops() {
    for select_first in [true, false] {
        let p = pipeline! {
            allowed_commands: ["echo"],
            presets: { short: { timeout_in_minutes: 3 } },
            steps: [
                if select_first {
                    command { command: cmd!("echo a"), preset: "short" }
                } else {
                    for _ in 0..2 {
                        command { command: cmd!("echo b"), preset: "short" }
                    }
                }
            ]
        };
        assert_eq!(p.steps.len(), if select_first { 1 } else { 2 });
        for step in p.steps.iter() {
            let Step::CommandStep(step) = step else {
                panic!("expected command")
            };
            assert_eq!(step.timeout_in_minutes.unwrap().get(), 3);
        }
    }
}

#[test]
fn guarded_filter_is_inherited_or_overridden_without_removing_jobs() {
    for (pre_merge, benchmark) in [(true, false), (true, true), (false, false)] {
        let p = pipeline! {
            allowed_commands: ["echo"],
            presets: {
                verification: {
                    if_changed: {
                        when: pre_merge && !benchmark,
                        include: "**",
                        exclude: ["README.md", "docs/**"]
                    }
                }
            },
            steps: [
                if pre_merge {
                    command { command: cmd!("echo check"), preset: "verification" }
                },
                group {
                    group: "Tests",
                    steps: [command { command: cmd!("echo test"), preset: "verification" }]
                },
                command {
                    command: cmd!("echo own filter"),
                    preset: "verification",
                    if_changed: "src/**"
                }
            ]
        };
        let [gates @ .., Step::GroupStep(group), Step::CommandStep(own)] = p.steps.as_slice()
        else {
            panic!("expected optional gate, group and override")
        };
        assert_eq!(gates.len(), usize::from(pre_merge));
        let [GroupStepsItem::CommandStep(test)] = group.steps.as_slice() else {
            panic!("expected test")
        };
        let check_filter = |filter: &Option<IfChanged>| {
            if pre_merge && !benchmark {
                let Some(IfChanged::Object {
                    include: IfChangedObjectInclude::Array(include),
                    exclude: Some(IfChangedObjectExclude::Array(exclude)),
                }) = filter
                else {
                    panic!("expected preset filter")
                };
                assert_eq!(include, &["**"]);
                assert_eq!(exclude, &["README.md", "docs/**"]);
            } else {
                assert!(filter.is_none());
            }
        };
        if let [Step::CommandStep(check)] = gates {
            check_filter(&check.if_changed);
        }
        check_filter(&test.if_changed);
        assert!(matches!(&own.if_changed, Some(IfChanged::Array(globs)) if globs == &["src/**"]));
    }
}
