use std::collections::HashSet;
#[cfg(feature = "bazel")]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(feature = "bazel")]
pub(crate) static WARNED_NO_WORKSPACE: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "bazel")]
pub(crate) fn warn_no_workspace_once() {
    if !WARNED_NO_WORKSPACE.swap(true, Ordering::Relaxed) {
        eprintln!("warning: Bazel workspace not found, skipping compile-time validation.");
    }
}

/// Check if compile-time validation should be skipped.
/// Set BUILDKITE_SKIP_COMPTIME_VALIDATION=1 to skip all compile-time checks
/// while preserving runtime validation. Useful for Bazel builds where
/// file paths aren't available at compile time.
pub(crate) fn should_skip_comptime_validation() -> bool {
    std::env::var("BUILDKITE_SKIP_COMPTIME_VALIDATION").is_ok()
}

pub(crate) const SHELL_BUILTINS: &[&str] = &[
    // nb: POSIX builtins
    ".",
    ":",
    "[",
    "alias",
    "bg",
    "cd",
    "command",
    "eval",
    "exec",
    "exit",
    "export",
    "fc",
    "fg",
    "getopts",
    "hash",
    "jobs",
    "kill",
    "newgrp",
    "pwd",
    "read",
    "readonly",
    "return",
    "set",
    "shift",
    "source",
    "test",
    "times",
    "trap",
    "type",
    "ulimit",
    "umask",
    "unalias",
    "unset",
    "wait",
    // nb: bash builtins because we always force bash. need to extend this if
    // support for other shells is added.
    "bind",
    "builtin",
    "caller",
    "compgen",
    "complete",
    "compopt",
    "declare",
    "dirs",
    "disown",
    "enable",
    "help",
    "history",
    "let",
    "local",
    "logout",
    "mapfile",
    "popd",
    "printf",
    "pushd",
    "readarray",
    "shopt",
    "suspend",
    "typeset",
];

/// Expand known expect_env keywords to their literal values.
/// These are recognized by the macro and expanded inline.
pub(crate) fn expand_known_env_list(ident: &str) -> Option<&'static [&'static str]> {
    match ident {
        "SHELL_ENV" => Some(&[
            "HOME", "PATH", "USER", "SHELL", "PWD", "OLDPWD", "TERM", "HOSTNAME", "LANG", "LC_ALL",
            "TZ", "TMPDIR",
        ]),
        "BUILDKITE_ENV" => Some(&[
            "BUILDKITE",
            "BUILDKITE_AGENT_ID",
            "BUILDKITE_AGENT_NAME",
            "BUILDKITE_BRANCH",
            "BUILDKITE_BUILD_AUTHOR",
            "BUILDKITE_BUILD_AUTHOR_EMAIL",
            "BUILDKITE_BUILD_CHECKOUT_PATH",
            "BUILDKITE_BUILD_CREATOR",
            "BUILDKITE_BUILD_CREATOR_EMAIL",
            "BUILDKITE_BUILD_ID",
            "BUILDKITE_BUILD_NUMBER",
            "BUILDKITE_BUILD_URL",
            "BUILDKITE_COMMAND",
            "BUILDKITE_COMMAND_EXIT_STATUS",
            "BUILDKITE_COMMIT",
            "BUILDKITE_GROUP_ID",
            "BUILDKITE_GROUP_KEY",
            "BUILDKITE_GROUP_LABEL",
            "BUILDKITE_JOB_ID",
            "BUILDKITE_LABEL",
            "BUILDKITE_MESSAGE",
            "BUILDKITE_ORGANIZATION_ID",
            "BUILDKITE_ORGANIZATION_SLUG",
            "BUILDKITE_PARALLEL_JOB",
            "BUILDKITE_PARALLEL_JOB_COUNT",
            "BUILDKITE_PIPELINE_DEFAULT_BRANCH",
            "BUILDKITE_PIPELINE_ID",
            "BUILDKITE_PIPELINE_NAME",
            "BUILDKITE_PIPELINE_SLUG",
            "BUILDKITE_PULL_REQUEST",
            "BUILDKITE_PULL_REQUEST_BASE_BRANCH",
            "BUILDKITE_PULL_REQUEST_DRAFT",
            "BUILDKITE_PULL_REQUEST_REPO",
            "BUILDKITE_REBUILT_FROM_BUILD_ID",
            "BUILDKITE_REBUILT_FROM_BUILD_NUMBER",
            "BUILDKITE_REPO",
            "BUILDKITE_RETRY_COUNT",
            "BUILDKITE_SOURCE",
            "BUILDKITE_STEP_ID",
            "BUILDKITE_STEP_KEY",
            "BUILDKITE_TAG",
            "BUILDKITE_TIMEOUT",
            "BUILDKITE_TRIGGERED_FROM_BUILD_ID",
            "BUILDKITE_TRIGGERED_FROM_BUILD_NUMBER",
            "BUILDKITE_TRIGGERED_FROM_BUILD_PIPELINE_SLUG",
            "CI",
        ]),
        "CI_ENV" => Some(&["CI", "CI_BUILD_NUMBER", "CI_COMMIT_SHA", "CI_BRANCH"]),
        _ => None,
    }
}

/// Discover all environment variables on the host machine at compile time.
/// This provides the default expect_env list.
pub(crate) fn discover_host_env_vars() -> HashSet<String> {
    std::env::vars().map(|(k, _)| k).collect()
}

/// Discover all executable commands in the host machine's PATH at compile time,
/// plus shell builtins. This provides the default allowed_commands list.
pub(crate) fn discover_host_path_commands() -> HashSet<String> {
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    let mut commands = HashSet::new();
    for builtin in SHELL_BUILTINS {
        commands.insert((*builtin).to_string());
    }

    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(':') {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_file() {
                        #[cfg(unix)]
                        {
                            if let Ok(metadata) = path.metadata() {
                                let mode = metadata.permissions().mode();
                                if mode & 0o111 != 0
                                    && let Some(name) = path.file_name()
                                    && let Some(name_str) = name.to_str()
                                {
                                    commands.insert(name_str.to_string());
                                }
                            }
                        }
                        #[cfg(not(unix))]
                        {
                            if let Some(name) = path.file_name()
                                && let Some(name_str) = name.to_str()
                            {
                                commands.insert(name_str.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    commands
}

/// Strip the `r#` prefix from raw identifiers.
/// This allows users to write `r#if` or `r#async` to use Rust keywords as field names.
pub(crate) fn strip_raw_ident(s: &str) -> &str {
    s.strip_prefix("r#").unwrap_or(s)
}
