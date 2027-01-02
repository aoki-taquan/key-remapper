# 仕組みとセキュリティ

[English](architecture.md) | 日本語

## 構成

```
物理キーボード/マウス ─(占有)→ daemon (root) ─socket→ helper (root、CoreHID の仮想キーボード/マウス) ─→ macOS
                                 ↑ 最前面アプリ・入力ソース     ↓ shell: open: notify: の実行依頼
                            agent (ユーザーのセッション) ←──────┘
```

| プロセス | 権限 | 役割 |
|---|---|---|
| `daemon` | root (LaunchDaemon) | 物理デバイスの占有、変換 (エンジン)、仮想キーボードへの出力、状態の保存 |
| `key-remapper-vhid` (helper) | root (独立した LaunchDaemon) | CoreHID の HIDVirtualDevice。daemon から受け取ったレポートを流すだけ |
| `agent` | ユーザー (LaunchAgent) | 最前面アプリ・入力ソースを daemon に知らせる、シェル実行などをユーザー権限で行う、入力監視の許可を求める |
| `standalone` | ユーザー | ドライバなし。イベントタップと hidutil で動く |

設定はユーザーの権限で動かした子プロセス (`key-remapper __read-config`) が読み、daemon に渡す。

### 出力

| backend | 経路 |
|---|---|
| corehid | launchd が helper を独立したジョブとして起動する。helper は daemon の root 専用ソケットにつなぎ、そこからレポートを受け取る |
| vhid | Karabiner-DriverKit-VirtualHIDDevice の root 専用ソケット |

### ログイン画面

| 画面 | 変換 |
|---|---|
| 再起動直後の FileVault のロック解除画面 | されない (macOS が起動する前なので、Karabiner を含めどのソフトでも無理) |
| ログアウト後・ユーザー切り替え時のログイン画面 | される |
| ログイン後・画面ロック中 | される |

ログイン画面ではアプリと入力ソースの条件は成り立たず、`shell:` などの実行もしない。
別のユーザーが画面の前にいる間 (ファストユーザスイッチ) は占有しない。

### 永続化

- 自動起動: LaunchDaemon / LaunchAgent (`RunAtLoad`)。落ちたら launchd が起動し直す
  (緊急終了 `left_control + spacebar + escape` のように正常終了したときだけは、次の起動・ログインか
  `key-remapper restart` まで止まったまま)
- 状態: トグルしたレイヤー・変数・一時停止を `state.json` に保存して戻す
- 設定: dotfiles で管理する ([configuration.ja.md](configuration.ja.md))

## セキュリティ

- キー入力そのものを読むのは daemon と helper (どちらも root) だけ。ユーザーのプロセスを通らない
- 仮想キーボードを作るために macOS が求める許可 (「Mac を制御する」) を持つのは helper だけ。macOS は、
  デバイスを作るプロセスの「責任プロセス」にこの許可を求める。daemon が helper を起動すると、それは
  全部のキーを読む daemon になってしまう。launchd に起動させれば helper 自身が責任プロセスになるので、
  許可はレポートを流すだけのプログラムに付き、daemon に要るのは入力監視だけになる
- daemon は、自分と**同じ署名** (designated requirement が一致し、hardened runtime 付き) のプログラムにしか
  キー入力の中継・シェル実行の依頼・最前面アプリの受け付けをしない。uid が同じだけの別のプロセスは、
  状態の確認・再読み込み・一時停止・再開しかできない。ほかのユーザー (root を除く) は接続を拒否する
- helper は daemon からしかレポートを受け取らない。root しか書けないディレクトリにあるソケットにつなぎ、
  その相手が root で動く正しい署名 (同じチーム・identifier・hardened runtime) のプロセスかを確かめる。
  daemon の側も、root しか開けないソケットで、自分と同じ署名の root のプロセスにしかキー入力を渡さない。
  他のプログラムは仮想キーボード経由でキー入力を注入することも、送られる内容を読むこともできない。
  helper の場所は設定から変えられない
- daemon と helper は、起動時に macOS のサンドボックスで自分をネットワークから切り離す。自分とその
  子プロセスは、インターネットのソケットを開くことも名前解決もできなくなる (Unix ソケットは使える)。
  「通信しない」はコードの約束だけでなく、macOS が強制するものになる。キー入力を外へ送らせないための
  柵であって、完全なサンドボックスではない (root としてのファイルやプロセスへのアクセスは変わらない)。
  効いているかは `doctor` が表示する
