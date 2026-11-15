# orochi developer/user entry points. `make` lists the targets.
SHELL := /bin/bash
PREFIX ?= $(HOME)/.local
OROCHI := ./target/debug/orochi
# `cargo install` warns when rust-toolchain.toml (or RUSTUP_TOOLCHAIN) picks the toolchain, so
# name the pinned one with `+` (rustup only; a cargo without rustup gets no `+`).
RUST_TOOLCHAIN := $(shell sed -n 's/^channel *= *"\(.*\)"/\1/p' rust-toolchain.toml)
CARGO_PIN := $(if $(shell command -v rustup 2>/dev/null),+$(RUST_TOOLCHAIN))

WEB_SOURCES := $(shell find web/src -type f 2>/dev/null) $(wildcard web/index.html web/package.json web/vite.config.ts web/svelte.config.js web/tsconfig*.json)

.DEFAULT_GOAL := help
.PHONY: help run stop dev mock web build install test check mac-app install-mac-app ios install-ios-app ios-archive ios-upload

help: ## List the targets
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | sed -E 's/:.*## /\t/' | awk -F'\t' '{printf "  make %-10s %s\n", $$1, $$2}'

run: web build ## Build everything, run the daemon in the foreground (Ctrl-C stops it) and open the UI
	@$(OROCHI) daemon --foreground --open

stop: build ## Gracefully stop a running orochi daemon (detached or foreground)
	@$(OROCHI) stop

dev: web/node_modules build ## Daemon + Vite hot-reload dev server (proxied to the daemon), opened with a `dev` session (token handed to the page in memory)
	@set -e; \
	OROCHI_NO_OPEN=1 $(OROCHI) daemon --foreground & D=$$!; \
	trap 'kill $$D 2>/dev/null || true; wait $$D 2>/dev/null || true' EXIT INT TERM; \
	BASE=$$($(OROCHI) profile list | awk '{o=($$1=="*")?1:0; if ($$(o+2)=="local") {print $$(o+3); exit}}'); \
	for i in $$(seq 1 100); do curl -s -o /dev/null "$$BASE/api/health" && break; sleep 0.2; done; \
	TOKEN=$$($(OROCHI) session new --client dev | tail -n 1); \
	cd web && OROCHI_DAEMON_URL="$$BASE" OROCHI_DEV_TOKEN="$$TOKEN" npm run dev -- $$([ -z "$$OROCHI_NO_OPEN" ] && echo --open)

mock: web/node_modules ## The web UI with mock data, no daemon
	cd web && npm run dev:mock

web: web/dist/index.html ## Build the web client (only when sources changed)

web/node_modules: web/package.json
	cd web && npm install
	@touch web/node_modules

web/dist/index.html: web/node_modules $(WEB_SOURCES)
	cd web && npm run build

build: ## Build the orochi binary (debug)
	cargo build

install: web ## Install `orochi` and the web assets under $(PREFIX) (default ~/.local)
	cargo $(CARGO_PIN) install --path crates/orochi-cli --root "$(PREFIX)" --locked
	mkdir -p "$(PREFIX)/share/orochi/web"
	rsync -a --delete web/dist/ "$(PREFIX)/share/orochi/web/"
	@echo "Installed $(PREFIX)/bin/orochi with web assets in $(PREFIX)/share/orochi/web (found automatically)."
	@case ":$$PATH:" in *":$(PREFIX)/bin:"*) ;; *) echo "Add $(PREFIX)/bin to your PATH.";; esac

update: install ## Install, wait for running sub-work (orochi drain), restart the daemon (launchd/systemd service or detached); open clients reload themselves
	@if launchctl print "gui/$$(id -u)/dev.orochi.daemon" >/dev/null 2>&1 || systemctl --user is-active --quiet orochi.service 2>/dev/null; then \
		"$(PREFIX)/bin/orochi" drain || { echo "Restart cancelled; the daemon keeps running."; exit 1; }; \
	fi
	@if launchctl print "gui/$$(id -u)/dev.orochi.daemon" >/dev/null 2>&1; then \
		launchctl kickstart -k "gui/$$(id -u)/dev.orochi.daemon" && echo "Restarted the launchd service."; \
	elif systemctl --user is-active --quiet orochi.service 2>/dev/null; then \
		systemctl --user restart orochi.service && echo "Restarted the systemd service."; \
	else \
		"$(PREFIX)/bin/orochi" stop >/dev/null 2>&1 || true; \
		"$(PREFIX)/bin/orochi" start; \
	fi

test: ## Rust workspace tests and web unit tests
	cargo test --workspace
	cd web && npm test

check: web/node_modules ## fmt check, clippy, svelte-check, vitest
	cargo fmt --all -- --check
	cargo clippy --workspace --all-targets -- -D warnings
	cd web && npm run check && npm test

mac-app: ## Build the native macOS app at target/Orochi.app (Xcode CLT only)
	apps/macos/build.sh target

install-mac-app: mac-app ## Copy Orochi.app to ~/Applications
	mkdir -p "$(HOME)/Applications"
	rm -rf "$(HOME)/Applications/Orochi.app"
	cp -R target/Orochi.app "$(HOME)/Applications/Orochi.app"

ios: web ## Build the iOS app for the simulator (unsigned; needs Xcode)
	DEVELOPER_DIR=$${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer} xcodebuild -project apps/ios/Orochi.xcodeproj -scheme Orochi -destination 'generic/platform=iOS Simulator' -configuration Debug CODE_SIGNING_ALLOWED=NO -derivedDataPath target/ios/dd build

install-ios-app: web ## Build the iOS app and install it on your paired iPhone (needs Local.xcconfig)
	apps/ios/scripts/install-device.sh

ios-archive: web ## Archive and export the iOS app for TestFlight to target/ios (needs Local.xcconfig)
	apps/ios/scripts/archive.sh

ios-upload: web ## Archive the iOS app and upload it to App Store Connect / TestFlight
	apps/ios/scripts/archive.sh --upload
