// `cron` is a repeatable block, written without a colon.

use rust_buildkite::pipeline;

fn main() {
    let _pipeline = pipeline! {
        cron: {
            key: "nightly",
            schedule: "@daily",
            steps: [command(cmd!("echo nightly"))]
        }
    };
}
