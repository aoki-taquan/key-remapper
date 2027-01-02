# 設定リファレンス

[English](configuration.md) | 日本語

設定は TOML ファイル (ほかのファイルを `include` できる)。key-remapper はこのファイルに書き込まない。保存すると自動で読み直し、
壊れていれば前の設定のまま動き続けて通知で知らせる。`key-remapper check` で検証できる。

例:
- [`examples/minimal.toml`](../examples/minimal.toml) — 最小の設定 (Caps Lock → Control)。まずはここから
- [`examples/eisuu-kana.toml`](../examples/eisuu-kana.toml) — ⌘ の単押しで英数 / かなを切り替える
- [`examples/nav-layer.toml`](../examples/nav-layer.toml) — Space を押している間、h / j / k / l が矢印キー
- [`examples/emacs-cursor.toml`](../examples/emacs-cursor.toml) — 指定したアプリで Emacs 風のカーソル移動
- [`examples/external-keyboard.toml`](../examples/external-keyboard.toml) — キーボードごとに別の設定
- [`examples/full.toml`](../examples/full.toml) — 全機能の例 (MacBook 内蔵キーボードに 40% 配列を載せる)
- [`examples/author.toml`](../examples/author.toml) — 作者自身の設定 (Karabiner-Elements から移植したもの)

## 最初の設定

小さく始めて、1 つずつ足していく。保存すれば反映され、壊れた設定は通知を出して弾き、前の設定のまま
動き続けるので、気軽に試してよい。

1. 最小の例をコピーしてインストールする ([install.ja.md](install.ja.md)):

   ```sh
   mkdir -p ~/.config/key-remapper
   cp examples/minimal.toml ~/.config/key-remapper/config.toml   # Release では share/key-remapper/examples/
   ```

   または `key-remapper init` に、この Mac 用のものを書かせる。いま接続中のキーボードとマウスに名前を付け
   (ID を自分で調べなくてよい)、よくある変更をコメントアウトした行で示す。コメントを外すまで何も変換しない。
   標準出力に書くだけで、自分ではファイルを上書きしない:

   ```sh
   key-remapper init > ~/.config/key-remapper/config.toml
   ```

2. 変えたいキーの名前を調べる。`key-remapper monitor` は押したキーの名前を表示し、`key-remapper keys` は
   全部を一覧する。名前は US 配列での位置を表す (`L` の右のキーは、刻印が何であっても `semicolon`)。
   Karabiner-Elements の `key_code` と同じ。

3. どこに書くかを決める:

   | やりたいこと | 書く場所 |
   |---|---|
   | あるキーを常に別のキーにする | `[[device_map]]` |
   | 単押し・長押し・2 回押しで動きを変える | `[layers.base]` |
   | あるキーを押している間だけ、ほかのキーの意味を変える | レイヤー: `hold = "layer:X"` と `[layers.X]` |
   | 修飾キー付きのショートカットを別のものにする (特定のアプリだけ、も可) | `[[rule]]` |
   | 特定のキーボードだけの設定 | `[devices.X]` を書き、`devices = ["X"]` または `when = { device = ["X"] }` |

4. キーボードごとの設定には、`key-remapper devices` で接続中のキーボードと ID、それぞれに当たる設定を確認する。

5. 使う前に確かめる: `key-remapper check` で検証し、`key-remapper status` で動いている状態を見る。
   `check` は、読み込めるが決して効かない部分も警告する: 前の rule に必ず負ける rule、どこからも
   切り替えないレイヤー、どこでも使っていないデバイス名。
   `key-remapper explain` は、キーの組み合わせがどう動くかと、どの rule やレイヤーがそれを決めたかを、
   打鍵せずに表示する:

   ```
   $ key-remapper explain caps_lock+a --app com.tinyspeck.slackmacgap
   press   caps_lock        +right_control    [device_map: caps_lock is right_control; no binding]
   press   a                -right_control +left_command +left_arrow    [rule "ctrl+a"]
   ```

   キーは rule の `from` と同じ書き方。`--device NAME` で設定に書いたキーボードで打ったことにし、
   `--hold 300` で最後のキーを 300 ms 押し続ける (tap/hold の hold 側を見るとき)。時刻を正確に
   決めたいときは、押す・離すと待ち時間を自分で書く (`tapping_term_ms` の調整に使える):
   `key-remapper explain down:spacebar 150ms h up:spacebar`。
   操作不能になったら `left_control + spacebar + escape` の同時押しで終了する。

例は US 配列のキーボードと、入力ソースが出てくるところでは日本語入力を前提にしている (作者の環境がそうなので)。
書式そのものはどちらにも依存しない。ほかの配列ではキー名が見慣れないだけで (手順 2)、`text:` は
`text_layout = "jis"` にしない限り US 配列で ASCII を打つ。

## 全体

