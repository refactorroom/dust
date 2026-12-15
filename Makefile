.PHONY: build install universal

CARGO ?= cargo
PREFIX_BIN ?= $(HOME)/.cargo/bin
UNIVERSAL_DIR := target/universal-apple-darwin/release

build:
	$(CARGO) build --release

install: build
	install -d "$(PREFIX_BIN)"
	install -m 755 target/release/dust "$(PREFIX_BIN)/dust"
	@echo "Installed dust to $(PREFIX_BIN)/dust"
	@if [ -x /opt/homebrew/bin/dust ] || [ -x /usr/local/bin/dust ]; then \
		echo "Note: Another 'dust' binary (such as bootandy/dust via Homebrew) was found."; \
		echo "Ensure $(PREFIX_BIN) appears before /opt/homebrew/bin and /usr/local/bin in your PATH."; \
	else \
		echo "Note: If bootandy/dust is installed elsewhere, ensure $(PREFIX_BIN) comes first in your PATH."; \
	fi

universal:
	$(CARGO) build --release --target aarch64-apple-darwin
	$(CARGO) build --release --target x86_64-apple-darwin
	install -d "$(UNIVERSAL_DIR)"
	lipo -create -output "$(UNIVERSAL_DIR)/dust" \
		target/aarch64-apple-darwin/release/dust \
		target/x86_64-apple-darwin/release/dust
