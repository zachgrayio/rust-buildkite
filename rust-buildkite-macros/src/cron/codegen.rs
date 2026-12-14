//! Code generated for a `cron { ... }` block.

use proc_macro2::TokenStream as TokenStream2;
use quote::{ToTokens, quote};

use super::CronDef;

impl CronDef {
    /// Registers this cron with `inventory`. `pipeline` is the expression that builds
    /// the pipeline uploaded when the cron runs. It becomes the body of a nested fn,
    /// so it can't capture locals of the function that contains the `pipeline!`.
    pub(crate) fn registration(&self, pipeline: &TokenStream2) -> TokenStream2 {
        let registration = self.registration_literal(&quote!(__rust_buildkite_cron_pipeline));
        quote! {
            const _: () = {
                fn __rust_buildkite_cron_pipeline()
                    -> ::rust_buildkite::JsonSchemaForBuildkitePipelineConfigurationFiles
                {
                    #pipeline
                }
                ::rust_buildkite::inventory::submit! { #registration }
            };
        }
    }

    /// The `CronRegistration` value, using `pipeline_fn` to build its pipeline.
    fn registration_literal(&self, pipeline_fn: &TokenStream2) -> TokenStream2 {
        let (key, enabled) = (&self.key, self.enabled);
        let schedule = option_tokens(self.schedule.as_ref());
        let branch = option_tokens(self.branch.as_ref());
        let owner = option_tokens(self.owner.as_ref());
        quote! {
            ::rust_buildkite::CronRegistration {
                key: #key, schedule: #schedule, branch: #branch, enabled: #enabled,
                owner: #owner, pipeline: #pipeline_fn,
            }
        }
    }
}

fn option_tokens(value: Option<&impl ToTokens>) -> TokenStream2 {
    match value {
        Some(value) => quote! { Some(#value) },
        None => quote! { None },
    }
}
