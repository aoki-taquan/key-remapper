# インストールガイド

[English](install.md) | 日本語

## 1. 仮想キーボードを選ぶ

key-remapper は物理キーボードを占有 (seize) して、変換したキーを仮想キーボードから出す。
仮想キーボードは次のどれかを使う。

| 方式 | 必要なもの | できること |
|---|---|---|
| **corehid** (自作) | 署名済みの Release なら不要。ソースからビルドするなら Apple Developer Program のメンバーシップ、App ID への HID Virtual Device の割り当て、その Mac を含むプロビジョニングプロファイル | すべて。ログアウト後のログイン画面でも変換する |
| **vhid** | [Karabiner-DriverKit-VirtualHIDDevice](https://github.com/pqrs-org/Karabiner-DriverKit-VirtualHIDDevice) (Karabiner-Elements を入れていれば入っている) | すべて。ログイン画面でも変換する |
| **standalone** | なし | キーボードごとの条件、メディアキーの出力、パスワード入力欄 (Secure Input) での動作が使えない |

`settings.backend = "auto"` (既定) は corehid → vhid の順に使えるものを選ぶ。
迷ったら、Karabiner のドライバが入っているなら vhid で始めて、あとから corehid に移ればよい
(設定はそのまま使える)。

> corehid の App ID (`com.a-taquan.key-remapper`) は作者のチームのもの。別のチームで使うには
> `com.a-taquan.key-remapper` をすべて自分の App ID に置き換えてビルドする (`src/sign.rs`、`src/install.rs`、
> `corehid/Info.plist`、`corehid/main.swift`、ビルドスクリプト、`Makefile`、`release.yml`)。

## 2. 入れる

### Homebrew で

```sh
brew install aoki-taquan/tap/key-remapper
```

下の Release と同じ署名済みのものが入り、`key-remapper` に PATH が通る。続きは手順 3 から。Homebrew は
root のサービスを登録できないので、`sudo key-remapper install` は自分で実行する。`brew upgrade` のたびにも
もう一度実行する (動いているのは `/Library/Application Support/key-remapper` の下の写しなので)。
`brew uninstall` の前には `sudo key-remapper uninstall` を実行する。

### Release から (Rust 不要)

```sh
v=v0.4.0
curl -LO https://github.com/aoki-taquan/key-remapper/releases/download/$v/key-remapper-$v-macos-universal.tar.gz
shasum -a 256 -c <(curl -sL https://github.com/aoki-taquan/key-remapper/releases/download/$v/key-remapper-$v-macos-universal.tar.gz.sha256)
tar xzf key-remapper-$v-macos-universal.tar.gz && cd key-remapper-$v-macos-universal
export PATH="$PWD/bin:$PATH"   # 以下のコマンドはここの key-remapper を使う
```

v0.3.0 より後の Release は作者の Developer ID 証明書で署名し、Apple の公証を受けてあるので、
どの Mac でも準備なしに corehid が使える。手元のものがどちらかは
`codesign -dv bin/key-remapper` で分かる (署名済みなら `TeamIdentifier=` にチーム ID が出る。
署名なしなら `Signature=adhoc`)。

署名なしの Release (v0.3.0 以前、または署名用の secrets を持たない fork のもの) をブラウザで
ダウンロードした場合は quarantine 属性が付いて起動できないので外す:
`xattr -dr com.apple.quarantine key-remapper-$v-macos-universal`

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
key-remapper import-karabiner > ~/.config/key-remapper/config.toml   # または examples/minimal.toml から始める
key-remapper check                                                     # 設定の検証

sudo key-remapper install           # 署名済みの Release (そのまま corehid が使える)、または vhid だけで使う場合
sudo key-remapper install --sign    # ソースからビルドしたもの、署名なしの Release: この Mac で署名してから入れる
key-remapper install --standalone   # ドライバなし
```

アドホック署名だけのものはビルドのたびに署名が変わるので、`--sign` なしで入れると corehid が使えず、
上げるたびに入力監視の許可を取り直すことになる。

## 4. 許可して確かめる

初回は **入力監視 (Input Monitoring)** の許可が要る。登録の直後に agent がダイアログを出すので許可する。
出ない場合は システム設定 > プライバシーとセキュリティ > 入力監視 の「+」から
`/Library/Application Support/key-remapper/key-remapper` を追加する (⌘⇧G でパスを入力できる)。
standalone はバイナリをその場所のまま動かす (動かさないこと) ので、そのパスに入力監視とアクセシビリティを許可する。

corehid にはもう一つ許可が要り、こちらは macOS がダイアログを出さない。macOS 27.3 以降では
システム設定 > プライバシーとセキュリティ > **System & App Protection Override** の「+」から
`/Library/Application Support/key-remapper/key-remapper-vhid.app` を追加し、
「Control Your Entire Mac and All Apps」を選ぶ (アプリを個別に選ぶ方式では足りない)。
ファイル選択画面でフォルダをたどる代わりに、`open -R "/Library/Application Support/key-remapper/key-remapper-vhid.app"`
を実行して、Finder に出たアプリを一覧にドラッグしてもよい。
追加するのは仮想キーボードを持つ helper で、key-remapper 本体ではない。キー入力を読むプログラムには
この許可を与えない。helper が仮想キーボードを作るときに macOS がこの許可を確かめ、許可すると
helper は 30 秒以内に自分でやり直す。無いと `status` は `ready=false` のままで、
ログに `cannot create HIDVirtualDevice` と出る。許可は署名に結び付いているので、署名済みの Release と
種類の違う証明書での `--sign` を行き来すると、この許可 (と入力監視) を取り直すことになる。

```sh
key-remapper doctor    # ここに書いたことをまとめて調べ、問題ごとに直し方を示す
key-remapper status
```

`doctor` は壊れているものがあると終了コード 1 を返す。仮想キーボードが起動できないときは、通知でも
知らせる (daemon の起動ごとに 1 回。macOS 自身は何も言わないので)。

v0.3.x から上げるとき: 以前はこの許可を key-remapper 本体に与えていた。上のとおり helper を追加し、
一覧に残っている古い `key-remapper` の項目は消す (もう使わない)。

| 項目 | 期待する値 |
|---|---|
| `version` | 入れた版 |
| `output` | `corehid (keyboard_ready=true ...)` または `vhid (...)`、`ready=true` |
| `devices` | 変換したいキーボードが `Seize` … `opened=true` |

仮想キーボードの準備ができるまで物理キーボードは占有しないので、途中で入力できなくなることはない。
困ったら `left_control + spacebar + escape` の同時押しで即終了する (占有が解ける)。

## スクリプトから使う

`key-remapper status --json` は `status` と同じ状態を 1 つの JSON オブジェクトで出す (`ready`、
`engine.paused`、`devices` など)。スクリプト向け。`status` と同じく、押したキーで変わるものは含まない
(レイヤーも変数も出ない)。ステータスバーにレイヤーを出すには `on_layer_change` を使う。

`key-remapper doctor --json` は診断結果を `{ "ok": ..., "checks": [{ "level", "title", "detail", "fix" }] }`
の形で出す。壊れているものがあると `ok` が false、終了コードが 1 になる (警告は数えない)。セットアップ用の
スクリプトから、許可がまだ足りないかどうかを判定できる。

## `install --sign` がやること

1. キーチェーンから証明書を選ぶ (`--identity` で指定。無ければ Apple Development → Developer ID の順)。
   署名済みの Release に対して使うと、作者の署名を自分の署名で置き換える
2. key-remapper 本体を hardened runtime 付きで署名する
3. CoreHID helper 用のプロビジョニングプロファイルを探す。探す場所:
   `~/Library/Developer/Xcode/UserData/Provisioning Profiles`、`~/Library/MobileDevice/Provisioning Profiles`、
   `~/.config/key-remapper/` (`--profile` で指定もできる)。
   条件: macOS 用、App ID が `TEAM.com.a-taquan.key-remapper`、HID Virtual Device を含む、期限内、
   証明書に合う種類である (Apple Development ならこの Mac が登録された開発用プロファイル、
   Developer ID なら Developer ID プロファイル)。複数あれば期限が一番遅いものを使う
4. helper にプロファイルを入れて entitlement 付きで署名し、起動できるか確かめる (`--probe`)
5. `/Library/Application Support/key-remapper/` (root 所有) にコピーして、置いたものの署名を確かめ直す
6. LaunchDaemon `com.a-taquan.key-remapper` (root) と LaunchAgent `com.a-taquan.key-remapper.agent` (ユーザー) を登録

署名はユーザーの権限で一時ディレクトリの中で行う (root はユーザーのキーチェーンを触らない)。
署名が終わったら一時ディレクトリを root の物にしてからコピーするので、途中で差し替えられない。
自動で探してプロファイルが見つからなければ helper は入れずに続ける (vhid があればそちらを使う)。
`--profile` で指定したものが使えない場合は中止する。
初回はキーチェーンの利用許可を求められるので「常に許可」を選ぶ。

## 新しい Mac で corehid を使う準備

ソースからビルドしたものと署名なしの Release のための手順。署名済みの Release には要らない。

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

## 署名済みのリリースを作る

Developer ID で署名して公証したリリースは、証明書もプロファイルもデバイスの登録もない Mac で動く。
一度だけ (チーム全体で):

1. 配布用の **HID Virtual Device** を申請し (App ID の Capability Requests)、Apple の承認が下りたら
   App ID `com.a-taquan.key-remapper` で有効にする
2. **Developer ID Application** 証明書を作る
   ([Certificates](https://developer.apple.com/account/resources/certificates/list)。Account Holder だけが作れる)
3. [Profiles](https://developer.apple.com/account/resources/profiles/list) で、その App ID と証明書の
   **Developer ID** プロファイル (Distribution の中) を作ってダウンロードする
4. 公証用の認証情報: `xcrun notarytool store-credentials NAME` (Apple ID と app 用パスワード、
   または App Store Connect API キー)

あとは手元で:

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
make dist DIST_PROFILE=path/to/DeveloperID.provisionprofile NOTARY_PROFILE=NAME
# → target/dist/key-remapper-vX.Y.Z-macos-universal.tar.gz (+ .sha256)
```

`make dist` が universal の本体と helper をビルドし、`corehid/sign-release.sh` が両方を hardened runtime と
セキュアタイムスタンプ付きで署名し、helper にプロファイルを入れ、helper が起動できるか確かめ、
Apple の公証サービスに出して、helper の app にチケットを付ける (staple)。
`DIST_PROFILE` を付けなければアドホック署名だけの tarball になる。

Release のワークフローも、`release` という Environment に次の secrets があれば `v*` のタグで同じことをする
(無ければ署名なしのリリースを出す): `DEVELOPER_ID_P12` (秘密鍵ごと書き出した証明書の .p12 を base64 にしたもの)、
`DEVELOPER_ID_P12_PASSWORD`、`DEVELOPER_ID_PROFILE` (プロファイルを base64 にしたもの)、それに
`NOTARY_KEY` (.p8 を base64 にしたもの) / `NOTARY_KEY_ID` / `NOTARY_ISSUER` か
`NOTARY_APPLE_ID` / `NOTARY_PASSWORD` / `NOTARY_TEAM` のどちらか。

Developer ID の秘密鍵は特定のアプリ用に絞れず、持っていれば自分の名義で何にでも署名できる。なので
リポジトリの secrets ではなく Environment の secrets に置き、Environment を保護する
(Settings > Environments > `release`): デプロイ元を `v*` のタグだけにして、承認者を必須にする。
こうすると、ワークフローのファイルを書き換えられても、自分が承認するまでその実行は鍵を読めない。
ワークフローは証明書をビルドの後で取り込み、パッケージ化の前に消す。
公開せずにワークフローを試すには、`-rc` を付けたタグを push する (`Cargo.toml` が 0.4.0 なら `v0.4.0-rc1`)。
下書きのプレリリースができるので、確認したらタグと一緒に消す。
自分の Mac だけに置いておきたいなら secrets は設定せず、手元で `make dist` して tarball を自分で Release に上げる。

## アップデート

新しい版を取ってきて (または `git pull && make install`)、もう一度 `sudo key-remapper install` を実行する
(`--sign` で入れたのなら `--sign` を付ける)。同じチームの署名である限り入力監視の許可はそのまま。
署名済みの Release と自分の `--sign` を行き来する場合は、自分の証明書が同じチームのものでなければ取り直しになる。
`key-remapper status` の `version` が、動いているものとコマンドの版が違えば知らせる。

最初のインストールは、その時点の設定が実行・表示するもの (`shell:`・`open:`・`notify:`・
`on_layer_change`) を表示し、承認するか尋ねる (端末なしで実行した場合は何も承認しない)。インストールし直しても新しく承認されるものはなく、あとから足したものは
`sudo key-remapper approve` を実行するまで何もしない ([configuration.ja.md](configuration.ja.md#補足))。
0.3.x から上げる場合は、そのインストールが最初の 1 回になる。`uninstall` は承認済みの一覧も消すので、
そのあとのインストールも最初の 1 回になる。

`install --print` の出力で plist を自分で管理している場合: 0.4.0 から plist は 3 つになった。helper が
自分の LaunchDaemon (`com.a-taquan.key-remapper.vhid`) を持ち、これがないと仮想キーボードが起動しない
(`key-remapper doctor` がその旨を表示する)。

## アンインストール

```sh
sudo key-remapper uninstall    # launchd の登録、/Library/Application Support/key-remapper (状態を含む) を消す
```

設定 (`~/.config/key-remapper/`) とログ (`/Library/Logs/key-remapper/`、`~/Library/Logs/key-remapper/`) は残る。standalone の状態 (`~/Library/Application Support/key-remapper/`) も残る。
入力監視の一覧からは手で外す。

## 困ったとき

まず `key-remapper doctor` を実行する。daemon と agent が動いているか、署名、許可、仮想キーボード、設定、
キーボードを調べ、問題ごとに直し方を表示する。下の表は、それでわからないとき用。

| 症状 | 確かめること |
|---|---|
| `status` が接続できない | `sudo launchctl print system/com.a-taquan.key-remapper`、`/Library/Logs/key-remapper/daemon.log` |
| `ready=false` のまま | corehid: ログに `cannot create HIDVirtualDevice` と出ているなら System & App Protection Override で helper を許可する (4 章)。それ以外は daemon.log の `corehid:` / `corehid helper` の行と `/Library/Logs/key-remapper/vhid.log`。helper が強制終了されているならプロファイル (この Mac・証明書が含まれているか、期限) を確かめて `install --sign` し直す。vhid: Karabiner のドライバが有効か |
| `opened=false` | 入力監視の許可。許可すると自動で開き直す |
| キーが変換されない | `key-remapper check` で設定のエラー、`key-remapper explain キー` で設定がそのキーをどう扱うかと理由、`key-remapper monitor` で実際に届いているキー名 |
| 入力できなくなった | `left_control + spacebar + escape`。それでもだめなら別のキーボードか SSH から `sudo launchctl bootout system/com.a-taquan.key-remapper` |
| 手作業で消したあとも仮想キーボードが残る | helper は別のジョブ: `sudo launchctl bootout system/com.a-taquan.key-remapper.vhid` (`sudo key-remapper uninstall` なら両方消す) |

`KEY_REMAPPER_LOG=debug` を付けて起動すると押したキーをすべてログに書く (パスワードも含む)。
調査が終わったら必ず外し、ログを消すこと。
