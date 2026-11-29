# ソースから入れる場合:
#   make install                     … ビルドして、この Mac の証明書とプロファイルで署名して入れる
#   make install IDENTITY="Apple Development: ..."   … 証明書を指定する場合
#   make install PROFILE=path/to.provisionprofile   … プロファイルを指定する場合
# 署名は `key-remapper install --sign` が行う (証明書はキーチェーン、プロファイルは
# ~/Library/Developer/Xcode/UserData/Provisioning Profiles か ~/Library/MobileDevice/Provisioning Profiles から探す)。
IDENTITY ?=
PROFILE ?=
IDENTIFIER := com.a-taquan.key-remapper
PREFIX ?= $(HOME)/.local
BIN := target/release/key-remapper
SIGN_ARGS := --sign $(if $(IDENTITY),--identity "$(IDENTITY)") $(if $(PROFILE),--profile "$(PROFILE)")

.PHONY: build helper test install install-standalone uninstall corehid

# 開発用のビルド (アドホック署名。install --sign で署名し直す)
build:
	cargo build --release
	codesign --force --options runtime --sign - --identifier $(IDENTIFIER) $(BIN)

# CoreHID の helper (署名なし。Xcode 不要)
helper:
	./corehid/build-helper.sh

test:
	cargo test

# daemon (root) + agent
install: build helper
	sudo $(BIN) install $(SIGN_ARGS)

# ドライバなし。ユーザー権限のイベントタップで動く (機能に制約あり)
install-standalone: build
	mkdir -p $(PREFIX)/bin
	rm -f $(PREFIX)/bin/key-remapper
	cp $(BIN) $(PREFIX)/bin/key-remapper
	$(PREFIX)/bin/key-remapper install --standalone

uninstall:
	sudo $(BIN) uninstall

# Xcode の自動署名で helper を作る (プロファイルの取得と Mac の登録も Xcode が行う)。
# プロファイルを手で用意しない場合に、最初に一度だけ使う
#   make corehid TEAM=XXXXXXXXXX
corehid:
	TEAM="$(TEAM)" ./corehid/build.sh
