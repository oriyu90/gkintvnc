# glintvnc-app — GlintVNC for Linux (GUI)

RFB 3.3/3.7/3.8 VNC ビューアの GUI 部分。プロトコルコアは `crates/rfb-protocol`
(別担当) を利用します。

## 構成

```
crates/glintvnc-app/
  src/
    main.rs      winit + glutin + egui(glow) 統合 (薄いプラットフォーム層)
    app.rs       egui UI: プロファイル管理 / 接続画面 / 表示 / 入力 / クリップボード
    net.rs       ネットワークスレッド (ReconnectingSession 駆動, ping-pong 二重バッファ,
                 容量2の有界フレーム通知チャネル)
    rfb_link.rs  rfb-protocol クレートへの唯一の境界モジュール (API 差分吸収)
    profile.rs   プロファイルと ~/.config/glintvnc-linux/config.toml (XDG) 永続化
    secrets.rs   パスワード保存 (keyring / Secret Service, サービス名 "glintvnc-linux")
    keymap/      物理キー → X11 keysym マッピング (本 crate の最重要要件)
      mod.rs       Keymap 本体 (押下集合追跡 / release-all / リマップ解決 / Text 重複排除)
      presets.rs   us104 / uk105 / jp106 / apple_jp / apple_us の変換表
      keysyms.rs   keysym 定数 + 名前デコード (ctrl_l, kp_enter, xf86audioraisevolume, 0x…)
    view.rs      Fit / 1:1 / Stretch の配置と座標変換、ホイール→ボタン変換
  README.md      (このファイル)
config.example.toml  (ワークスペースルート: 設定形式の例)
```

## ビルド・テスト

```sh
cargo test  -p glintvnc-app
cargo build -p glintvnc-app
cargo clippy -p glintvnc-app -- -D warnings
```

## 起動

```sh
cargo run -p glintvnc-app --release
# または
./target/release/glintvnc-app
```

X11 / XWayland (`DISPLAY` 必須) で動作します。Wayland ネイティブは未対応です
(glutin の GLX/ EGL は XWayland 上で動作します)。

## 設定

* 保存先: `~/.config/glintvnc-linux/config.toml`
  (`$XDG_CONFIG_HOME` があれば `$XDG_CONFIG_HOME/glintvnc-linux/`)
* 形式は `config.example.toml` を参照。
* **パスワードは TOML に書かれません** (構造上フィールドが存在しません)。
  `keyring` crate (Linux: Secret Service) のサービス `glintvnc-linux`、
  エントリ名 = プロファイル名 に保存します。
* Secret Service が利用できない環境では、パスワードはメモリ上にのみ保持され、
  UI にその旨の警告が表示されます (終了で失われます)。設定ファイル・ログ・
  コマンドライン引数には決して出力しません (単体テストで確認)。

## キーボードマッピング (keymap モジュール)

* 入力源は **物理キー** (`winit::keyboard::PhysicalKey::Code` / W3C
  `KeyboardEvent.code`)。ローカルの配列に依存せず、プリセット表で
  「物理位置 → X11 keysym」へ変換します (押した位置が常にリモートで同じ位置に
  なるため、配列違いのキーボードでも安全)。
* プリセット: `us104` / `uk105` (£, ¬, #~) / `jp106` (@, ^, 円記号, 無変換/変換,
  ひらがなカタカナ, 半角全角, ろ) / `apple_jp` (Command=Super または Ctrl 切替,
  Option=Alt_L, かな/英数, 円記号, F1-F12 はそのまま F キー) / `apple_us`。
* 網羅キー: F1-F24, Insert/Delete/Home/End/PageUp/PageDown/矢印,
  PrintScreen/ScrollLock/Pause, NumLock, Menu, XF86 メディアキー
  (PlayPause/Stop/Next/Prev/Volume), テンキー 0-9/Decimal/Enter/演算記号。
* 修飾キーは物理キー (ShiftL/R, CtrlL/R, AltL/R, SuperL/R) として送出し、
  押下集合を `HashMap<KeyCode, keysym>` で追跡。フォーカス喪失・切断・終了時に
  `release_all` (送信済み keysym を使った解除 + `release_all_inputs`) を行い
  スタックキーを防ぎます。
