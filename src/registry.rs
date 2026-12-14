use std::collections::HashSet;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchPattern {
    Exact(&'static str),
    Prefix(&'static str),
    AnyPrefix(&'static [&'static str]),
}

impl BranchPattern {
    #[must_use]
    pub fn matches(&self, branch: &str) -> bool {
        match self {
            BranchPattern::Exact(s) => branch == *s,
            BranchPattern::Prefix(p) => branch.starts_with(p),
            BranchPattern::AnyPrefix(prefixes) => prefixes.iter().any(|p| branch.starts_with(p)),
        }
    }
}

pub struct PipelineRegistration {
    pub id: &'static str,
    pub name: &'static str,
    pub generate: fn(),
    pub branch: Option<BranchPattern>,
    /// Set by `#[register(cron = ...)]`. Superseded by `cron { ... }` blocks in
    /// [`pipeline!`](crate::pipeline) (see [`CronRegistration`]); kept for compatibility.
    pub cron: Option<&'static str>,
}

/// Macro to ensure registered pipelines are linked into the binary.
///
/// Due to how Rust's linker works with `inventory`, pipeline modules that aren't
/// directly referenced by the binary may be stripped. This macro creates the
/// necessary references to force linking. It takes functions of any signature, so a
/// function that returns its `pipeline!` (for example one that only declares crons)
/// can be listed next to `#[register]` functions.
///
/// # Example
///
/// In your library's `lib.rs`:
/// ```ignore
/// rust_buildkite::link_pipelines!(
///     pipelines::premerge::premerge,
///     pipelines::postmerge::postmerge,
///     pipelines::release::release,
/// );
/// ```
///
/// Then in your binary:
/// ```ignore
/// fn main() {
///     mylib::link_pipelines();
///     for p in rust_buildkite::registered_pipelines() {
///         // ...
///     }
/// }
/// ```
#[macro_export]
macro_rules! link_pipelines {
    ($($fn_path:path),* $(,)?) => {
        /// Forces the linker to include all registered pipeline modules.
        #[inline(never)]
        pub fn link_pipelines() {
            // reference each pipeline function to prevent linker from stripping the module
            let _: &[*const ()] = &[$($fn_path as *const ()),*];
        }
    };
}

inventory::collect!(PipelineRegistration);

pub fn registered_pipelines() -> impl Iterator<Item = &'static PipelineRegistration> {
    inventory::iter::<PipelineRegistration>()
}

/// A scheduled pipeline declared with a `cron { ... }` block inside [`pipeline!`](crate::pipeline).
///
/// Each block is collected at load time, so its declaring function doesn't have to run.
/// rust-buildkite only registers crons. Syncing them to Buildkite pipeline schedules and
/// uploading [`CronRegistration::pipeline`] when a schedule fires is up to the consumer.
#[derive(Debug)]
pub struct CronRegistration {
    /// Unique identifier, e.g. `"mobile_deep_link_ios"`.
    pub key: &'static str,
    /// Buildkite cronline, validated at compile time, e.g. `"10 * * * *"` or
    /// `"0 3 * * * Europe/Bucharest"`. Without a time zone Buildkite uses UTC. `None`
    /// declares a cron without a Buildkite schedule; when it runs is up to the consumer,
    /// for example on every commit.
    pub schedule: Option<&'static str>,
    /// Branch to build. `None` leaves the choice to the consumer.
    pub branch: Option<&'static str>,
    /// Whether the schedule should be active.
    pub enabled: bool,
    /// Team or person responsible for the cron.
    pub owner: Option<&'static str>,
    /// Builds the pipeline to upload when the cron runs: the cron's steps plus the
    /// top-level settings of the enclosing `pipeline!`.
    pub pipeline: fn() -> crate::JsonSchemaForBuildkitePipelineConfigurationFiles,
}

inventory::collect!(CronRegistration);

/// All crons declared by `cron { ... }` blocks linked into the binary.
pub fn registered_crons() -> impl Iterator<Item = &'static CronRegistration> {
    inventory::iter::<CronRegistration>()
}

/// Finds a registered cron by key.
///
/// # Panics
///
/// If more than one linked cron uses `key`. [`check_unique_cron_keys`] reports that
/// up front.
#[must_use]
pub fn find_cron(key: &str) -> Option<&'static CronRegistration> {
    only_match(registered_crons().filter(|cron| cron.key == key), key)
}

fn only_match<T>(mut matches: impl Iterator<Item = T>, key: &str) -> Option<T> {
    let first = matches.next();
    assert!(
        matches.next().is_none(),
        "cron key `{key}` is registered more than once"
    );
    first
}

/// Checks that no two linked crons share a key. `pipeline!` rejects duplicates within
/// one invocation; call this in a test or before syncing schedules to cover the binary.
pub fn check_unique_cron_keys() -> Result<(), DuplicateCronKey> {
    match first_duplicate(registered_crons().map(|cron| cron.key)) {
        Some(key) => Err(DuplicateCronKey(key)),
        None => Ok(()),
    }
}

fn first_duplicate(keys: impl Iterator<Item = &'static str>) -> Option<&'static str> {
    let mut seen = HashSet::new();
    keys.into_iter().find(|key| !seen.insert(*key))
}

/// A key shared by more than one linked cron.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DuplicateCronKey(pub &'static str);

impl fmt::Display for DuplicateCronKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cron key `{}` is registered more than once", self.0)
    }
}

impl std::error::Error for DuplicateCronKey {}

#[cfg(test)]
mod tests {
    use super::{first_duplicate, only_match};

    #[test]
    fn first_duplicate_finds_a_repeated_key() {
        assert_eq!(first_duplicate(["a", "b", "a"].into_iter()), Some("a"));
        assert_eq!(first_duplicate(["a", "b"].into_iter()), None);
    }

    #[test]
    #[should_panic(expected = "cron key `a` is registered more than once")]
    fn only_match_panics_on_ambiguity() {
        let _ = only_match(["a", "a"].into_iter(), "a");
    }
}