```toml
[settings]
tapping_term_ms = 200        # tap/hold の判定時間
quick_tap_ms = 150           # tap の直後にもう一度押して押し続けると tap 側を押し続ける (キーリピート)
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
ignore_products = ["My Device"]                           # 製品名にこれを含むデバイスも触らない (Karabiner と key-remapper は常に除外)
restore_on_exit = true       # standalone: 終了時に hidutil の置き換えを戻す
text_layout = "us"           # us / jis: macOS が仮想キーボードをどの配列として読むか ("text:" 用)
# passthrough_apps = ['^com\.vmware\.fusion$', "@games"]   # これらのアプリが最前面の間は何も変換しない (補足を参照)
# on_layer_change = "sketchybar --trigger layer"   # キーで切り替えたレイヤーが変わるたびに実行 (補足を参照)
backend = "auto"             # auto / vhid / corehid
# virtual_keyboard = { vendor_id = 0x05ac, product_id = 0x024f, country_code = 0 }   # country_code は vhid だけ

[devices.realforce]          # デバイスに名前を付ける (ID は `key-remapper devices` で確認)
vendor_id = 0x0853
product_id = 0x0146
# product = "Apple Internal Keyboard"   # 製品名の部分一致 (内蔵キーボードは ID が 0)
# ignore = true              # 占有しない
# pointing = true            # マウスとして占有する (ボタン置き換え・速度変更に必要)

[devices.trackball]
vendor_id = 0x047d
pointing = true

[[device_map]]               # 1:1 置き換え。devices なし = 全キーボード。最初に適用される
devices = ["realforce"]
map = { caps_lock = "left_control" }

[[mouse]]                    # pointing = true のデバイス向け
devices = ["trackball"]
reverse_scroll = true
# reverse_horizontal_scroll = true
speed = 1.2
# scroll_speed = 1.0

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
# 条件: app / device / layer / var / input_source と、それぞれの否定 (not_app、not_device …)

[[combo]]
keys = ["j", "k"]
to = "escape"
# term_ms = 50              # この combo だけ combo_term_ms を変える

[leader]
"g s" = "shell:open -a 'GitHub Desktop'"
```

## アクション

| 書き方 | 意味 |
|---|---|
| `"a"` `"cmd+shift+a"` `"left_shift"` | キー (修飾キーだけも可) |
| `"none"` | キーを無効にする |
| `"_"` | 透過: 下のレイヤーに通す |
| `["a", "b"]` | 順に送る (マクロ) |
| `"text:Hello"` | 文字列を打つ (ASCII)。US 配列のキーを押す。記号がずれるなら `text_layout = "jis"` にする |
| `"layer:X"` `"toggle:X"` `"oneshot:X"` `"to:X"` | レイヤー |
| `"sticky:shift"` `"caps_word"` `"leader"` | ワンショット修飾キー / Caps Word / リーダー |
| `"mouse:up"` `"scroll:down"` `"button1"` | マウス |
| `"shell:..."` `"open:Slack"` `"notify:..."` `"reload"` | 副作用 (open はアプリ名・bundle id・パス) |
| `"var:name=1"` `"var_toggle:name"` | 変数 |
| `{ tap = A, hold = B, mode = "timeout" }` | tap/hold。mode: `timeout` / `hold_on_other_key_press` (別名 `balanced_eager`) / `permissive_hold` (別名 `balanced`)。`timeout_ms`・`quick_tap_ms` で全体の設定を上書き |
| `{ alone = A, hold = B, lazy = false }` | 単押し。`timeout_ms` で `alone_timeout_ms` を上書き |
| `{ tap_dance = [A, B, C] }` | タップダンス。`term_ms` で `tap_dance_term_ms` を上書き |

キー名は `key-remapper keys` で一覧できる (Karabiner の key_code と同じ名前)。

## 置き場所と dotfiles

設定ファイルを置くだけ。パスは `$KEY_REMAPPER_CONFIG` → `$XDG_CONFIG_HOME/key-remapper/config.toml`
→ `~/.config/key-remapper/config.toml` の順 (`$XDG_CONFIG_HOME` は絶対パスのときだけ)。これは CLI の場合で、
登録した daemon はインストール時に決めたパス (`~/.config/key-remapper/config.toml`、または `install --config PATH`) を使う。

dotfiles の管理方法は問わない (ただの symlink、GNU Stow、chezmoi など)。保存するだけで反映され、
symlink を別のファイルに張り替えても検知する。

```sh
ln -s ~/dotfiles/key-remapper/config.toml ~/.config/key-remapper/config.toml
```

launchd の plist も dotfiles で管理したい場合は `key-remapper install --print` の出力を使う
(daemon が動かすバイナリは root 所有の場所に置く必要があるので、配置は `install` に任せる)。

## 設定を複数のファイルに分ける