* ユーザーリマップ (`config.toml` の `remaps`):
  `"KeyA" = "ctrl_l"` (keysym 名) / `"F13" = "0x1008FF13"` (数値) の両形式。
  不明な名前は UI に警告を表示するだけで起動しません (落ちません)。
* IME は非対応 (本家と同様)。`KeyEvent.text` / `Ime::Commit` のテキストは
  「Unicode keysym として送る」トグル (既定 on) で処理し、同じフレーム内で
  物理キー由来の文字と重複しないよう排除します。
* 文字キーは Latin-1 コードポイントの keysym、シフト時はプリセット表の
  Level-2 keysym を送ります (例: jp106 の `2`+Shift は `"` = 0x22)。

### eframe を使わない理由

`Event::Key { physical_key }` の物理キーを第一とする
ですが、eframe の入力パイプライン (egui-winit) は、egui に対応する表現がない
物理キー — `IntlYen` / `IntlRo` / `Convert` / `NonConvert` / `KanaMode` /
`Lang1-5` / テンキーの独立キー — を **そもそも egui に転送しません**
(egui-winit 0.26〜0.38 の `key_from_key_code` が `_ => None`)。
JIS プリセットの必須要件 (無変換/変換/かな/円記号) を満たすため、この crate は
winit 0.30 + egui 0.38 + egui_glow/glutin を直接組み合わせた独自の薄い統合層を
使います。winit は X11 の evdev スキャンコードからこれらすべてを
`PhysicalKey::Code` として届けます (確認済: winit 0.30.13
`platform_impl/linux/common/xkb/keymap.rs`: 89→IntlRo, 92→Convert,
93→KanaMode, 94→NonConvert, 124→IntlYen)。

### 依存関係の追加とその理由

| 依存 | 理由 |
|---|---|
| `winit`, `egui`, `egui_glow`, `glutin`, `glutin-winit` | 上記の通り eframe を使わないための GUI スタック |
| `arboard` | ローカル ↔ サーバーのクリップボード同期 (システムクリップボード読み書き) |
| `keyring` | パスワード保存 (Secret Service) |
| `serde` + `toml` | 設定ファイル |
| `log` + `env_logger` | ログ (パスワードは長さのみ出力) |
| `tempfile` (dev) | 設定保存のテスト |

## ネットワークスレッド

* `rfb-protocol` の `ReconnectingSession` を専用スレッドで駆動。
* フレーム通知は容量 2 の有界チャネル (`sync_channel(2)`) + `try_send` —
  UI が遅れても通知はドロップされ、ping-pong バッファ上の「最新フレーム」だけが
  意味を持ちます。
* フレームバッファは 2 スロットの `Arc<Mutex<PingPong>>`。ネットスレッドは
  「読まれていない側」に書いて反転し、UI はロックを短時間 (memcpy の間だけ)
  保持します。
* 切断時は必ず `release_all_inputs` を送ってから再接続バックオフ
  (`next_backoff`, 最大30秒) に入ります。UI には切断理由と
  再接続待ち (試行回数・残り秒数) を表示し、「↻ 再接続」(バックオフ即時リセット)
  「⏹ 切断」「🖼 再描画」(非インクリメンタル全更新要求) ボタンを備えます。
* ポインタは 1 フレームに 1 回、最新座標のみ送信 (ドラッグ中のモーション間引き)。
  ホイールは 50px ごとに VNC ボタン 4/5 (横方向 6/7) を press+release します。

## テスト

* プリセット 5 種の主要キー変換表 (JIS の `@` `^` `¥` `ろ`、UK の `£` `¬` `#~`、
  F1-F24, テンキー, メディアキー, 修飾キー) を単体テスト。
* 押下集合 → release-all、プリセット変更後の解放 keysym、重複押下の無視、
  リマップ (名前 / 0x 数値 / 不明名で警告) をテスト。
* config.toml 往復 + **TOML にパスワードが含まれないこと** をテスト。
* ping-pong 二重バッファ、有界チャネルのドロップ動作、座標変換 (Fit/Stretch)、
  ホイールノッチ、クリップボードのループ防止をテスト。
