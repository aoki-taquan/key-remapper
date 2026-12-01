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

.PHONY: build helper test install install-standalone uninstall corehid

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
