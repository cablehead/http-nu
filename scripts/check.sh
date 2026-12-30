#!/bin/bash

set -euo pipefail

nu tests/test_router.nu
nu tests/test_html.nu
nu tests/test_datastar.nu
deno fmt README.md --check
cargo fmt --check --all
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings -W clippy::uninlined_format_args
cargo build -p nu_plugin_test
cargo test
cargo run -- eval tests/test_docs.nu
cargo run -- eval --datastar tests/test_docs.nu
cargo run -- eval examples/tao/test.nu
cargo run -- eval examples/2048/test/test.nu
