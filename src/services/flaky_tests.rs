use crate::client::{ClientInner, ResponseExt};
use crate::types::{FlakyTest, FlakyTestsListOptions};
use std::sync::Arc;

#[derive(Clone)]
pub struct FlakyTestsService {
    inner: Arc<ClientInner>,
}

impl FlakyTestsService {
    pub(crate) fn new(inner: Arc<ClientInner>) -> Self {
        Self { inner }
    }

    pub async fn list(
        &self,
        org: &str,
        suite_slug: &str,
    ) -> Result<Vec<FlakyTest>, Box<dyn std::error::Error>> {
        self.list_with_options(org, suite_slug, None).await
    }

    pub async fn list_with_options(
        &self,
        org: &str,
        suite_slug: &str,
        opts: Option<FlakyTestsListOptions>,
    ) -> Result<Vec<FlakyTest>, Box<dyn std::error::Error>> {
        let url_path = format!(
            "v2/analytics/organizations/{}/suites/{}/flaky-tests",
            org, suite_slug
        );

        let mut qb = crate::services::query::QueryBuilder::new();
        if let Some(options) = opts {
            qb.pagination(options.page, options.per_page);
        }
        let url_path = qb.finish(url_path);

        let request = self
            .inner
            .new_request(reqwest::Method::GET, &url_path)
            .await?;
        let response = request.send().await?.buildkite_error_for_status().await?;
        Ok(response.json::<Vec<FlakyTest>>().await?)
    }
}