```toml
include = ["devices.toml", "layers/nav.toml", "~/dotfiles/key-remapper/work.toml"]
```

`include` は本体のファイルの先頭、最初の `[セクション]` より前に書く。書いた順に読み込み、最後に本体を重ねる:

- パスは本体のファイルからの相対 (symlink なら実体のファイルから)。`~/` と絶対パスも使える
- `[[rule]]`、`[[combo]]`、`[[device_map]]`、`[[mouse]]` は読んだ順につなぐ。なので include した
  ファイルの rule が本体の rule より先に評価される
- 複数のファイルで定義したレイヤーやデバイスは、全部を合わせたものになる (`[layers.base]` を分けて書ける)
- それ以外で同じものを 2 回設定したら、後に読んだファイルの値になる。本体が最後
- include したファイルからさらに include はできない。include できるのは 16 個まで

include したファイルを保存しても、本体と同じように自動で読み直す。構文エラーにはそのファイルの名前が出る。それ以外のエラーには本体の名前が出て、`[[rule]] #N` は全ファイルを通した番号になる。
設定が読み込めない間 (include が壊れているなど) は前の設定のまま動き続け、数秒おきに読み直すので、
ファイルを直すだけでよい。

## 補足

- 条件付きレイヤーは、ファイルの後ろにあるものほど優先される
- `app` / `input_source` は前後を固定しない正規表現。未設定の変数は `"0"` として比べる
- `layer` / `not_layer` は rule と combo で使える (`[layers.X] when` では使えない)
- rule の `from` で左右を付けて書いた修飾キー (`right_cmd+a`、`left_shift+a`) は、そのキーそのものが
  押されている必要がある。左右を付けない名前 (`cmd+a`) はどちらでもよい。左右は `[[device_map]]` の後で
  判定するので、`right_command` に置き換えたキーは右として扱う。`optional` は左右を見ない
- `passthrough_apps` に書いたアプリ (bundle id の正規表現、または `@グループ`) では、キーボードを物理的な
  ままにする。レイヤー、rule、combo だけでなく、`[[device_map]]` とマウスの設定も効かない
  (standalone モードでは `[[device_map]]` は効いたままになる。そこは macOS が処理しているため)。自前でキーを
  置き換える仮想マシン、リモートデスクトップ、ゲーム向け。切り替わるのはキーを押していない瞬間で、
  キーを押している間にアプリが変わった場合は、全部のキーを離すまで前の動作が続く。非常口は効く。
  効いている間は `key-remapper status` に表示される
- daemon モードでは、`shell:`・`open:`・`notify:`・`on_layer_change` は、管理者がそのコマンドや文面を
  承認した場合にだけ行う。最初の `sudo key-remapper install` がその時点の設定にあるものを承認するか尋ねる。
  足したり変えたりしたら `sudo key-remapper approve` を実行する。増えたものを表示して確認を求める
  (`--yes` で確認を省く。`sudo` なしだと、承認待ちを表示するだけ)。それまでそのキーは何もせず、
  `key-remapper doctor` がその旨を表示する。インストールし直しても、新しく承認されるものはない。
  設定はあなたのどのプログラムからでも書き換えられるファイルなので、そういうプログラムがあなたの打鍵で
  好きなコマンドを走らせるのを防ぐための決まり ([理由](architecture.ja.md#セキュリティ))。レイヤーを
  足したり名前を変えたりすると、`on_layer_change` の承認がもう一度要る。パスワード欄にフォーカスがある間
  (Secure Keyboard Entry) は、どれも行わない。`reload` を割り当てたキーもその間は何もしない。ログにも残さない
- `on_layer_change` のコマンドは、キーで切り替えたレイヤー (押している間の `layer:`、one-shot、toggle) の
  組が変わるたびに、`sh -c` であなたの権限で実行する (`shell:` と同じく agent が実行する)。
  `KEY_REMAPPER_LAYER` にいちばん上のレイヤー、`KEY_REMAPPER_LAYERS` に全部を上から順に、最後を base
  として入れる (`nav,num,base`)。一瞬だけ押すレイヤーでは、押したときと離したときの 2 回実行する。
  `when` で有効になるレイヤーは知らせない。ログイン画面では何も実行しない。レイヤーを知る手段は
  これだけで、`key-remapper status` はレイヤーを答えない
- `leader_timeout_ms` は列全体の制限時間。非常口は `[[device_map]]` の前の物理キーで判定する
  (standalone モードでは後。その時点で macOS が `[[device_map]]` を適用済みのため)

## 状態の保存

`toggle:` で切り替えたレイヤー、`var:` の値、一時停止は
`/Library/Application Support/key-remapper/state/current/state.json` (standalone は
`~/Library/Application Support/key-remapper/state.json`) に保存し、再起動や設定の再読み込みのあとも戻す。
設定から消えたレイヤーは外れる。
