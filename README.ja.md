# key-remapper

[English](README.md) | 日本語

macOS 用のキーリマッパー。Karabiner-Elements の代わりに、設定は TOML 1 枚・GUI なしで、
QMK / kanata 並みの機能 (レイヤー、tap/hold、同時押し…) を使えるようにする。

- **設定ファイルは読むだけ**。ツールから書き換えないので dotfiles から symlink で置ける
- 保存すると自動で再読み込み。壊れた設定は弾いて前の設定のまま動き続ける (通知で知らせる)
- 物理キーボードを占有 (seize) して仮想キーボードに出力するので、パスワード入力欄
  (Secure Input) でも効き、キーボードごとに別の設定にできる
- 自作の corehid 方式なら、カーネル拡張・DriverKit ドライバ・システム拡張は不要。仮想キーボード/マウスは
  CoreHID の `HIDVirtualDevice` で作る (macOS 15 以降)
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
- [`examples/minimal.toml`](examples/minimal.toml) — 最小の設定 (Caps Lock → Control)。まずはここから
- [`examples/eisuu-kana.toml`](examples/eisuu-kana.toml) — ⌘ の単押しで英数 / かなを切り替える
- [`examples/nav-layer.toml`](examples/nav-layer.toml) — Space を押している間、h / j / k / l が矢印キー
- [`examples/emacs-cursor.toml`](examples/emacs-cursor.toml) — 指定したアプリで Emacs 風のカーソル移動
- [`examples/external-keyboard.toml`](examples/external-keyboard.toml) — キーボードごとに別の設定
- [`examples/full.toml`](examples/full.toml) — 全機能の例 (MacBook 内蔵キーボードに 40% 配列を載せる)
- [`examples/author.toml`](examples/author.toml) — 作者自身の設定 (Karabiner-Elements から移植したもの)

## はじめかた

詳しくは [docs/install.ja.md](docs/install.ja.md)。

