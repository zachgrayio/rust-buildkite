// Cron keys must be unique within a pipeline! invocation.

use rust_buildkite::pipeline;

fn main() {
    let _pipeline = pipeline! {
        cron {
            key: "nightly",
            schedule: "@daily",
            steps: [command(cmd!("echo first"))]
        },
        cron {
            key: "nightly",
            schedule: "@weekly",
            steps: [command(cmd!("echo second"))]
        }
    };
}
