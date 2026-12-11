build:
    cargo build --workspace --locked

fmt:
    cargo fmt --all

lint:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    @command -v cargo-deny >/dev/null 2>&1 || { echo "cargo-deny is not installed: cargo install cargo-deny --locked" >&2; exit 1; }
    cargo deny check
    @command -v cargo-machete >/dev/null 2>&1 || { echo "cargo-machete is not installed: cargo install cargo-machete --locked" >&2; exit 1; }
    cargo machete
    sh tests/tooling/comments-gate.sh

test:
    cargo nextest run --workspace --locked
    cargo test --workspace --doc --locked

check: lint test

shellcheck:
    git ls-files -z -- '*.sh' | xargs -0 -r shellcheck
