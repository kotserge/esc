# Show the available recipes.
default:
    @just --list

# Run the unit, integration and doc tests.
test:
    cargo test

# Format-check, lint and build the docs, all with warnings denied.
check:
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
