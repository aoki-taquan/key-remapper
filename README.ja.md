# key-remapper

[English](README.md) | 日本語

macOS 用のキーリマッパー。Karabiner-Elements の代わりに、設定は TOML 1 枚・GUI なしで、
QMK / kanata 並みの機能 (レイヤー、tap/hold、同時押し…) を使えるようにする。

- **設定ファイルは読むだけ**。ツールから書き換えないので dotfiles から symlink で置ける
- 保存すると自動で再読み込み。壊れた設定は弾いて前の設定のまま動き続ける (通知で知らせる)
- 物理キーボードを占有 (seize) して仮想キーボードに出力するので、パスワード入力欄
  (Secure Input) でも効き、キーボードごとに別の設定にできる
- 非常口: `left_control + spacebar + escape` 同時押しで即終了 (設定で変更可)

## 機能

| 機能 | 設定 |
|---|---|
| デバイスごとの 1:1 置き換え (Caps→Ctrl、⌘⇔⌥ など) | `[[device_map]]` |
| レイヤー (押している間 / 切り替え / 1 回だけ / 移動) | `layer:` `toggle:` `oneshot:` `to:` |
| 条件付きで自動的に有効になるレイヤー (アプリ・デバイス・変数・入力ソース) | `[layers.X] when = {...}` |
| tap / hold (3 つの判定方式、quick tap) | `{ tap = ..., hold = ..., mode = ... }` |
| 単押し (押している間は修飾キー、単独で離したら別のキー。lazy も可) | `{ alone = ..., hold = ... }` |
| タップダンス (押した回数で変わる) | `{ tap_dance = [...] }` |
| 同時押し (combo) | `[[combo]]` |
| リーダーキー (続けて打ったキー列でアクション) | `"leader"` + `[leader]` |
| ワンショット修飾キー / Caps Word | `sticky:shift` / `caps_word` |
| 修飾キー付きの置き換え (Emacs 風のカーソル移動など) | `[[rule]]` |
| マウスキー (加速つき)、スクロール、マウスボタン | `mouse:` `scroll:` `button1` |
| マウスのボタン置き換え、スクロール反転、速度 | `[[mouse]]` / `pointing = true` |
| メディアキー、Mission Control、Spotlight など | `play_or_pause` `mission_control` … |
| マクロ、文字列の入力 | `[...]` / `text:` |
| シェル実行、アプリ起動、通知 (ユーザー権限で実行) | `shell:` `open:` `notify:` |
| 変数 | `var:name=value` `var_toggle:name` + `when = { var = {...} }` |
| Karabiner の設定の変換 | `key-remapper import-karabiner` |

設定の書き方は [docs/configuration.ja.md](docs/configuration.ja.md)。例:
- [`examples/config.toml`](examples/config.toml) — Karabiner の設定をそのまま移植したもの
- [`examples/full.toml`](examples/full.toml) — 全機能の例 (MacBook 内蔵キーボードに 40% 配列を載せる)

## はじめかた

詳しくは [docs/install.ja.md](docs/install.ja.md)。

1. **仮想キーボードを選ぶ**

   | 方式 | 必要なもの |
   |---|---|
   | corehid (自作) | Apple Developer Program、HID Virtual Device を割り当てた App ID、その Mac を含むプロファイル |
   | vhid | [Karabiner-DriverKit-VirtualHIDDevice](https://github.com/pqrs-org/Karabiner-DriverKit-VirtualHIDDevice) (Karabiner-Elements に入っている) |
   | standalone | なし (キーボードごとの条件・メディアキー・Secure Input 中は使えない) |

2. **入れる**: [Release](https://github.com/aoki-taquan/key-remapper/releases) の tarball (Rust 不要)、
   Nix の flake (`github:aoki-taquan/key-remapper`)、またはソースから `make install`

3. **設定を置いて登録する** (Karabiner-Elements は終了しておく)

   ```sh
   mkdir -p ~/.config/key-remapper
   key-remapper import-karabiner > ~/.config/key-remapper/config.toml
   key-remapper check
   sudo key-remapper install --sign     # vhid だけなら --sign なしでもよい。ドライバなしは install --standalone
   ```

   配布物は署名していない。`--sign` がその Mac のキーチェーンの証明書とプロファイルで署名してから入れる
   (署名用の秘密鍵を CI に置かないため)。

4. **入力監視を許可して確かめる**: ダイアログが出たら許可する。`key-remapper status` で
   `ready=true` と、変換したいキーボードが `Seize opened=true` になっていれば動いている

困ったら `left_control + spacebar + escape` の同時押しで即終了する。ほかは [困ったとき](docs/install.ja.md#困ったとき)。

## コマンド

```
check / devices / monitor / keys      設定の検証、デバイス一覧、押したキーの名前、キー名一覧
import-karabiner [PATH]               karabiner.json を変換 (既定 ~/.config/karabiner/karabiner.json)
status / reload / pause / resume      動作中のものを操作
install [--sign] [--standalone] [--print]
                                      launchd に登録 (--sign は署名してから。--print は plist を表示するだけ)
uninstall / restart
```

ログ: `/Library/Logs/key-remapper/daemon.log` (admin だけが読める)、`~/Library/Logs/key-remapper/agent.log`

## ドキュメント

- [docs/install.ja.md](docs/install.ja.md) — インストール、新しい Mac の準備、アップデート、アンインストール、困ったとき
- [docs/configuration.ja.md](docs/configuration.ja.md) — 設定リファレンス、dotfiles との組み合わせ
- [docs/architecture.ja.md](docs/architecture.ja.md) — 仕組み、ログイン画面、永続化、セキュリティ、制約、ソースの構成
- [PRIVACY.md](PRIVACY.md)

## 開発

```sh
cargo test                  # エンジンのタイムライン、設定、出力のレポート形式、IPC、署名まわり、CLI
make build helper           # 本体 (アドホック署名) と CoreHID helper (署名なし) を target/release に作る
sudo ./target/release/key-remapper install --sign
```

CI (GitHub Actions) は fmt / clippy / test / helper のビルド / shellcheck を回す。
`v*` のタグを push すると Release を作る (署名なし)。

## ライセンス

[MIT](LICENSE-MIT) または [Apache-2.0](LICENSE-APACHE) のどちらか好きな方。
