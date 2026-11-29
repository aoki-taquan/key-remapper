# key-remapper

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

設定例:
- [`examples/config.toml`](examples/config.toml) — 今の Karabiner 設定をそのまま移植したもの
- [`examples/full.toml`](examples/full.toml) — 全機能の例 (MacBook 内蔵キーボードに 40% 配列を載せる)

## 仕組み

```
物理キーボード/マウス ─(占有)→ key-remapper daemon (root) ─→ 仮想キーボード/マウス ─→ macOS
                                  ↑ 最前面アプリ・入力ソース        ↓ シェル実行・通知
                             key-remapper agent (ユーザー) ←─────────┘
```

仮想キーボードは次のどれかを使う (`settings.backend`):

| backend | 必要なもの | 状態 |
|---|---|---|
| `corehid` | 自作の仮想デバイス (`corehid/` の helper)。App ID に HID Virtual Device (development) が割り当てられていること | 使える |
| `vhid` | [Karabiner-DriverKit-VirtualHIDDevice](https://github.com/pqrs-org/Karabiner-DriverKit-VirtualHIDDevice) (Karabiner-Elements 本体は不要) | 使える |
| (standalone) | なし。イベントタップで動く。Secure Input 中は効かず、キーボードごとの条件・メディアキー出力は使えない | 使える |

`auto` (既定) は corehid → vhid の順に使えるものを選ぶ。

corehid の helper は daemon (root) が直接起動する。root から仮想デバイスを作れない環境では、
自動で agent (ユーザーのセッション) が起動して中継する形に切り替わる (`key-remapper status` の `via=daemon` / `via=agent`)。

### ログイン画面

| 画面 | 変換 |
|---|---|
| 再起動直後の FileVault のロック解除画面 | されない (macOS が起動する前なので、Karabiner を含めどのソフトでも無理) |
| ログアウト後・ユーザー切り替え時のログイン画面 | される (vhid、または corehid が `via=daemon` のとき) |
| ログイン後・画面ロック中 | される |

ログイン画面ではアプリ条件 (`when.app`) は使わず、`shell:` などの実行もしない。

## インストール

配布物 (GitHub Release) は**署名していない**。署名用の秘密鍵を CI に置かないため。
各 Mac で `sudo key-remapper install --sign` が、その Mac のキーチェーンにある証明書と
プロビジョニングプロファイルで署名してから、root 所有の場所に入れる。Rust や Xcode は要らない。

### Release から入れる (Rust 不要)

```sh
# 1. 取ってきて展開 (Nix なら下の「Nix」を参照)
v=v0.3.0
curl -LO https://github.com/aoki-taquan/key-remapper/releases/download/$v/key-remapper-$v-macos-universal.tar.gz
tar xzf key-remapper-$v-macos-universal.tar.gz && cd key-remapper-$v-macos-universal
# 2. Karabiner-Elements を終了する (同時に動かすとデバイスの取り合いになる)
# 3. 設定を置く
mkdir -p ~/.config/key-remapper
./bin/key-remapper import-karabiner > ~/.config/key-remapper/config.toml   # または share/key-remapper/examples/ から
# 4. 署名して登録
sudo ./bin/key-remapper install --sign
```

### ソースから入れる

```sh
make install                                   # = cargo build + helper のビルド + sudo key-remapper install --sign
make install IDENTITY="Apple Development: ..."  # 証明書を指定する場合
make install PROFILE=path/to.provisionprofile   # プロファイルを指定する場合
```

### `install --sign` がやること

1. キーチェーンから証明書を選ぶ (`--identity` で指定、無ければ Apple Development → Developer ID の順)
2. key-remapper 本体を hardened runtime 付きで署名する
3. CoreHID の helper 用のプロビジョニングプロファイルを探す
   (`~/Library/Developer/Xcode/UserData/Provisioning Profiles`、`~/Library/MobileDevice/Provisioning Profiles`、
   `~/.config/key-remapper/`。`--profile` で指定もできる)。
   App ID が `TEAM.com.a-taquan.key-remapper`、HID Virtual Device を含み、期限内で、この Mac が登録されているもの
4. helper にプロファイルを入れて entitlement 付きで署名し、起動できるか確かめる
5. `/Library/Application Support/key-remapper/` (root 所有) にコピーし、置いたものの署名を確かめ直す
6. LaunchDaemon `com.a-taquan.key-remapper` (root、`daemon`) と LaunchAgent `com.a-taquan.key-remapper.agent` (ユーザー、`agent`) を登録

署名はユーザーの権限で一時ディレクトリの中で行う (root はユーザーのキーチェーンを触らない)。
プロファイルが見つからなければ helper は入れずに続け、Karabiner のドライバがあればそちらを使う。
同じ証明書で署名し続ける限り、バージョンを上げても入力監視の許可は取り直しにならない。

### 新しい Mac を用意するとき

1. 証明書: Xcode > Settings > Accounts でチームにログインして Apple Development 証明書を作る
   (または別の Mac のキーチェーンから秘密鍵ごと .p12 で書き出して読み込む)
2. この Mac の Provisioning UDID を調べる: `system_profiler SPHardwareDataType | grep "Provisioning UDID"`
3. [developer.apple.com](https://developer.apple.com/account/resources/devices/list) の Devices にその UDID を登録
4. Profiles で **macOS App Development** のプロファイルを作り直す
   (App ID `com.a-taquan.key-remapper`、上の証明書、登録した Mac を含める)。ダウンロードして
   `~/Library/MobileDevice/Provisioning Profiles/` に置く
   (Xcode があるなら `make corehid TEAM=XXXXXXXXXX` で 3〜4 を自動でやってもよい)
5. `sudo key-remapper install --sign`

開発用ではない HID Virtual Device の承認が下りれば、Developer ID で署名・公証したものを配れるので、
2〜4 は不要になる。

### 許可

初回は **入力監視 (Input Monitoring)** の許可が必要。インストール直後に agent が許可を求める
ダイアログを出すので、許可すれば daemon も自動で動き始める (権限は署名に紐づくので、同じバイナリの
daemon にも効く)。ダイアログが出ない場合は システム設定 > プライバシーとセキュリティ > 入力監視 の
「+」から `/Library/Application Support/key-remapper/key-remapper` を追加する (⌘⇧G でパスを入力できる)。
CoreHID の helper は入力を読まないので許可は不要。
仮想キーボードの準備ができるまで物理キーボードは占有しないので、途中で入力できなくなることはない。

helper は親プロセスの署名 (同じチーム・identifier・hardened runtime) を確かめ、一致しなければ起動しない
(他のプログラムに仮想キーボード経由でキー入力を注入させないため)。

ドライバなしで使う場合は `make install-standalone` (アクセシビリティと入力監視の許可が必要)。

### 永続化

- 自動起動: LaunchDaemon / LaunchAgent (`RunAtLoad`) なので、再起動後も自動で動く。落ちたら launchd が起動し直す
  (`ctrl + space + esc` の緊急終了だけは、次の起動まで止まったまま)
- 状態: `toggle:` で切り替えたレイヤー、`var:` の値、一時停止は
  `/Library/Application Support/key-remapper/state.json` (standalone は
  `~/Library/Application Support/key-remapper/state.json`) に保存し、再起動・設定の再読み込みのあとも戻す
  (設定から消えたレイヤーは外れる)
- 設定: dotfiles で管理する (下の「dotfiles との組み合わせ」)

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

`KEY_REMAPPER_LOG=debug` を付けて起動すると、**押したキーをすべてログに書く** (パスワードも含む)。
調査が終わったら必ず外し、ログを消すこと。

## dotfiles との組み合わせ

設定ファイルを置くだけ。パスは `$KEY_REMAPPER_CONFIG` → `$XDG_CONFIG_HOME/key-remapper/config.toml`
→ `~/.config/key-remapper/config.toml` の順。symlink の張り替え (Nix の世代切り替えなど) も検知する。

```sh
ln -s ~/dotfiles/key-remapper/config.toml ~/.config/key-remapper/config.toml
```

home-manager なら、作業ツリーを直接指しておくと保存するだけで反映される (darwin-rebuild 不要):

```nix
xdg.configFile."key-remapper/config.toml".source =
  config.lib.file.mkOutOfStoreSymlink "${config.home.homeDirectory}/dotfiles/files/config/key-remapper/config.toml";
```

store に固めたい場合は `.source = ./config.toml;` でもよい (世代を切り替えると自動で読み直す)。

### Nix

この repo の flake の package:

| package | 中身 |
|---|---|
| `default` / `key-remapper` | Release の配布物をそのまま包む (ビルドしない。CoreHID helper 入り)。`nix/release.json` の hash を埋めるまでは `default` は `key-remapper-src` |
| `key-remapper-src` | ソースからビルド (Rust は Nix が用意する。helper なし = 仮想キーボードは Karabiner のドライバ) |


```nix
# flake.nix の inputs
key-remapper.url = "github:aoki-taquan/key-remapper";
# nix-darwin の設定
environment.systemPackages = [ inputs.key-remapper.packages.${pkgs.system}.default ];
```

daemon は root 所有の場所に置いた署名済みのコピーを動かすので、入れた / 上げたあとに一度だけ
`sudo key-remapper install --sign` を実行する (署名は store の外で行い、store の中身は変えない)。
キーチェーンを使う処理を activation で root として動かすのは不安定なので、自動ではやらない。
`key-remapper status` で、動いているものと入れたものの版が違えば知らせる。

launchd の plist も dotfiles で管理したい場合は `key-remapper install --print` の出力を使う。

## 設定リファレンス

```toml
[settings]
tapping_term_ms = 200        # tap/hold の判定時間
quick_tap_ms = 150           # tap の直後にもう一度押して押し続けると tap 側を押し続ける
combo_term_ms = 50           # 同時押しとみなす間隔
tap_dance_term_ms = 200
alone_timeout_ms = 1000      # これより長く押したら単押しではない
leader_timeout_ms = 1000
caps_word_timeout_ms = 5000
mouse_speed = 4.0            # マウスキーの初速 (px / 16ms)
mouse_max_speed = 24.0
mouse_accel_ms = 600
scroll_interval_ms = 50
emergency_exit = ["left_control", "spacebar", "escape"]   # [] で無効
ignore_products = ["Karabiner", "key-remapper"]           # 製品名にこれを含むデバイスは触らない
restore_on_exit = true       # standalone: 終了時に hidutil の置き換えを戻す
backend = "auto"             # auto / vhid / corehid
# virtual_keyboard = { vendor_id = 0x05ac, product_id = 0x024f, country_code = 0 }

[devices.realforce]          # デバイスに名前を付ける (ID は `key-remapper devices` で確認)
vendor_id = 0x0853
product_id = 0x0146
# product = "Apple Internal Keyboard"   # 製品名の部分一致 (内蔵キーボードは ID が 0)
# ignore = true              # 占有しない
# pointing = true            # マウスとして占有する (ボタン置き換え・速度変更に必要)

[[device_map]]               # 1:1 置き換え。devices なし = 全キーボード。最初に適用される
devices = ["realforce"]
map = { caps_lock = "left_control" }

[[mouse]]                    # pointing = true のデバイス向け
devices = ["trackball"]
reverse_scroll = true
speed = 1.2

[app_groups]
terminals = ['^com\.mitchellh\.ghostty$']

[layers.base]                # 常に有効な一番下のレイヤー。書いていないキーはそのまま
spacebar = { tap = "spacebar", hold = "layer:nav" }

[layers.nav]
when = { app = ["@terminals"] }   # 条件を書くと、満たす間は自動で有効
default = "none"                  # 書いていないキーを無効にする (既定は下のレイヤーに通す)
h = "left_arrow"

[[rule]]                     # 修飾キー付きの置き換え。上から順に評価
from = "ctrl+a"              # 書いた修飾キーは必須。ほかの修飾キーが押されていたらマッチしない
optional = ["shift"]         # 押されていてもよい修飾キー (出力に引き継ぐ)。"any" で全部
to = "cmd+left_arrow"
when = { app = ["@terminals"], not_device = ["realforce"], layer = ["nav"], var = { mode = "1" }, input_source = ['Japanese'] }

[[combo]]
keys = ["j", "k"]
to = "escape"

[leader]
"g s" = "shell:open -a 'GitHub Desktop'"
```

### アクション

| 書き方 | 意味 |
|---|---|
| `"a"` `"cmd+shift+a"` `"left_shift"` | キー (修飾キーだけも可) |
| `"none"` / `"_"` | 何もしない / 下のレイヤーに通す |
| `["a", "b"]` | 順に送る (マクロ) |
| `"text:Hello"` | 文字列を打つ (US 配列の ASCII) |
| `"layer:X"` `"toggle:X"` `"oneshot:X"` `"to:X"` | レイヤー |
| `"sticky:shift"` `"caps_word"` `"leader"` | ワンショット修飾キー / Caps Word / リーダー |
| `"mouse:up"` `"scroll:down"` `"button1"` | マウス |
| `"shell:..."` `"open:Slack"` `"notify:..."` `"reload"` | 副作用 (open はアプリ名・bundle id・パス) |
| `"var:name=1"` `"var_toggle:name"` | 変数 |
| `{ tap = A, hold = B, mode = "timeout" }` | tap/hold。mode: `timeout` / `hold_on_other_key_press` / `permissive_hold` |
| `{ alone = A, hold = B, lazy = false }` | 単押し |
| `{ tap_dance = [A, B, C] }` | タップダンス |

キー名は `key-remapper keys` で一覧できる (Karabiner の key_code と同じ名前)。

## セキュリティ

- daemon (root) は、自分と**同じ署名**のプログラム (agent) にしかキー入力の中継・シェル実行の依頼・
  最前面アプリの受け付けをしない。uid が同じだけの別のプロセスは、状態の確認・再読み込み・一時停止しかできない
- `status` は押下中のキーそのものを返さない (数だけ)
- 設定ファイルは root ではなくユーザーの権限で読む (通常のファイルのみ、1 MiB まで、5 秒で打ち切り)
- インストール時、ホームディレクトリ以下への書き込みはユーザーの権限で行う
- 画面の前にいるのが別のユーザー (ファストユーザスイッチ) のときは占有しない。ログイン画面では、出力が root の
  プロセスだけで完結しているとき (vhid、corehid の `via=daemon`) に限って占有し、ユーザーのプロセスにはキー入力を通さない
- `ctrl + space + esc` で即終了 (デバイスの占有が解ける)

## 制約

- MacBook 内蔵キーボードの占有は OS の変更で壊れうる (macOS 26.4 のベータで一時的に
  Karabiner 含め全滅した前例がある)。そのときは standalone に切り替えれば動く
- 左右を区別した修飾キー条件 (右⌘ のときだけ、など) は未対応 (出力では right_cmd を指定できる)
- `text:` は US 配列の ASCII のみ
- standalone モードでは、キーボードごとの条件・メディアキー等の出力・Secure Input 中の動作が使えない

## 開発

```sh
cargo test     # エンジン (状態機械) のタイムラインテスト、設定、レポート、vhid のフレーム形式
```

- `src/engine/` — OS に依存しない変換ロジック (tap/hold・レイヤー・combo など全部)
- `src/config.rs` — TOML の読み込み・検証
- `src/keys.rs` — キー名 ↔ HID usage / macOS keycode
- `src/macos/` — IOHIDDevice の占有、イベントタップ、run loop、TIS/NSWorkspace
- `src/output/` — 仮想キーボード (vhid / corehid) と CGEvent
- `src/daemon.rs` `src/agent.rs` `src/standalone.rs` — 3 つの動作モード
- `src/ipc.rs` — daemon・agent・CLI 間の通信 (キー入力そのものは流さない)
- `src/import.rs` — Karabiner の設定の変換
- `corehid/` — CoreHID の仮想デバイス helper (Swift、Xcode の自動署名でビルド)
