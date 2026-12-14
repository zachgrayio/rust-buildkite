//! Command-scoped environment modifications rendered via POSIX `env`.
//!
//! Scoping environment overrides to an individual command (`env -u K1 ... K2=V2 <cmd>`) keeps
//! `buildkite-agent` hooks, artifact uploads, and pipeline uploads running with the agent's own
//! environment (for example, its instance-profile IAM role) while only the command sees the
//! overridden variables.

/// Command-scoped environment unset/set rules for use with `cmd!(..., env: ...)` and
/// `bazel!(..., env: ...)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CmdEnv<'a> {
    /// Environment variables to remove before invoking the command (`env -u VAR`).
    pub unset: &'a [&'a str],
    /// Environment variables to set before invoking the command (`KEY=VALUE`).
    pub set: &'a [(&'a str, &'a str)],
}

impl<'a> CmdEnv<'a> {
    /// An empty `CmdEnv` that leaves commands unchanged.
    pub const EMPTY: Self = Self {
        unset: &[],
        set: &[],
    };

    /// Returns `true` when no variables are unset or set.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.unset.is_empty() && self.set.is_empty()
    }

    /// Prefixes `command` with `env [-u VAR]... [KEY=VALUE]... <command>`.
    ///
    /// Returns `command` unchanged when [`Self::is_empty`] is true.
    #[must_use]
    pub fn wrap_command(&self, command: &str) -> String {
        if self.is_empty() {
            return command.to_string();
        }
        let mut parts = Vec::with_capacity(1 + self.unset.len() * 2 + self.set.len() + 1);
        parts.push("env".to_string());
        for var in self.unset {
            assert_valid_env_name(var);
            parts.push("-u".to_string());
            parts.push((*var).to_string());
        }
        for (key, value) in self.set {
            assert_valid_env_name(key);
            parts.push(format!("{key}={}", shell_value(value)));
        }
        parts.push(command.to_string());
        parts.join(" ")
    }

    /// Same as [`Self::wrap_command`], and for `bazel test ...` commands also forwards each
    /// variable in [`Self::set`] via `--test_env=<KEY>` so Bazel's test sandbox receives them.
    #[must_use]
    pub fn wrap_bazel_command(&self, command: &str) -> String {
        let forwarded = if self.set.is_empty() {
            command.to_string()
        } else {
            insert_bazel_test_env(command, self.set)
        };
        self.wrap_command(&forwarded)
    }
}

fn assert_valid_env_name(name: &str) {
    let valid = !name.is_empty()
        && name
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    assert!(
        valid,
        "invalid environment variable name in CmdEnv: {name:?}"
    );
}

fn shell_value(value: &str) -> String {
    let is_plain = !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./:@+,-".contains(&b));
    if is_plain {
        value.to_string()
    } else {
        crate::shell::single_quote_shell(value, true)
    }
}

