// Cron schedules are validated at compile time.

use rust_buildkite::pipeline;

fn main() {
    let _pipeline = pipeline! {
        cron {
            key: "too_often",
            schedule: "*/5 * * * *",
            steps: [command(cmd!("echo hi"))]
        }
    };
}
