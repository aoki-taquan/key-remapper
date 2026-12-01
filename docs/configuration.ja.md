# 設定リファレンス

[English](configuration.md) | 日本語

設定は TOML 1 枚。key-remapper はこのファイルに書き込まない。保存すると自動で読み直し、
壊れていれば前の設定のまま動き続けて通知で知らせる。`key-remapper check` で検証できる。

例:
- [`examples/config.toml`](../examples/config.toml) — Karabiner の設定を移植したもの
- [`examples/full.toml`](../examples/full.toml) — 全機能の例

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
backend = "auto"             # auto / vhid / corehid
# virtual_keyboard = { vendor_id = 0x05ac, product_id = 0x024f, country_code = 0 }   # country_code は vhid だけ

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
| `"text:Hello"` | 文字列を打つ (US 配列の ASCII) |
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
symlink の張り替え (Nix の世代切り替えなど) も検知する。

補足:
- 条件付きレイヤーは、ファイルの後ろにあるものほど優先される
- `app` / `input_source` は前後を固定しない正規表現。未設定の変数は `"0"` として比べる
- `layer` / `not_layer` は rule と combo で使える (`[layers.X] when` では使えない)
- `leader_timeout_ms` は列全体の制限時間。非常口は `[[device_map]]` の前の物理キーで判定する

```sh
ln -s ~/dotfiles/key-remapper/config.toml ~/.config/key-remapper/config.toml
```

home-manager なら、作業ツリーを直接指しておくと保存するだけで反映される (darwin-rebuild 不要):

```nix
xdg.configFile."key-remapper/config.toml".source =
  config.lib.file.mkOutOfStoreSymlink "${config.home.homeDirectory}/dotfiles/files/config/key-remapper/config.toml";
```

store に固めたい場合は `.source = ./config.toml;` でもよい (世代を切り替えると自動で読み直す)。

launchd の plist も dotfiles で管理したい場合は `key-remapper install --print` の出力を使う
(daemon が動かすバイナリは root 所有の場所に置く必要があるので、配置は `install` に任せる)。

## 状態の保存

`toggle:` で切り替えたレイヤー、`var:` の値、一時停止は
`/Library/Application Support/key-remapper/state.json` (standalone は
`~/Library/Application Support/key-remapper/state.json`) に保存し、再起動や設定の再読み込みのあとも戻す。
設定から消えたレイヤーは外れる。