/// Quotes a single argument for a Buildkite step shell command and escapes `$` as `$$` so
/// Buildkite's `pipeline upload` interpolation leaves it for the job's shell.
///
/// Plain tokens (`[a-zA-Z0-9_@%+=:,./-]`) are returned unchanged.
#[must_use]
pub fn quote_buildkite_arg(s: &str) -> String {
    let inert = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if !s.is_empty() && s.chars().all(inert) {
        return s.to_string();
    }
    if s.contains('\'') && !s.contains('$') {
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        for c in s.chars() {
            if matches!(c, '\\' | '"' | '`') {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('"');
        return out;
    }
    let body = crate::shell::escape_single_quotes(s).replace(r"\$", r"\''$");
    let body = crate::shell::escape_buildkite_dollars(&body);
    format!("'{body}'")
}

/// Escapes `$` as `$$` for Buildkite `pipeline upload` interpolation without single-quoting,
/// allowing shell syntax such as `"$BUILDKITE_BRANCH"` or `$(...)` to expand on the job agent.
#[must_use]
pub fn escape_buildkite_dollars(s: &str) -> String {
    crate::shell::escape_buildkite_dollars(s)
}

fn insert_bazel_test_env(command: &str, set: &[(&str, &str)]) -> String {
    // Walk byte offsets of whitespace-separated tokens up to the Bazel verb so quoted args
    // after the verb keep their exact spacing.
    let bytes = command.as_bytes();
    let len = bytes.len();
    let mut pos = 0;

    let next_token = |p: &mut usize| -> Option<(usize, usize)> {
        while *p < len && bytes[*p].is_ascii_whitespace() {
            *p += 1;
        }
        if *p >= len {
            return None;
        }
        let start = *p;
        while *p < len && !bytes[*p].is_ascii_whitespace() {
            *p += 1;
        }
        Some((start, *p))
    };

    let Some((b_start, b_end)) = next_token(&mut pos) else {
        return command.to_string();
    };
    if &command[b_start..b_end] != "bazel" {
        return command.to_string();
    }

    // Find the Bazel verb after `bazel` and any startup options (including separated
    // `--option value` pairs).
    let mut verb_end = None;
    let mut prev_flag_without_value = false;
    while let Some((t_start, t_end)) = next_token(&mut pos) {
        let tok = &command[t_start..t_end];
        if tok.starts_with('-') {
            prev_flag_without_value = !tok.contains('=');
            continue;
        }
        if prev_flag_without_value && !is_bazel_verb(tok) {
            prev_flag_without_value = false;
            continue;
        }
        if tok == "test" {
            verb_end = Some(t_end);
        }
        break;
    }
    let Some(verb_end) = verb_end else {
        return command.to_string();
    };

    let tail = &command[verb_end..];
    let tail_tokens: Vec<&str> = tail.split_whitespace().collect();
    let mut extra: Vec<String> = Vec::new();
    for (key, _) in set {
        assert_valid_env_name(key);
        let flag = format!("--test_env={key}");
        if !tail_tokens
            .iter()
            .any(|t| *t == flag || t.starts_with(&format!("{flag}=")))
        {
            extra.push(flag);
        }
    }
    if extra.is_empty() {
        return command.to_string();
    }

    format!("{} {}{}", &command[..verb_end], extra.join(" "), tail)
}

fn is_bazel_verb(token: &str) -> bool {
    matches!(
        token,
        "analyze-profile"
            | "aquery"
            | "build"
            | "canonicalize-flags"
            | "clean"
            | "coverage"
            | "cquery"
            | "dump"
            | "fetch"
            | "help"
            | "info"
            | "license"
            | "mobile-install"
            | "mod"
            | "print_action"
            | "query"
            | "run"
            | "shutdown"
            | "sync"
            | "test"
            | "vendor"
            | "version"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_cmd_env_returns_command_unchanged() {
        assert_eq!(CmdEnv::EMPTY.wrap_command("echo hi"), "echo hi");
        assert_eq!(
            CmdEnv::EMPTY.wrap_bazel_command("bazel test //a:b"),
            "bazel test //a:b"
        );
    }

    #[test]
    fn wraps_unset_and_set_in_order() {
        const ENV: CmdEnv = CmdEnv {
            unset: &["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY"],
            set: &[
                ("AWS_PROFILE", "hz-dev-ci-s3"),
                ("AWS_CONFIG_FILE", "/tmp/.hz-dev-ci-s3.aws-config"),
                ("AWS_SDK_LOAD_CONFIG", "1"),
            ],
        };
        assert_eq!(
            ENV.wrap_command("bazel run //x:y"),
            "env -u AWS_ACCESS_KEY_ID -u AWS_SECRET_ACCESS_KEY \
             AWS_PROFILE=hz-dev-ci-s3 AWS_CONFIG_FILE=/tmp/.hz-dev-ci-s3.aws-config \
             AWS_SDK_LOAD_CONFIG=1 bazel run //x:y"
        );
    }

    #[test]
    fn quotes_values_with_spaces_or_metacharacters() {
        let env = CmdEnv {
            unset: &[],
            set: &[("GREETING", "hello 'world'"), ("EMPTY", "")],
        };
        assert_eq!(
            env.wrap_command("echo $GREETING"),
            "env GREETING='hello '\\''world'\\''' EMPTY='' echo $GREETING"
        );
    }

    #[test]
    fn wrap_bazel_command_forwards_test_env_only_for_bazel_test() {
        const ENV: CmdEnv = CmdEnv {
            unset: &["AWS_PROFILE"],
            set: &[("AWS_PROFILE", "dev"), ("AWS_SDK_LOAD_CONFIG", "1")],
        };
        assert_eq!(
            ENV.wrap_bazel_command("bazel test //x:t"),
            "env -u AWS_PROFILE AWS_PROFILE=dev AWS_SDK_LOAD_CONFIG=1 \
             bazel test --test_env=AWS_PROFILE --test_env=AWS_SDK_LOAD_CONFIG //x:t"
        );
        assert_eq!(
            ENV.wrap_bazel_command("bazel run //x:r"),
            "env -u AWS_PROFILE AWS_PROFILE=dev AWS_SDK_LOAD_CONFIG=1 bazel run //x:r"
        );
        // Does not duplicate an already-present --test_env flag.
        assert_eq!(
            ENV.wrap_bazel_command("bazel test --test_env=AWS_PROFILE //x:t"),
            "env -u AWS_PROFILE AWS_PROFILE=dev AWS_SDK_LOAD_CONFIG=1 \
             bazel test --test_env=AWS_SDK_LOAD_CONFIG --test_env=AWS_PROFILE //x:t"
        );
    }

    #[test]
    #[should_panic(expected = "invalid environment variable name")]
    fn rejects_invalid_env_var_name() {
        let env = CmdEnv {
            unset: &["BAD;NAME"],
            set: &[],
        };
        let _ = env.wrap_command("true");
    }

    #[test]
    fn quote_buildkite_arg_leaves_plain_and_quotes_metachars_and_dollars() {
        assert_eq!(quote_buildkite_arg("--pr-num=123"), "--pr-num=123");
        assert_eq!(quote_buildkite_arg("//pkg:target"), "//pkg:target");
        assert_eq!(
            quote_buildkite_arg("--mocha_args=--output out --tests @smoke"),
            "'--mocha_args=--output out --tests @smoke'"
        );
        assert_eq!(quote_buildkite_arg("*.csv,*.json"), "'*.csv,*.json'");
        assert_eq!(quote_buildkite_arg("a$b"), "'a$$b'");
        assert_eq!(
            quote_buildkite_arg("attr(tags, 'foo', //...)"),
            "\"attr(tags, 'foo', //...)\""
        );
        assert_eq!(
            escape_buildkite_dollars("--branch=\"$BUILDKITE_BRANCH\""),
            "--branch=\"$$BUILDKITE_BRANCH\""
        );
    }

    #[test]
    fn wrap_bazel_command_preserves_quoted_spaces_after_verb() {
        const ENV: CmdEnv = CmdEnv {
            unset: &[],
            set: &[("AWS_PROFILE", "dev")],
        };
        assert_eq!(
            ENV.wrap_bazel_command("bazel --block_for_lock test //x:t -- '--arg=a  b'"),
            "env AWS_PROFILE=dev bazel --block_for_lock test --test_env=AWS_PROFILE //x:t -- '--arg=a  b'"
        );
    }

    #[test]
    fn wrap_bazel_command_handles_separated_startup_option_value() {
        const ENV: CmdEnv = CmdEnv {
            unset: &[],
            set: &[("AWS_PROFILE", "dev")],
        };
        assert_eq!(
            ENV.wrap_bazel_command("bazel --output_base /tmp/base test //x:t"),
            "env AWS_PROFILE=dev bazel --output_base /tmp/base test --test_env=AWS_PROFILE //x:t"
        );
        assert_eq!(
            ENV.wrap_bazel_command("bazel --output_base /tmp/base run //x:test"),
            "env AWS_PROFILE=dev bazel --output_base /tmp/base run //x:test"
        );
    }

    #[test]
    fn escapes_dollars_in_cmd_env_values_for_pipeline_upload() {
        let env = CmdEnv {
            unset: &[],
            set: &[("TOKEN", "a$TOKEN")],
        };
        assert_eq!(env.wrap_command("true"), "env TOKEN='a$$TOKEN' true");
    }
}
