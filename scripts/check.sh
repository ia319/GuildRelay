#!/usr/bin/env bash
set -euo pipefail

# Check working files before Git normalizes line endings in the index.
if git grep --untracked -Il -e $'\r' -e $'^\xEF\xBB\xBF' -- .; then
    echo 'Use LF and UTF-8 without a BOM in the files listed above.' >&2
    exit 1
elif [[ $? != 1 ]]; then
    echo 'Git could not inspect the working tree.' >&2
    exit 1
fi

cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
