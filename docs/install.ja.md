# インストールガイド

[English](install.md) | 日本語

## 1. 仮想キーボードを選ぶ

key-remapper は物理キーボードを占有 (seize) して、変換したキーを仮想キーボードから出す。
仮想キーボードは次のどれかを使う。

| 方式 | 必要なもの | できること |
|---|---|---|
| **corehid** (自作) | Apple Developer Program のメンバーシップ、App ID への HID Virtual Device の割り当て、その Mac を含むプロビジョニングプロファイル | すべて。ログアウト後のログイン画面でも変換する |
| **vhid** | [Karabiner-DriverKit-VirtualHIDDevice](https://github.com/pqrs-org/Karabiner-DriverKit-VirtualHIDDevice) (Karabiner-Elements を入れていれば入っている) | すべて。ログイン画面でも変換する |
| **standalone** | なし | キーボードごとの条件、メディアキーの出力、パスワード入力欄 (Secure Input) での動作が使えない |

`settings.backend = "auto"` (既定) は corehid → vhid の順に使えるものを選ぶ。
迷ったら、Karabiner のドライバが入っているなら vhid で始めて、あとから corehid に移ればよい
(設定はそのまま使える)。

> corehid の App ID (`com.a-taquan.key-remapper`) は作者のチームのもの。別のチームで使うには
> `com.a-taquan.key-remapper` をすべて自分の App ID に置き換えてビルドする (`src/sign.rs`、`src/install.rs`、
> `corehid/Info.plist`、`corehid/main.swift`、ビルドスクリプト、`Makefile`、`release.yml`)。

## 2. 入れる

### Release から (Rust 不要)

```sh
v=v0.3.0
curl -LO https://github.com/aoki-taquan/key-remapper/releases/download/$v/key-remapper-$v-macos-universal.tar.gz
shasum -a 256 -c <(curl -sL https://github.com/aoki-taquan/key-remapper/releases/download/$v/key-remapper-$v-macos-universal.tar.gz.sha256)
tar xzf key-remapper-$v-macos-universal.tar.gz && cd key-remapper-$v-macos-universal
export PATH="$PWD/bin:$PATH"   # 以下のコマンドはここの key-remapper を使う
```

ブラウザでダウンロードした場合は quarantine 属性が付いて起動できないので外す:
`xattr -dr com.apple.quarantine key-remapper-$v-macos-universal`

### Nix

```nix
# flake.nix の inputs
key-remapper.url = "github:aoki-taquan/key-remapper";
# nix-darwin
environment.systemPackages = [ inputs.key-remapper.packages.${pkgs.system}.default ];
```

| package | 中身 |
|---|---|
| `default` / `key-remapper` | Release の配布物を包んだもの (ビルドしない。CoreHID helper 入り)。`nix/release.json` の hash が未設定の間は `default` = `key-remapper-src` |
| `key-remapper-src` | ソースからビルド (Rust は Nix が用意する。helper なし) |

キーチェーンを使う署名を activation で root として動かすのは不安定なので、登録 (次の 3.) は
入れた / 上げたあとに手で一度だけ行う。store の中身は変えない (署名済みのコピーを root 所有の場所に置く)。

### ソースから

```sh
make install                                    # cargo build + helper のビルド + sudo key-remapper install --sign
make install IDENTITY="Apple Development: ..."  # 証明書を指定する
make install PROFILE=path/to.provisionprofile   # プロファイルを指定する
```

## 3. 設定を置いて登録する

```sh
# Karabiner-Elements を終了する (同時に動かすとデバイスの取り合いになる)
mkdir -p ~/.config/key-remapper
key-remapper import-karabiner > ~/.config/key-remapper/config.toml   # または examples/ からコピー
key-remapper check                                                     # 設定の検証

sudo key-remapper install --sign    # corehid (または署名して入れたい場合)
sudo key-remapper install           # vhid だけで使う場合 (署名しない)
key-remapper install --standalone   # ドライバなし
```

`--sign` を付けないと、ビルドのたびに署名が変わるので、上げるたびに入力監視の許可を取り直すことになる。

## 4. 許可して確かめる

初回は **入力監視 (Input Monitoring)** の許可が要る。登録の直後に agent がダイアログを出すので許可する。
出ない場合は システム設定 > プライバシーとセキュリティ > 入力監視 の「+」から
`/Library/Application Support/key-remapper/key-remapper` を追加する (⌘⇧G でパスを入力できる)。
standalone はバイナリをその場所のまま動かす (動かさないこと) ので、そのパスに入力監視とアクセシビリティを許可する。

```sh
key-remapper status
```

| 項目 | 期待する値 |
|---|---|
| `version` | 入れた版 |
| `output` | `corehid (via=daemon keyboard_ready=true ...)` または `vhid (...)`、`ready=true` |
| `devices` | 変換したいキーボードが `Seize` … `opened=true` |

仮想キーボードの準備ができるまで物理キーボードは占有しないので、途中で入力できなくなることはない。
困ったら `left_control + spacebar + escape` の同時押しで即終了する (占有が解ける)。

## `install --sign` がやること

1. キーチェーンから証明書を選ぶ (`--identity` で指定。無ければ Apple Development → Developer ID の順)
2. key-remapper 本体を hardened runtime 付きで署名する
3. CoreHID helper 用のプロビジョニングプロファイルを探す。探す場所:
   `~/Library/Developer/Xcode/UserData/Provisioning Profiles`、`~/Library/MobileDevice/Provisioning Profiles`、
   `~/.config/key-remapper/` (`--profile` で指定もできる)。
   条件: macOS 用、App ID が `TEAM.com.a-taquan.key-remapper`、HID Virtual Device を含む、期限内、この Mac が
   登録されている (または全デバイス用)。複数あれば期限が一番遅いものを使う
4. helper にプロファイルを入れて entitlement 付きで署名し、起動できるか確かめる (`--probe`)
5. `/Library/Application Support/key-remapper/` (root 所有) にコピーして、置いたものの署名を確かめ直す
6. LaunchDaemon `com.a-taquan.key-remapper` (root) と LaunchAgent `com.a-taquan.key-remapper.agent` (ユーザー) を登録

署名はユーザーの権限で一時ディレクトリの中で行う (root はユーザーのキーチェーンを触らない)。
署名が終わったら一時ディレクトリを root の物にしてからコピーするので、途中で差し替えられない。
自動で探してプロファイルが見つからなければ helper は入れずに続ける (vhid があればそちらを使う)。
`--profile` で指定したものが使えない場合は中止する。
初回はキーチェーンの利用許可を求められるので「常に許可」を選ぶ。

## 新しい Mac で corehid を使う準備

一度だけ (チーム全体で):

1. [Identifiers](https://developer.apple.com/account/resources/identifiers/list) で App ID
   `com.a-taquan.key-remapper` を作り、Capabilities で **HID Virtual Device** を有効にする
   (開発用 "HID Virtual Device (development)" は申請不要で最初から割り当てられている。
   一般配布用は Capability Requests からの申請と Apple の承認が要る)

Mac ごと:

1. 証明書: Xcode > Settings > Accounts でチームにログインして Apple Development 証明書を作る
   (または別の Mac のキーチェーンから秘密鍵ごと .p12 で書き出して読み込む)
2. Provisioning UDID を調べる: `system_profiler SPHardwareDataType | grep "Provisioning UDID"`
3. [Devices](https://developer.apple.com/account/resources/devices/list) にその UDID を登録する
4. [Profiles](https://developer.apple.com/account/resources/profiles/list) で **macOS App Development** の
   プロファイルを作り直す (App ID、上の証明書、登録した Mac を含める)。ダウンロードして
   `~/Library/MobileDevice/Provisioning Profiles/` に置く
   (Xcode があるなら `make corehid TEAM=XXXXXXXXXX` で 3〜4 を自動でやってもよい)
5. `sudo key-remapper install --sign`

配布用の HID Virtual Device の承認が下りれば、Developer ID で署名・公証したものを配れるので 2〜4 は要らなくなる。

## アップデート

新しい版を取ってきて (または `nix flake update` / `git pull && make install`)、もう一度
`sudo key-remapper install --sign` を実行する。同じ証明書で署名する限り入力監視の許可はそのまま。
`key-remapper status` の `version` が、動いているものとコマンドの版が違えば知らせる。

## アンインストール

```sh
sudo key-remapper uninstall    # launchd の登録、/Library/Application Support/key-remapper (状態を含む) を消す
```

設定 (`~/.config/key-remapper/`) とログ (`/Library/Logs/key-remapper/`、`~/Library/Logs/key-remapper/`) は残る。standalone の状態 (`~/Library/Application Support/key-remapper/`) も残る。
入力監視の一覧からは手で外す。

## 困ったとき

| 症状 | 確かめること |
|---|---|
| `status` が接続できない | `sudo launchctl print system/com.a-taquan.key-remapper`、`/Library/Logs/key-remapper/daemon.log` |
| `ready=false` のまま | corehid: daemon.log の `corehid:` / `corehid helper` の行 (`via=agent` のときは agent.log)。helper が強制終了されているならプロファイル (この Mac・証明書が含まれているか、期限) を確かめて `install --sign` し直す。vhid: Karabiner のドライバが有効か |
| `opened=false` | 入力監視の許可。許可すると自動で開き直す |
| キーが変換されない | `key-remapper check` で設定のエラー、`key-remapper monitor` で実際に届いているキー名 |
| `via=agent` で `ready=true` になる | root から仮想デバイスを作れない環境。動作はするが、ログイン画面では変換しない |
| 入力できなくなった | `left_control + spacebar + escape`。それでもだめなら別のキーボードか SSH から `sudo launchctl bootout system/com.a-taquan.key-remapper` |

`KEY_REMAPPER_LOG=debug` を付けて起動すると押したキーをすべてログに書く (パスワードも含む)。
調査が終わったら必ず外し、ログを消すこと。
