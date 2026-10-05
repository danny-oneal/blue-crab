BINARY  := blue-crab
VERSION ?= $(shell git describe --tags --always --dirty 2>/dev/null || echo dev)
CARGO   ?= cargo
NIGHTLY ?= nightly
HOST    := $(shell rustc -vV 2>/dev/null | sed -n 's/^host: //p')

.PHONY: build test race lint vuln-check clean pre-flight

build:
	BLUE_CRAB_VERSION=$(VERSION) $(CARGO) build --release --locked
	mkdir -p bin
	cp target/release/$(BINARY) bin/$(BINARY)

test:
	$(CARGO) test --locked

# Runs the test suite under ThreadSanitizer. Requires the nightly toolchain
# with the rust-src component (rustup toolchain install nightly --component rust-src).
race:
	RUSTFLAGS="-Zsanitizer=thread" \
	$(CARGO) +$(NIGHTLY) test --locked -Zbuild-std --target $(HOST) \
		--target-dir target/tsan --lib --bins --tests

vuln-check:
	$(CARGO) audit

lint:
	$(CARGO) fmt --all --check
	$(CARGO) clippy --locked --all-targets -- -D warnings

clean:
	$(CARGO) clean
	rm -rf bin

pre-flight: test race vuln-check lint
