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

/// Typed, value-returning pipeline definition emitted by `#[define_pipeline]`.
///
/// Unlike [`PipelineRegistration`], `build` returns `R` (typically `Result<Output, Error>`)
/// rather than performing printing or I/O directly, enabling deterministic listing, selection,
/// and centralized rendering/delivery.
pub struct PipelineDef<R> {
    pub id: &'static str,
    pub name: &'static str,
    pub branch: Option<BranchPattern>,
    pub cron: Option<&'static str>,
    pub build: fn() -> R,
}

impl<R> Clone for PipelineDef<R> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<R> Copy for PipelineDef<R> {}

impl<R> std::fmt::Debug for PipelineDef<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PipelineDef")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("branch", &self.branch)
            .field("cron", &self.cron)
            .finish_non_exhaustive()
    }
}

/// Why a [`Catalog`] chose a particular pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionReason {
    ExplicitId,
    BranchMatch,
    Fallback,
}

/// Result of [`Catalog::select`].
#[derive(Debug)]
pub struct Selection<'a, R> {
    pub def: &'a PipelineDef<R>,
    pub reason: SelectionReason,
}

/// Errors returned by [`Catalog::new`] and [`Catalog::select`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogError {
    EmptyId,
    EmptyName {
        id: String,
    },
    DuplicateId {
        id: String,
    },
    DuplicateName {
        name: String,
        first_id: String,
        second_id: String,
    },
    UnknownPipeline {
        id: String,
    },
    AmbiguousBranchMatch {
        branch: String,
        matches: Vec<String>,
    },
    NoMatch {
        branch: Option<String>,
        fallback_id: Option<String>,
    },
}

impl std::fmt::Display for CatalogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyId => write!(f, "pipeline definition has an empty id"),
            Self::EmptyName { id } => write!(f, "pipeline `{id}` has an empty name"),
            Self::DuplicateId { id } => write!(f, "duplicate pipeline id `{id}`"),
            Self::DuplicateName {
                name,
                first_id,
                second_id,
            } => write!(
                f,
                "duplicate pipeline name `{name}` shared by `{first_id}` and `{second_id}`"
            ),
            Self::UnknownPipeline { id } => write!(f, "Unknown pipeline: {id}"),
            Self::AmbiguousBranchMatch { branch, matches } => write!(
                f,
                "ambiguous branch match for `{branch}`: {}",
                matches.join(", ")
            ),
            Self::NoMatch {
                branch,
                fallback_id,
            } => match (branch, fallback_id) {
                (_, Some(fb)) => write!(f, "No matching pipeline and no {fb} fallback found"),
                (Some(b), None) => write!(f, "No pipeline matches branch `{b}`"),
                (None, None) => write!(f, "No matching pipeline found"),
            },
        }
    }
}

impl std::error::Error for CatalogError {}

/// Validated, deterministically ordered catalog of [`PipelineDef`] entries.
#[derive(Debug, Clone)]
pub struct Catalog<R> {
    defs: Vec<PipelineDef<R>>,
}

impl<R> Catalog<R> {
    /// Constructs a catalog sorted by `id`, rejecting empty or duplicate IDs and names.
    pub fn new(defs: &[PipelineDef<R>]) -> Result<Self, CatalogError> {
        let mut sorted: Vec<PipelineDef<R>> = defs.to_vec();
        sorted.sort_by_key(|d| d.id);

        let mut seen_ids = std::collections::HashSet::new();
        let mut seen_names: std::collections::HashMap<&'static str, &'static str> =
            std::collections::HashMap::new();

        for def in &sorted {
            if def.id.trim().is_empty() {
                return Err(CatalogError::EmptyId);
            }
            if def.name.trim().is_empty() {
                return Err(CatalogError::EmptyName {
                    id: def.id.to_string(),
                });
            }
            if !seen_ids.insert(def.id) {
                return Err(CatalogError::DuplicateId {
                    id: def.id.to_string(),
                });
            }
            if let Some(first_id) = seen_names.insert(def.name, def.id) {
                return Err(CatalogError::DuplicateName {
                    name: def.name.to_string(),
                    first_id: first_id.to_string(),
                    second_id: def.id.to_string(),
                });
            }
        }

        Ok(Self { defs: sorted })
    }

    /// Returns all registered definitions in deterministic ID order without invoking any builder.
    #[must_use]
    pub fn list(&self) -> &[PipelineDef<R>] {
        &self.defs
    }