1. **仮想キーボードを選ぶ**

   | 方式 | 必要なもの |
   |---|---|
   | corehid (自作) | 署名済みの Release なら不要。ソースからなら Apple Developer Program、HID Virtual Device を割り当てた App ID、その Mac を含むプロファイル |
   | vhid | [Karabiner-DriverKit-VirtualHIDDevice](https://github.com/pqrs-org/Karabiner-DriverKit-VirtualHIDDevice) (Karabiner-Elements に入っている) |
   | standalone | なし (キーボードごとの条件・メディアキー・Secure Input 中は使えない) |

2. **入れる**: `brew install aoki-taquan/tap/key-remapper`、
   [Release](https://github.com/aoki-taquan/key-remapper/releases) の tarball (Rust 不要)、
   またはソースから `make install`

3. **設定を置いて登録する** (Karabiner-Elements は終了しておく)

   ```sh
   mkdir -p ~/.config/key-remapper
   key-remapper import-karabiner > ~/.config/key-remapper/config.toml
   key-remapper check
   sudo key-remapper install            # 署名済みの Release。ドライバなしは install --standalone
   sudo key-remapper install --sign     # ソースからビルドしたもの、署名なしの Release (v0.3.0 以前)
   ```

   v0.3.0 より後の Release は Developer ID 証明書で署名して公証してあるので、そのまま入れられる。
   `--sign` はその Mac のキーチェーンの証明書とプロファイルで署名してから入れる。

4. **入力監視を許可して確かめる**: ダイアログが出たら許可する。macOS 27.3 以降で corehid を使うなら
   System & App Protection Override に helper (`key-remapper-vhid.app`。key-remapper 本体ではない) を追加する ([詳しく](docs/install.ja.md#4-許可して確かめる))。
   `key-remapper status` で
   `ready=true` と、変換したいキーボードが `Seize` … `opened=true` になっていれば動いている

困ったら `left_control + spacebar + escape` の同時押しで即終了する。ほかは [困ったとき](docs/install.ja.md#困ったとき)。

## 仕組み

```
物理キーボード/マウス ─(占有)→ daemon (root) ─socket→ helper (root、CoreHID の仮想キーボード/マウス) ─→ macOS
                                 ↑ 最前面アプリ・入力ソース     ↓ shell: open: notify: の実行依頼
                            agent (ユーザーのセッション) ←──────┘
```

- root の LaunchDaemon が物理デバイスを占有して変換し、`HIDVirtualDevice` を持つ小さな署名済み helper に
  HID レポートを渡す
- ユーザーごとの LaunchAgent が最前面アプリと入力ソースを daemon に知らせ、`shell:` / `open:` / `notify:`
  をユーザーの権限で実行する。コマンドは管理者が承認したものだけを実行する (`sudo key-remapper approve`)。
  設定は、あなたのどのプログラムからでも書き換えられるファイルだからである

詳しくは [docs/architecture.ja.md](docs/architecture.ja.md)。

## セキュリティとプライバシー

- vhid と corehid では、キー入力を扱うのは daemon と helper (どちらも root) だけで、ユーザーの
  プロセスを通らない (standalone では、あなたの権限のプロセスが扱う)。Mac を制御する許可を持つのは、
  daemon から受け取ったものを流すだけの helper だけで、キー入力を読むプログラムは持たない。
  ログにも書かず (デバッグログを明示的に有効にしたときを除く)、ネットワークにも送らない。通信・解析・テレメトリはない
- helper は daemon からしかレポートを受け取らない。root しか開けないソケットに接続し、そこで待ち受けている
  プロセスの署名 (同じチーム・identifier・hardened runtime) を確かめる。ほかのプログラムが仮想キーボード経由で
  入力を注入することはできない
- daemon は、自分と同じ署名のプログラムからしか特権的な依頼を受け付けない
- [PRIVACY.ja.md](PRIVACY.ja.md) を参照

## コマンド

```
check / devices / monitor / keys      設定の検証、デバイス一覧、押したキーの名前、キー名一覧
explain KEYS... [--app ID] [--device NAME] [--hold MS]
                                      打鍵せずに、設定のもとでキーがどう動くかと理由を表示
init                                  接続中のキーボードに名前を付けた、設定のひな形を出力
import-karabiner [PATH] [--profile NAME]
                                      karabiner.json を変換 (既定 ~/.config/karabiner/karabiner.json)
status / reload / pause / resume      動作中のものを操作 (status --json はスクリプト向け)
doctor                                インストールと許可を調べ、直し方を示す
install [--sign [--identity X] [--profile P]] [--standalone] [--config PATH] [--print]
                                      launchd に登録 (--sign は署名してから。--print は plist を表示するだけ)
uninstall / restart / version / help
-c, --config PATH                     別の設定ファイルを使う
```

ログ: `/Library/Logs/key-remapper/daemon.log` (admin だけが読める)、`/Library/Logs/key-remapper/vhid.log` (helper、同じ)、
`~/Library/Logs/key-remapper/agent.log`、`~/Library/Logs/key-remapper/standalone.log`

## ドキュメント

- [docs/install.ja.md](docs/install.ja.md) — インストール、新しい Mac の準備、アップデート、アンインストール、困ったとき
- [docs/configuration.ja.md](docs/configuration.ja.md) — 設定リファレンス、dotfiles との組み合わせ
- [docs/architecture.ja.md](docs/architecture.ja.md) — 仕組み、ログイン画面、永続化、セキュリティ、制約、ソースの構成
- [PRIVACY.ja.md](PRIVACY.ja.md)

## 開発

```sh
cargo test                  # エンジンのタイムライン、設定、出力のレポート形式、IPC、署名まわり、CLI
make build helper           # 本体 (アドホック署名) と CoreHID helper (アドホック署名) を target/release に作る
sudo ./target/release/key-remapper install --sign
```

CI (GitHub Actions) は fmt / clippy / test / helper のビルド / shellcheck を回す。
`v*` のタグを push すると Release を作る。署名用の secrets があれば Developer ID で署名して公証する
([署名済みのリリースを作る](docs/install.ja.md#署名済みのリリースを作る))。`make dist` で同じ tarball を手元で作れる。

## ライセンス

[MIT](LICENSE-MIT) または [Apache-2.0](LICENSE-APACHE) のどちらか好きな方。
