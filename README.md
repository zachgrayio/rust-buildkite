# rust-buildkite

A Buildkite dynamic pipeline generation framework and [Buildkite API](https://buildkite.com/docs/api) client.

# Usage

Note: the crate is not published yet, but eventually:

Add the dependency to your `Cargo.toml`:

```toml
[dependencies]
rust-buildkite = "0.1"
```

## API Client

Simple example for listing all pipelines:

```rust
use rust_buildkite::Client;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::builder("your-api-token").build();
    
    let pipelines = client.pipelines.list("my-org").await?;
    
    println!("{:?}", pipelines);
    
    Ok(())
}
```

## Generating Dynamic Pipelines

```rust

use rust_buildkite::pipeline;

fn main() {
    let pipeline = pipeline! {
        env: {
            CI: "true",
            RUST_BACKTRACE: "1",
            CARGO_TERM_COLOR: "always"
        },
        expect_env: [SHELL_ENV, BUILDKITE_ENV],
        expect_paths: ["./scripts/deploy.sh"],
        steps: [
            command {
                command: cmd!("cargo fmt --check"),
                label: "🎨 Format",
                key: "fmt"
            },
            command {
                command: cmd!("cargo clippy -- -D warnings"),
                label: "📎 Clippy",
                key: "clippy",
                soft_fail: true
            },
            command {
                command: cmd!("cargo test --all-features"),
                label: "🧪 Tests",
                key: "test",
                env: {
                    RUST_LOG: "debug"
                },
                parallelism: 4,
                retry: {
                    automatic: { limit: 2 }
                }
            },
            wait,
            command {
                command: cmd!(r#"echo "Building $BUILDKITE_BRANCH @ $BUILDKITE_COMMIT""#),
                label: "📋 Build Info"
            },
            command {
                command: cmd!("cargo build --release"),
                label: "🔨 Build",
                key: "build",
                artifact_paths: ["target/release/myapp"]
            },
            wait,
            block {
                block: "Deploy to Production?",
                key: "approval",
                prompt: "Are you sure?",
                branches: ["main"]
            },
            command {
                command: cmd!("cd dist && ./scripts/deploy.sh production"),
                label: "🚀 Deploy",
                key: "deploy",
                depends_on: ["build", "approval"],
                concurrency: 1,
                concurrency_group: "deploy/production"
            }
        ]
    };

    println!("{}", serde_yaml::to_string(&pipeline).expect("yaml"));
}
```

See the [api_examples](examples/api/) directory for additional examples on usage of the API client, and [pipeline_examples](examples/pipeline/) for example usage of the Pipeline definition code generated from the Buildkite Json Schema.

### Conditional and repeated commands in one job

Inside `commands: [...]`, use Rust `if`, `else if`, `else` and `for` to select and repeat
commands without creating extra steps. The generator expands these blocks in order
into an ordinary list of command strings. All branches are checked at compile time.

```rust
use rust_buildkite::pipeline;

let benchmark = std::env::var_os("RUN_BENCHMARKS").is_some();
let pipeline = pipeline! {
    allowed_commands: ["bazel"],
    steps: [command {
        label: "Linux",
        commands: [
            bazel_test! { target_patterns: "//..." },
            if benchmark {
                bazel_build! { target_patterns: "//:app" },
                for target in ["//bench:parse", "//bench:render"] {
                    bazel_run! { target_patterns: runtime!(target), args: ["--bench"] }
                }
            }
        ]
    }]
};
```

The example requires the `bazel` feature. In a command list, `bazel_test! { ... }`
and `bazel_test { ... }` are equivalent and both inherit pipeline-level flags.
Shell commands, `runtime!(...)` and `..spread` also work inside these blocks.
Use a step-level `if` if the entire job should be omitted.

### Share a changed-file filter across jobs

Use a command preset to declare a filter once. In the object form of `if_changed`,
`when` is an optional Rust boolean expression evaluated as the pipeline is generated.
If it is false, the command still runs normally: only the filter is omitted.
If it is true or absent, the agent evaluates the globs at pipeline upload.

```rust
use rust_buildkite::pipeline;

let pre_merge = std::env::var("BUILDKITE_BRANCH").is_ok_and(|b| b != "main");
let pipeline = pipeline! {
    allowed_commands: ["cargo"],
    presets: {
        verification: {
            if_changed: { when: pre_merge, include: "**", exclude: ["README.md", "docs/**"] }
        }
    },
    steps: [
        command { preset: "verification", command: cmd!("cargo check") },
        command { preset: "verification", command: cmd!("cargo test") }
    ]
};
```

A command's own `if_changed` replaces the preset filter, including its guard. The same
syntax works directly on a command. Presets also apply inside groups, `if`/`else`,
and `for` blocks.

## Advanced

### Pipeline Registration

For projects with multiple pipelines, use the `#[register]` attribute macro to declare pipelines with metadata, then use `registered_pipelines()` to iterate over them at runtime:

```rust
// src/pipelines/premerge.rs
use rust_buildkite::{pipeline, register};

#[register(branch = Prefix("feature/"))]
pub fn premerge() {
    let p = pipeline! { /* ... */ };
    println!("{}", serde_yaml::to_string(&p).unwrap());
}
```

```rust
// src/bin/generate.rs
use rust_buildkite::registered_pipelines;

fn main() {
    mylib::link_pipelines();
    
    let branch = std::env::var("BUILDKITE_BRANCH").unwrap_or_default();
    
    for p in registered_pipelines() {
        if let Some(ref pattern) = p.branch {
            if pattern.matches(&branch) {
                (p.generate)();
                return;
            }
        }
    }
}
```

### Scheduled Pipelines (`cron`)

A `cron { ... }` block inside `pipeline!` declares a scheduled pipeline. Repeat it for each schedule:

```rust
let p = pipeline! {
    env: { BAZEL_DEPLOYMENT: "true" }, // every cron and the regular pipeline
    cron {
        key: "shift_digest",
        schedule: "0 6 * * *",
        owner: "mobile-qa",
        steps: [
            command {
                command: cmd!("./shift-digest.sh \"$REGION\" \"$START\""),
                env: { REGION: "eu-west-1", START: runtime!(yesterday()) }, // this step only
            },
        ],
    },
    steps: [ /* regular steps; cron steps aren't added here */ ],
};
```

| Field | Required | Description |
| --- | --- | --- |
| `key` | yes | Unique ID: lowercase letters, digits, `_` and `-` |
| `schedule` | no | [Buildkite cronline](https://buildkite.com/docs/pipelines/configure/workflows/scheduled-builds), UTC unless a time zone follows. The compiler checks the field count, minute and hour syntax, the 10-minute minimum and the time zone's shape; Buildkite checks the rest when the schedule syncs. Without one the cron has no schedule, and the consumer decides when it runs, e.g. on every commit |
| `steps` | yes | Same syntax as `steps` |
| `branch` | no | Left to the consumer when omitted |
| `enabled` | no | Defaults to `true` |
| `owner` | no | Responsible team or person |

Each block registers a `CronRegistration` at load time. Its `pipeline` fn returns the cron's steps plus the top-level settings (`env`, `agents`, `notify`, `secrets`, default plugins, ...). Syncing schedules and dispatching is up to the consumer:

```rust
for cron in rust_buildkite::registered_crons() { /* create or update its Buildkite schedule, if it has one */ }

let cron = rust_buildkite::find_cron(&std::env::var("CRON")?).ok_or("unknown cron")?;
println!("{}", serde_yaml::to_string(&(cron.pipeline)())?);
```

Environment variables work as in `steps`: top-level `env` applies to every cron, step `env` (a literal, `comptime!` or `runtime!`) to one step, and `expect_env` declares variables set outside the pipeline. The agent already sets `CI=true`.

Things to know:

- Fields must be literals, and nothing in a block can use locals of the enclosing function.
- A block registers even inside an `if` that never runs; use `enabled: false` instead.
- The function containing the `pipeline!` must be linked with `link_pipelines!` (see below), which also takes functions that return the pipeline.
- `pipeline!` rejects duplicate keys within one invocation. Call `check_unique_cron_keys()` in a test to cover the binary; `find_cron` panics on a duplicate.
- Alerting isn't built in: add a plugin to the cron's steps or use the inherited `notify`. If that `notify` is invalid, Buildkite disables the schedule.
- Each `$VAR` not set in `env` is checked when the `pipeline` fn runs (`BUILDKITE_SKIP_RUNTIME_VALIDATION=1` skips it). A `const` in `expect_env` turns off the compile-time check.

### Linker Requirements

Due to how Rust's linker works with `inventory`, pipeline modules that aren't directly referenced by the binary may be stripped. Use `link_pipelines!` to force linking. It takes functions of any signature, including cron-only functions that return their `pipeline!`:

Option 1: Manual

```rust
// src/lib.rs
rust_buildkite::link_pipelines!(
    pipelines::premerge::premerge,
    pipelines::postmerge::postmerge,
    pipelines::release::release,
);
```

Option 2: Generate with build.rs

```rust
// build.rs
use std::{env, fs, path::Path};

fn main() {
    let out = env::var("OUT_DIR").unwrap();
    let mut fns = Vec::new();
    scan("src/pipelines", &[], &mut fns);
    
    let list = fns.join(",\n    ");
    fs::write(
        Path::new(&out).join("links.rs"),
        format!("rust_buildkite::link_pipelines!(\n    {list},\n);"),
    ).unwrap();
    
    println!("cargo:rerun-if-changed=src/pipelines");
}

fn scan(dir: &str, prefix: &[&str], out: &mut Vec<String>) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let name = p.file_name().unwrap().to_str().unwrap();
        if p.is_dir() {
            let mut new_prefix = prefix.to_vec();
            new_prefix.push(name);
            scan(p.to_str().unwrap(), &new_prefix, out);
        } else if name.ends_with(".rs") && name != "mod.rs" {
            if fs::read_to_string(&p).unwrap().contains("#[register") {
                let mod_name = name.trim_end_matches(".rs");
                let path = if prefix.is_empty() {
                    format!("pipelines::{mod_name}::{mod_name}")
                } else {
                    format!("pipelines::{}::{mod_name}::{mod_name}", prefix.join("::"))
                };
                out.push(path);
            }
        }
    }
}
```

and then:

```rust
include!(concat!(env!("OUT_DIR"), "/links.rs"));
```

## Validation Control

### Skipping Compile-Time Validation

For Bazel builds or sandboxed environments where file paths aren't available at compile time:

```python
rust_library(
    name = "pipeline",
    rustc_env = {
        "BUILDKITE_SKIP_COMPTIME_VALIDATION": "1",
    },
    deps = ["@crates//:rust-buildkite"],
)
```

This skips path existence, command, Bazel target, and env var validation at compile time. Runtime validation is still performed when the binary runs.

### Skipping Runtime Validation

For testing or special cases:

```bash
BUILDKITE_SKIP_RUNTIME_VALIDATION=1 ./my_pipeline
```

# Development

## Running Tests

Tests are configured via `.cargo/config.toml` to automatically skip runtime validation:

```bash
cargo test --workspace --all-features
```

UI tests verify compile-time validation errors, so `BUILDKITE_SKIP_COMPTIME_VALIDATION` should NOT be set when running tests.

# Roadmap

- [ ] create a CI pipeline and releases
- [ ] validate all functionality
- [x] macros for better usability

# License

Released under the [MIT License](https://opensource.org/license/MIT).
