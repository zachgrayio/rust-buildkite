use std::fmt::Display;

/// Small helper for appending optional query parameters to Buildkite API paths.
#[derive(Default)]
pub(crate) struct QueryBuilder {
    params: Vec<String>,
}

impl QueryBuilder {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn opt<V: Display>(&mut self, key: &str, value: Option<V>) -> &mut Self {
        if let Some(v) = value {
            self.params.push(format!("{key}={v}"));
        }
        self
    }

    pub(crate) fn pagination<P: Display, PP: Display>(
        &mut self,
        page: Option<P>,
        per_page: Option<PP>,
    ) -> &mut Self {
        self.opt("page", page).opt("per_page", per_page)
    }

    pub(crate) fn finish(self, base: String) -> String {
        if self.params.is_empty() {
            base
        } else {
            format!("{base}?{}", self.params.join("&"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_empty_and_populated_queries() {
        let empty = QueryBuilder::new().finish("v2/test".to_string());
        assert_eq!(empty, "v2/test");

        let mut qb = QueryBuilder::new();
        qb.opt("name", Some("agent-1"))
            .opt::<&str>("missing", None)
            .pagination(Some(2u32), Some(50u32));
        assert_eq!(
            qb.finish("v2/test".to_string()),
            "v2/test?name=agent-1&page=2&per_page=50"
        );
    }
}
