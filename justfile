set shell := ["bash", "-lc"]

default: build

fmt:
    cargo fmt

clippy:
    RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --all-features --locked

test:
    RUSTFLAGS="-D warnings" cargo test --workspace --locked

build:
    cargo build --workspace --locked

ci:
    just fmt
    just clippy
    just test
    just golden

docs:
    mdbook build docs

goldens:cli:
    cargo run -p frontide_examples_goldens

examples:
    cargo run -p frontide_examples_runner -- list

golden:
    cargo run -p frontide_examples_goldens --release
