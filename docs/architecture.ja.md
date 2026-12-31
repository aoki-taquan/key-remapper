# 仕組みとセキュリティ

[English](architecture.md) | 日本語

## 構成

```
物理キーボード/マウス ─(占有)→ daemon (root) ─stdin→ helper (root、CoreHID の仮想キーボード/マウス) ─→ macOS
                                 ↑ 最前面アプリ・入力ソース     ↓ shell: open: notify: の実行依頼
                            agent (ユーザーのセッション) ←──────┘
```

| プロセス | 権限 | 役割 |
|---|---|---|
| `daemon` | root (LaunchDaemon) | 物理デバイスの占有、変換 (エンジン)、仮想キーボードへの出力、状態の保存 |
| `key-remapper-vhid` (helper) | root (daemon の子)。`via=agent` のときはユーザー (agent の子) | CoreHID の HIDVirtualDevice。daemon から受け取ったレポートを流すだけ |
| `agent` | ユーザー (LaunchAgent) | 最前面アプリ・入力ソースを daemon に知らせる、シェル実行などをユーザー権限で行う、入力監視の許可を求める |
| `standalone` | ユーザー | ドライバなし。イベントタップと hidutil で動く |

設定はユーザーの権限で動かした子プロセス (`key-remapper __read-config`) が読み、daemon に渡す。

### 出力

| backend | 経路 |
|---|---|
| corehid (`via=daemon`) | daemon が helper を直接起動し、パイプでレポートを渡す |
| corehid (`via=agent`) | root から仮想デバイスを作れない環境向けの予備。agent が helper を起動して中継する。daemon が直接起動した helper が無い間はこちらを使う。daemon は直接起動をやり直し続け (数秒ごと、3 回続けて失敗したら 5 分ごと)、成功したらすぐ戻る |
| vhid | Karabiner-DriverKit-VirtualHIDDevice の root 専用ソケット |

### ログイン画面

| 画面 | 変換 |
|---|---|
| 再起動直後の FileVault のロック解除画面 | されない (macOS が起動する前なので、Karabiner を含めどのソフトでも無理) |
| ログアウト後・ユーザー切り替え時のログイン画面 | される (vhid、または corehid が `via=daemon` のとき) |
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

- キー入力そのものを読むのは daemon と helper (どちらも root) だけ。`via=daemon` ではユーザーのプロセスを通らない
- daemon は、自分と**同じ署名** (designated requirement が一致し、hardened runtime 付き) のプログラムにしか
  キー入力の中継・シェル実行の依頼・最前面アプリの受け付けをしない。uid が同じだけの別のプロセスは、
  状態の確認・再読み込み・一時停止・再開しかできない。ほかのユーザー (root を除く) は接続を拒否する
- helper は親プロセスの署名 (同じチーム・identifier・hardened runtime) を確かめ、一致しなければ起動しない
  (他のプログラムに仮想キーボード経由でキー入力を注入させないため)。helper の場所は設定から変えられない
- `explain` は自分のプロセスの中で打鍵をシミュレートする。実際の打鍵がどの rule に当たったかを daemon が
  返す手段は用意していない (打っている内容そのものの流出になるので)
- `status` は押下中のキーそのものを返さない (数だけ)。ログにもキーは書かない (`KEY_REMAPPER_LOG=debug` のときを除く)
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
- `text:` は US 配列の ASCII のみ
- standalone モードでは、キーボードごとの条件・メディアキー等の出力・Secure Input 中の動作が使えない

## ソースの構成

- `src/engine/` — OS に依存しない変換ロジック (tap/hold・レイヤー・combo など全部)。タイムラインのテストつき
- `src/config.rs` — TOML の読み込み・検証
- `src/keys.rs` — キー名 ↔ HID usage / macOS keycode
- `src/macos/` — IOHIDDevice の占有、イベントタップ、run loop、TIS/NSWorkspace、コード署名の確認
- `src/output/` — 仮想キーボード (vhid / corehid) と CGEvent
- `src/daemon.rs` `src/agent.rs` `src/standalone.rs` — 動作モード
- `src/runtime.rs` — エンジンと出力のつなぎ、設定の再読み込み、状態の保存
- `src/ipc.rs` — daemon・agent・CLI 間の通信 (キー入力そのものは流さない)
- `src/install.rs` `src/sign.rs` — launchd への登録と、各 Mac での署名
- `src/import.rs` — Karabiner の設定の変換
- `corehid/` — CoreHID の仮想デバイス helper (Swift。`build-helper.sh` は swiftc だけでビルドする)
