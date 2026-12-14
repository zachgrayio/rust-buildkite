//! Shared shell-quoting and Buildkite interpolation-escaping primitives.

/// Escapes `$` as `$$` for Buildkite `pipeline upload` interpolation without quoting,
/// allowing shell syntax such as `"$BUILDKITE_BRANCH"` or `$(...)` to expand on the job agent.
#[must_use]
pub(crate) fn escape_buildkite_dollars(s: &str) -> String {
    s.replace('$', "$$")
}

/// Escapes single quotes for safe embedding inside a POSIX single-quoted string (`'...'`).
#[must_use]
pub(crate) fn escape_single_quotes(s: &str) -> String {
    s.replace('\'', r"'\''")
}

/// Wraps `s` in POSIX single quotes, escaping embedded single quotes and (when `escape_dollars`
/// is true) escaping `$` as `$$` for Buildkite `pipeline upload` interpolation.
#[must_use]
pub(crate) fn single_quote_shell(s: &str, escape_dollars: bool) -> String {
    let body = escape_single_quotes(s);
    let body = if escape_dollars {
        escape_buildkite_dollars(&body)
    } else {
        body
    };
    format!("'{body}'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_dollars_and_single_quotes() {
        assert_eq!(escape_buildkite_dollars("a $B $$(c)"), "a $$B $$$$(c)");
        assert_eq!(escape_single_quotes("it's"), r"it'\''s");
        assert_eq!(single_quote_shell("it's $10", true), r"'it'\''s $$10'");
        assert_eq!(single_quote_shell("it's $10", false), r"'it'\''s $10'");
    }
}
