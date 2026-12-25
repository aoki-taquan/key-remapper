# Installing from source:
#   make install                     ... build, sign with this Mac's certificate and profile, and install
#   make install IDENTITY="Apple Development: ..."   ... to choose the certificate
#   make install PROFILE=path/to.provisionprofile   ... to choose the profile
# Signing is done by `key-remapper install --sign` (the certificate is looked up in the keychain, the profile in
# ~/Library/Developer/Xcode/UserData/Provisioning Profiles or ~/Library/MobileDevice/Provisioning Profiles).
IDENTITY ?=
PROFILE ?=
IDENTIFIER := com.a-taquan.key-remapper
PREFIX ?= $(HOME)/.local
BIN := target/release/key-remapper
SIGN_ARGS := --sign $(if $(IDENTITY),--identity "$(IDENTITY)") $(if $(PROFILE),--profile "$(PROFILE)")

VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
DIST := target/dist
DIST_NAME := key-remapper-v$(VERSION)-macos-universal

.PHONY: build helper test install install-standalone uninstall corehid dist dist-build dist-sign dist-package

# Development build (ad-hoc signed; install --sign re-signs it)
build:
	cargo build --release
	codesign --force --options runtime --sign - --identifier $(IDENTIFIER) $(BIN)

# CoreHID helper (unsigned; Xcode not required)
helper:
	./corehid/build-helper.sh

test:
	cargo test

# daemon (root) + agent
install: build helper
	sudo $(BIN) install $(SIGN_ARGS)

# No driver. Runs via an event tap with user privileges (with some limitations)
install-standalone: build
	mkdir -p $(PREFIX)/bin
	rm -f $(PREFIX)/bin/key-remapper
	cp $(BIN) $(PREFIX)/bin/key-remapper
	$(PREFIX)/bin/key-remapper install --standalone

uninstall:
	sudo $(BIN) uninstall

# Build the helper with Xcode automatic signing (Xcode also fetches the profile and registers the Mac).
# Use this once, up front, if you are not preparing a profile by hand
#   make corehid TEAM=XXXXXXXXXX
corehid:
	TEAM="$(TEAM)" ./corehid/build.sh

# Release tarball (universal) in target/dist. Needs both Rust targets:
#   rustup target add aarch64-apple-darwin x86_64-apple-darwin
#
#   make dist                       ... ad-hoc signed; each Mac signs it with `install --sign`
#   make dist DIST_PROFILE=path/to/DeveloperID.provisionprofile NOTARY_PROFILE=name
#                                   ... signed with Developer ID and notarized; installs anywhere with a plain
#                                       `sudo key-remapper install`. See corehid/sign-release.sh for the
#                                       requirements and the other ways to pass notary credentials
# Contents:
#   bin/key-remapper
#   libexec/key-remapper/key-remapper-vhid.app
#   share/key-remapper/{examples,docs,README*.md,PRIVACY*.md,LICENSE-*}
#
# The three steps are separate targets so that the Release workflow can bring in the signing key only after
# everything is built (no build script ever runs while the key is on the machine).
DIST_PROFILE ?=
dist:
	$(MAKE) dist-build
	$(MAKE) dist-sign
	$(MAKE) dist-package

# Build the universal binary and the helper (ad-hoc signed) in target/dist/build
dist-build:
	cargo build --release --locked --target aarch64-apple-darwin
	cargo build --release --locked --target x86_64-apple-darwin
	rm -rf $(DIST)
	mkdir -p $(DIST)/build
	lipo -create -output $(DIST)/build/key-remapper \
		target/aarch64-apple-darwin/release/key-remapper \
		target/x86_64-apple-darwin/release/key-remapper
	codesign --force --options runtime --sign - --identifier $(IDENTIFIER) $(DIST)/build/key-remapper
	./corehid/build-helper.sh $(DIST)/build

# Sign and notarize what dist-build made (does nothing without DIST_PROFILE)
dist-sign:
ifneq ($(DIST_PROFILE),)
	IDENTITY="$(IDENTITY)" PROFILE="$(DIST_PROFILE)" ./corehid/sign-release.sh $(DIST)/build
else
	@echo "DIST_PROFILE is not set: leaving the build ad-hoc signed"
endif

# Pack target/dist/build into the tarball
dist-package:
	rm -rf $(DIST)/pkg
	set -e; root=$(DIST)/pkg/$(DIST_NAME); \
	mkdir -p "$$root/bin" "$$root/libexec/key-remapper" "$$root/share/key-remapper"; \
	cp $(DIST)/build/key-remapper "$$root/bin/"; \
	ditto $(DIST)/build/key-remapper-vhid.app "$$root/libexec/key-remapper/key-remapper-vhid.app"; \
	cp -R examples docs README.md README.ja.md PRIVACY.md PRIVACY.ja.md LICENSE-MIT LICENSE-APACHE "$$root/share/key-remapper/"; \
	"$$root/bin/key-remapper" --version; \
	"$$root/bin/key-remapper" check --config "$$root/share/key-remapper/examples/full.toml" > /dev/null
	# macOS tar stores extended attributes as ._* files, so leave them out
	COPYFILE_DISABLE=1 tar --no-xattrs -C $(DIST)/pkg -czf $(DIST)/$(DIST_NAME).tar.gz $(DIST_NAME)
	cd $(DIST) && shasum -a 256 $(DIST_NAME).tar.gz > $(DIST_NAME).tar.gz.sha256
	@echo "built: $(DIST)/$(DIST_NAME).tar.gz"