    /// Looks up a pipeline definition by exact ID.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&PipelineDef<R>> {
        self.defs
            .binary_search_by_key(&id, |d| d.id)
            .ok()
            .and_then(|idx| self.defs.get(idx))
    }

    /// Selects a pipeline by explicit ID, then unique branch match, then optional fallback ID.
    pub fn select(
        &self,
        explicit_id: Option<&str>,
        branch: Option<&str>,
        fallback_id: Option<&str>,
    ) -> Result<Selection<'_, R>, CatalogError> {
        if let Some(id) = explicit_id {
            let def = self
                .get(id)
                .ok_or_else(|| CatalogError::UnknownPipeline { id: id.to_string() })?;
            return Ok(Selection {
                def,
                reason: SelectionReason::ExplicitId,
            });
        }

        if let Some(branch) = branch {
            let matches: Vec<&PipelineDef<R>> = self
                .defs
                .iter()
                .filter(|d| d.branch.is_some_and(|pattern| pattern.matches(branch)))
                .collect();
            match matches.as_slice() {
                [only] => {
                    return Ok(Selection {
                        def: only,
                        reason: SelectionReason::BranchMatch,
                    });
                }
                [] => {}
                many => {
                    return Err(CatalogError::AmbiguousBranchMatch {
                        branch: branch.to_string(),
                        matches: many.iter().map(|d| d.id.to_string()).collect(),
                    });
                }
            }
        }

        if let Some(fallback) = fallback_id
            && let Some(def) = self.get(fallback)
        {
            return Ok(Selection {
                def,
                reason: SelectionReason::Fallback,
            });
        }

        Err(CatalogError::NoMatch {
            branch: branch.map(String::from),
            fallback_id: fallback_id.map(String::from),
        })
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    fn stub_a() -> &'static str {
        "a"
    }
    fn stub_b() -> &'static str {
        "b"
    }

    #[test]
    fn catalog_sorts_and_selects_deterministically() {
        let defs = [
            PipelineDef {
                id: "Premerge",
                name: "Premerge",
                branch: None,
                cron: None,
                build: stub_a,
            },
            PipelineDef {
                id: "Postmerge",
                name: "Postmerge",
                branch: Some(BranchPattern::Exact("main")),
                cron: None,
                build: stub_b,
            },
        ];
        let catalog = Catalog::new(&defs).unwrap();
        let ids: Vec<&str> = catalog.list().iter().map(|d| d.id).collect();
        assert_eq!(ids, vec!["Postmerge", "Premerge"]);

        let explicit = catalog
            .select(Some("Premerge"), Some("main"), Some("Premerge"))
            .unwrap();
        assert_eq!(explicit.def.id, "Premerge");
        assert_eq!(explicit.reason, SelectionReason::ExplicitId);

        let branch = catalog
            .select(None, Some("main"), Some("Premerge"))
            .unwrap();
        assert_eq!(branch.def.id, "Postmerge");
        assert_eq!(branch.reason, SelectionReason::BranchMatch);

        let fallback = catalog
            .select(None, Some("feature/x"), Some("Premerge"))
            .unwrap();
        assert_eq!(fallback.def.id, "Premerge");
        assert_eq!(fallback.reason, SelectionReason::Fallback);
    }

    #[test]
    fn catalog_rejects_duplicate_ids_and_ambiguous_branches() {
        let dup = [
            PipelineDef {
                id: "A",
                name: "First",
                branch: None,
                cron: None,
                build: stub_a,
            },
            PipelineDef {
                id: "A",
                name: "Second",
                branch: None,
                cron: None,
                build: stub_b,
            },
        ];
        assert_eq!(
            Catalog::new(&dup).unwrap_err(),
            CatalogError::DuplicateId { id: "A".into() }
        );

        let ambiguous = [
            PipelineDef {
                id: "A",
                name: "Alpha",
                branch: Some(BranchPattern::Prefix("rel/")),
                cron: None,
                build: stub_a,
            },
            PipelineDef {
                id: "B",
                name: "Beta",
                branch: Some(BranchPattern::Exact("rel/1")),
                cron: None,
                build: stub_b,
            },
        ];
        let catalog = Catalog::new(&ambiguous).unwrap();
        assert_eq!(
            catalog.select(None, Some("rel/1"), None).unwrap_err(),
            CatalogError::AmbiguousBranchMatch {
                branch: "rel/1".into(),
                matches: vec!["A".into(), "B".into()],
            }
        );
    }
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
