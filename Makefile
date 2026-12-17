.PHONY: check fmt clippy test kernel docs

check: fmt clippy test kernel docs

fmt:
	cargo fmt --all -- --check

clippy:
	cargo clippy --workspace --all-targets --locked -- -D warnings

test:
	cargo test --workspace --locked

kernel:
	cargo build --package ferrum-kernel --bin kernel --features kernel-image --target x86_64-unknown-none --locked
	python3 scripts/check-kernel-elf.py target/x86_64-unknown-none/debug/kernel

docs:
	python3 scripts/check-docs.py
