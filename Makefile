.PHONY: build cli install universal app

export PATH := $(PATH):$(HOME)/.cargo/bin:/opt/homebrew/opt/rustup/bin:/usr/local/opt/rustup/bin
CARGO ?= $(shell PATH="$(PATH)" command -v cargo || echo cargo)
PREFIX_BIN ?= $(HOME)/.cargo/bin
UNIVERSAL_DIR := target/universal-apple-darwin/release

build: app

cli:
	$(CARGO) build --release
	install -d build
	install -m 755 target/release/dust build/dust

install: cli
	install -d "$(PREFIX_BIN)"
	install -m 755 build/dust "$(PREFIX_BIN)/dust"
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

APP := build/Dust.app/Contents
app: cli
	install -d "$(APP)/MacOS" "$(APP)/Resources"
	sh macos/icon.sh "$(APP)/Resources/Dust.icns"
	install -m 644 build/Dust.iconset/icon_256x256.png "$(APP)/Resources/mascot.png"
	install -m 644 macos/Info.plist "$(APP)/Info.plist"
	install -m 755 build/dust "$(APP)/MacOS/dust-cli"
	swiftc -target $(shell uname -m)-apple-macosx14.0 -parse-as-library -O macos/*.swift -o "$(APP)/MacOS/Dust"
	codesign --force --sign - build/Dust.app
