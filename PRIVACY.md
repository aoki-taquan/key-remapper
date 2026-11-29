# Privacy Policy — key-remapper

Last updated: 2026-11-29

key-remapper is an open-source keyboard customization utility for macOS.

## What it processes

- Keyboard and pointing-device input from devices connected to your Mac, in order to
  apply the remapping rules you write in your own configuration file.
- The bundle identifier of the frontmost application and the current input source ID,
  only to evaluate conditions in your configuration (for example, "only in this app").

## What it does not do

- It does not collect, store, log, or transmit your keystrokes or any personal data.
- It has no network access, analytics, telemetry, or crash reporting.
- Input is processed in memory on your Mac and is immediately forwarded to the virtual
  keyboard/pointing device. Nothing is kept after it is processed.
- The local control socket used by its own processes never carries keystrokes.

Optional debug logging (`KEY_REMAPPER_LOG=debug`) writes every input event — including
anything you type, such as passwords — to a local log file on your Mac, only when you
explicitly enable it. The daemon log is readable by administrators of the Mac. Turn debug
logging off and delete the log when you are done.

## Contact

aoki-taquan — https://github.com/aoki-taquan/key-remapper/issues

---

## プライバシーポリシー (日本語)

key-remapper は macOS 用のオープンソースのキーボードカスタマイズツールです。

- 接続されたキーボード・マウスの入力を、あなたが書いた設定に従って変換するためだけに処理します。
- 設定の条件判定のために、最前面のアプリの bundle id と現在の入力ソースの ID を参照します。
- キー入力や個人情報を収集・保存・送信しません。ネットワーク通信、解析、テレメトリはありません。
- 入力は Mac のメモリ上で処理され、すぐに仮想キーボード/マウスに渡されます。処理後に保持しません。
- デバッグログ (`KEY_REMAPPER_LOG=debug`) を明示的に有効にした場合に限り、入力イベント (パスワードなど打った内容すべて) をローカルのログに書きます。daemon のログはこの Mac の管理者が読めます。調査が終わったら無効にし、ログを消してください。