- **設定ファイルは、key-remapper が持つ許可と同じだけ強い。** 設定はあなたのファイルなので、あなたが
  動かすどのプログラムでも書き換えられ、保存すれば読み直される。書き換えられる者は、キーの動作を
  変えられる (別のものを打たせることも含む)。そこから、macOS がキーボードの読み取りを許可していない
  プログラムに「どのキーを押したか」が伝わってはならない。daemon モードでは
  - 設定が実行や表示を求めるもの (`shell:`、`open:`、`notify:`、`on_layer_change`) は、管理者がその
    コマンドや文面そのものを承認した場合にだけ行う。承認済みの一覧は root しか書けないファイルにある。
    最初の `sudo key-remapper install` がその時点の設定にあるものを承認するか尋ねる。それ以降は
    `sudo key-remapper approve` が、増えたものを表示し、確認してから承認する。これがないと、書き換えられた
    設定がキーごとに別のコマンドを割り当て、パスワード欄も含めて打鍵を伝えられてしまう。
    `on_layer_change` にはレイヤー名が渡るので、レイヤー名の一覧と組で承認する
  - macOS の Secure Keyboard Entry が有効な間 (パスワード欄にフォーカスがある間) は、どれも行わない

  - `key-remapper status` は、キーから決まるものを何も答えない (レイヤー、変数、caps word と leader の状態、
    押しているキーの数のいずれも)。status はあなたのどのプログラムからも問い合わせられ、設定はキーごとに
    レイヤーや変数を設定できてしまうため。ステータスバーにレイヤーを出すには、承認の対象である
    `on_layer_change` を使う

  - 保存した状態 (トグルしたレイヤー、変数) は root しか入れないディレクトリに置く。ファイルの大きさや
    更新時刻も見えないようにするため

  残っているもの
  - **設定が送るものそのものは外から見える。** ポインタの位置、修飾キーの状態、caps lock の状態、音量は
    どのプログラムからも読める。書き換えられた設定は、キーが普段送るものに、小さなポインタ移動や修飾キーの
    押下を足せる。これでパスワード欄も含めてキーを区別でき、承認はこれを防がない (これはキーの置き換え
    そのもので、設定の役目だから)。塞ぐには、パスワード入力中は一切置き換えないことになる
  - 承認済みのコマンドが N 個あれば、書き換えられた設定はそれらを好きなキーに割り当て、どれが走ったかで
    キーを N 組に区別できる
  - 承認済みのコマンドが呼ぶスクリプトは、同じプログラムから書き換えられる。ただしそのプログラムは元から
    あなたの権限でコードを実行でき、スクリプトには押したキーが伝わらない
  - standalone モードには root の側がなく、これらの決まりもない (すべてあなたの権限で動き、secure entry 中は
    macOS がキーを見せない)
  - 自分で署名したもの (`install --sign`) は、あなたの証明書を持つものを信頼する。キーチェーンのその証明書を
    使えるプログラムは、同じように自分を署名して agent になりすませる。そうなると、承認済みのどのコマンドが
    いつ走ったかが伝わる。公開しているリリースの署名に使う証明書は、そうしたプログラムの手元にはない
  - `sudo` で実行したものは root で動く。key-remapper のインストーラーも同じ。インストールに使うファイルは、
    実行する前にほかのプログラムに差し替えられない場所に置くこと
- `explain` は自分のプロセスの中で打鍵をシミュレートする。実際の打鍵がどの rule に当たったかを daemon が
  返す手段は用意していない (打っている内容そのものの流出になるので)
- `status` は押下中のキーも、その数も返さない。ログにもキーは書かない (`KEY_REMAPPER_LOG=debug` のときを除く)
- 設定ファイルは root ではなくユーザーの権限で読む (通常のファイルのみ、1 MiB まで、5 秒で打ち切り)
- インストール時、ホームディレクトリ以下への書き込みと署名はユーザーの権限で行う。署名済みのものは
  root 所有の場所にコピーしてから署名を確かめ直す
- 配布物は作者の Developer ID 証明書で署名して公証する (秘密鍵は、実行ごとに作者の承認が要る GitHub の
  Environment の secrets に置く。手元で署名してリリースする場合は作者の Mac だけに置く)。secrets を持たない fork の配布物はアドホック署名だけで、
  各 Mac が自分の証明書で署名する (`install --sign`)
- daemon のログは root:admin 0640、状態ファイルは root 0600

## 制約

- MacBook 内蔵キーボードの占有は OS の変更で壊れうる (macOS 26.4 のベータで一時的に
  Karabiner 含め全滅した前例がある)。そのときは standalone に切り替えれば動く
- `text:` は ASCII のみ。US 配列か JIS 配列 (`text_layout`) のキーを押す
- standalone モードでは、キーボードごとの条件・メディアキー等の出力・Secure Input 中の動作が使えない。
  パスワード欄がキーボードを取った時点で押していたキーは離したことにする (離したことが見えないため)。
  standalone の `[[device_map]]` は hidutil の置き換えで、同じキーボードに自分で設定したものを上書きする。
  standalone が強制終了されると次の起動まで残り、次の起動時に戻す。daemon が動いている間と、
  すでに standalone が動いている間は、standalone は起動しない

## ソースの構成

- `src/engine/` — OS に依存しない変換ロジック (tap/hold・レイヤー・combo など全部)。タイムラインのテストつき
- `src/config.rs` — TOML の読み込み・検証
- `src/keys.rs` — キー名 ↔ HID usage / macOS keycode
- `src/macos/` — IOHIDDevice の占有、イベントタップ、run loop、TIS/NSWorkspace、コード署名の確認
- `src/output/` — 仮想キーボード (vhid / corehid) と CGEvent
- `src/daemon.rs` `src/agent.rs` `src/standalone.rs` — 動作モード
- `src/approve.rs` — 設定が実行してよいコマンドの、管理者が承認した一覧
- `src/runtime.rs` — エンジンと出力のつなぎ、設定の再読み込み、状態の保存
- `src/ipc.rs` — daemon・agent・CLI 間の通信 (キー入力そのものは流さない)
- `src/install.rs` `src/sign.rs` — launchd への登録と、各 Mac での署名
- `src/import.rs` — Karabiner の設定の変換
- `corehid/` — CoreHID の仮想デバイス helper (Swift。`build-helper.sh` は swiftc だけでビルドする)
