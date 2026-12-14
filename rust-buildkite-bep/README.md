# rust-buildkite-bep

Bazel Build Event Protocol types and dry-run helpers for `rust-buildkite`.

## Protobuf compiler

The build script uses the executable named by `PROTOC` when it is set. This lets
build systems supply a declared execution-platform tool instead of relying on a
vendored binary's compile-time manifest path. Paths with spaces are supported.
An invalid override fails the build rather than silently using another compiler.

When `PROTOC` is unset, the build keeps using `protoc-bin-vendored`, so ordinary
Cargo builds do not need a system protobuf compiler. Cargo reruns the build script
when the override changes.
