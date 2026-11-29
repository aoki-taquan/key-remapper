# 署名に使う証明書。アドホック署名 (-) だとビルドのたびに macOS の権限を許可し直すことになる。
# Apple Development / Developer ID / 自己署名のコード署名証明書のどれかを指定すると、一度の許可で済む。
#   例: make install CODESIGN_IDENTITY="Apple Development: Your Name (XXXXXXXXXX)"
CODESIGN_IDENTITY ?= -
IDENTIFIER := com.a-taquan.key-remapper
PREFIX ?= $(HOME)/.local
BIN := target/release/key-remapper

.PHONY: build test install install-standalone uninstall corehid

build:
	cargo build --release
	codesign --force --options runtime --sign "$(CODESIGN_IDENTITY)" --identifier $(IDENTIFIER) $(BIN)

test:
	cargo test

# daemon (root) + agent。仮想キーボードのドライバ (Karabiner-DriverKit-VirtualHIDDevice) が必要
install: build
	sudo $(BIN) install

# ドライバなし。ユーザー権限のイベントタップで動く (機能に制約あり)
install-standalone: build
	mkdir -p $(PREFIX)/bin
	rm -f $(PREFIX)/bin/key-remapper
	cp $(BIN) $(PREFIX)/bin/key-remapper
	$(PREFIX)/bin/key-remapper install --standalone

uninstall:
	sudo $(BIN) uninstall

# CoreHID の仮想デバイス helper。App ID に HID Virtual Device (development) が必要
#   make corehid TEAM=XXXXXXXXXX
corehid:
	TEAM="$(TEAM)" ./corehid/build.sh
