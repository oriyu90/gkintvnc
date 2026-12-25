# GlintVNC for Linux

Debian 13 (trixie) 向けの軽量 VNC ビューア。RFB 3.3 / 3.7 / 3.8 と VNC 認証を
実装したプロトコルコア (`rfb-protocol`) と、winit + egui の GUI
(`glintvnc-app`) からなる Cargo ワークスペースです。

- **Author:** Yuki_Orita (折田悠希 / おりたゆうき)
- **License:** MIT — 全文とサードパーティ通知は [LICENSE](LICENSE) を参照
- **Repository:** https://github.com/oriyu90/gkintvnc (`linux/` ディレクトリ)
- **Website:** https://studio-rizi.pages.dev/projects/gkintvnc/
- **English README:** [README.md](README.md)

macOS 版オリジナル **GlintVNC** (Studio Rizi / Yuki_Orita, MIT) の Linux 版です。
プロトコルコアと GUI は Linux 向けに書き直されています。

## 主な機能

- **RFB 3.3 / 3.7 / 3.8** ハンドシェイク、セキュリティタイプ交渉 (None / VNC Auth)
- **エンコーディング**: Raw / CopyRect / RRE / Hextile / Tight (基本) / ZRLE
- **行儀の悪いサーバー耐性**: 破損矩形・巨大更新・切り詰めストリームで panic せず
  `Err` を返して切断 (形状計算は checked 演算、1更新 128 MiB / 1フレームバッファ
  16 Mpx の上限、truncation fuzz 1278 オフセットで 0 panic)
- **差分更新のみ描画** (非インクリメンタル要求は接続直後と「再描画」ボタンのみ)
- **プロファイル管理** (作成 / 編集 / 削除 / 接続) と設定の永続化
  (`~/.config/glintvnc-linux/config.toml`)
- **パスワードは OS の秘密情報ストアのみ** に保存 (Linux: Secret Service /
  keyring、サービス名 `glintvnc-linux`)。TOML・ログ・コマンドライン引数には書きません
- **キーボード**: 物理キー位置ベースのプリセット 5 種 + ユーザーリマップ (下記)
- **表示スケール**: Fit / 1:1 / Stretch
- **自動再接続**: 切断検知 → 押下中キー/ボタンの解放 → バックオフ
  (0.5 秒から指数的に増加、最大 30 秒) → 再接続 → 全画面再同期
- **クリップボード同期**: 接続中は常に双方向で共有 (ループ防止付き、設定不要)
- **モダンなダークテーマ GUI**: プロファイルカード一覧、フレーム付きで閉じられる
  警告バナー、状態色付きステータス表示
- マウス / ホイール / ドラッグ中のモーション間引き、切断・フォーカス喪失時の
  スタックキー防止 (解放キー一括送信)

## スクリーンショット

| プロファイル一覧 | プロファイル編集 |
|---|---|
| ![プロファイル一覧](assets/screenshots/profiles.png) | ![プロファイル編集](assets/screenshots/editor.png) |

未接続画面ではプロファイルがカード形式で一覧表示され、各カードからそのまま
接続・編集・削除できます。選択中のカードは青枠で示されます。

## ビルド要件 (Debian 13)

```sh
sudo apt install build-essential pkg-config libdbus-1-dev \
                 libx11-dev libxkbcommon-dev libwayland-dev libgl1-mesa-dev
```

- **必須**: `cargo` / `rustc`、`pkg-config`、`libdbus-1-dev`
  (`libdbus-1-dev` はパスワード保存用 keyring (Secret Service) が libdbus に
  リンクするため必須です。最終バイナリがビルド時にリンクするのは libdbus のみで、
  X11 / Wayland / GL は実行時に dlopen されます)
- `libx11-dev` / `libxkbcommon-dev` / `libwayland-dev` / `libgl1-mesa-dev` は
  実行時に必要なライブラリ (X11 / XkbCommon / Wayland / EGL・GLX) の
  開発パッケージです。ビルド時に pkg-config が使うため入れておくのが確実です
- Rust は [rustup](https://rustup.rs) での導入を推奨します。`apt` の `cargo` /
  `rustc` でも edition 2021 のためビルドできるはずですが、依存 (egui 0.38 など)
  が新しい rustc を要求する場合は rustup を使ってください
  (開発・検証は cargo/rustc 1.99.1 で実施)

## ビルドとインストール

```sh
# ビルドのみ
cargo build --release
# 実行
./target/release/glintvnc-app

# ビルド + ~/.local へのインストール (バイナリ / デスクトップファイル / アイコン)
./install.sh

# すでに release ビルド済みのバイナリをそのままインストールする場合
SKIP_BUILD=1 ./install.sh

# アンインストール
./install.sh --uninstall    # または ./uninstall.sh
```

`install.sh` は冪等です (何度実行しても上書きインストールされます)。インストール先:

| ファイル | インストール先 |
|---|---|
| バイナリ | `~/.local/bin/glintvnc-app` |
| デスクトップファイル | `~/.local/share/applications/glintvnc-linux.desktop` |
| アイコン (SVG) | `~/.local/share/icons/hicolor/scalable/apps/glintvnc.svg` |

`~/.local/bin` に `PATH` が通っていない場合は、`~/.profile` などに
`export PATH="$HOME/.local/bin:$PATH"` を追加してください。

## Debian パッケージ (.deb)

Debian 13 (amd64) 向けのバイナリパッケージを `packaging/build-deb.sh` で
作成できます (手動ステージング + `dpkg-deb --build`。`fakeroot` 不要、
ルート権限も不要です):

```sh
./packaging/build-deb.sh            # cargo build --release + パッケージ化
SKIP_BUILD=1 ./packaging/build-deb.sh  # release 済みバイナリをそのまま使う
```

出力は `dist/glintvnc-linux_<version>_amd64.deb` (ビルド日時を含まないため
再現性があります)。インストールは `sudo dpkg -i <deb>` で行います。
依存パッケージ (`libc6`, `libdbus-1-3`, `libx11-6`, `libxkbcommon0`,
`libwayland-client0`, `libgl1`, `libegl1` 等) は apt が解決します。

## 初回起動とプロファイル作成

1. `glintvnc-app` を起動すると、まず「プロファイル一覧」画面が出ます。
   スタータープロファイルが 1 件入っているので選んで「編集」するか、
   「新規」で作成します。
2. プロファイル編集画面で入力する項目:
   - **名前** (Secret Service のエントリ名になります)
   - **ホスト** / **ポート** (既定 5900。`:1` ディスプレイ番号なら 5901)
   - **パスワード** (空欄なら VNC 認証なし / None 接続を試みます)
   - 表示スケール、自動再接続、クリップボード同期、キーボードプリセット等
3. 「保存」で `~/.config/glintvnc-linux/config.toml` に書き込まれます
   (`$XDG_CONFIG_HOME` があればそちらが優先)。
   形式は `config.example.toml` を参照。**パスワードはこのファイルに含まれません**
   (構造上フィールドが存在しません)。

### パスワードの保存先 (Secret Service)

- パスワードは Secret Service (GNOME Keyring / KWallet 等の D-Bus サービス) に、
  サービス名 `glintvnc-linux`、エントリ名 = プロファイル名 で保存されます。
  保存には Secret Service が動いている必要があります (GNOME / KDE の
  デスクトップセッションなら通常動いています)。
- **Secret Service が使えない環境** (最小構成の WM、ヘッドレス、D-Bus セッション
  なし等) では、パスワードは**そのセッションのメモリ上にのみ**保持され、
  アプリ終了で失われます。起動時と編集時にその旨の警告が UI に表示されます。
- パスワードが設定ファイル・ログ・コマンドライン引数に現れることはありません
  (ログには長さのみ、単体テストで grep 確認済み)。
- VNC 認証 (VNCAuth) は仕様上パスワードを **8 文字に切り詰め**ます。
  9 文字以上入力しても 8 文字目までしか認証に使われません (RFB 標準の挙動です)。

## キーボードプリセット

入力はローカルの論理文字ではなく **物理キー位置** (`KeyboardEvent.code`) を
第一とし、プリセット表で「物理位置 → X11 keysym」へ変換します。そのため
ローカルとリモートの配列が違っても、押した位置がリモートで同じ位置になります。

| プリセット | 配列 | 特徴 |
|---|---|---|
| `us104` | US 104/105 | 標準。記号は US 配列の位置 |
| `uk105` | UK 105 | `£` (`3`+Shift), `¬`, `#~` 等の UK 固有キー |
| `jp106` | JIS 106 | `@`, `^`, 円記号 (¥), 無変換/変換, かな (ひらがなカタカナ), 半角/全角, ろ |
| `apple_jp` | Apple JIS | Command / Option / かな・英数 / 円記号 (下記参照) |
| `apple_us` | Apple US | Command / Option を US 配列で |

- **`apple_jp` の Command / Option**:
  - Command (⌘) は `command_as` 設定で切替可能 — `"super"` (既定) なら
    Super_L/Super_R を送り、`"ctrl"` なら Control_L/Control_R を送ります
    (リモートが Windows/Linux で Ctrl+C 等を Command で押したい場合に `"ctrl"`)。
  - Option は常に Alt_L/Alt_R を送ります。
  - かな / 英数、円記号、F1〜F12 はそのまま F キーとして送ります。
- 対応キー: F1-F24, Insert/Delete/Home/End/PageUp/PageDown, 矢印,
  PrintScreen / ScrollLock / Pause, NumLock, Menu, メディアキー
  (再生/停止/次/前/音量), テンキー 0-9 / Decimal / Enter / 演算記号。
- 文字キーは Latin-1 コードポイントの keysym、シフト時はプリセット表の
  Level-2 keysym (例: jp106 の `2`+Shift は `"`) を送ります。

### ユーザーリマップ (`remaps`)

`config.toml` のプロファイル内 `remaps` に、ペア
`[物理キー名, 割り当て]` の配列で記述します。割り当ては X11 keysym 名
(小文字) または `0x…` 数値の両形式が使えます。

```toml
remaps = [
  ["F13", "0x1008FF13"],   # F13 → XF86AudioRaiseVolume (音量上げ)
  ["KeyA", "ctrl_l"],      # A キー → 左 Ctrl
]
```

不明な keysym 名は起動時に UI へ警告表示され、そのリマップだけが無視されます
(アプリは落ちません)。

GUI ではプロファイル編集画面でプリセットをボタンで選ぶほか、keysym 名を
入力せずに割り当てられます。「よく使う割当 (ワンタッチ)」のボタン
(CapsLock→Ctrl、無変換→Alt、左Alt↔左Ctrl入れ替え等) や、「キーボードから
選んで割当 (ボタンだけ)」で物理キーの絵柄ボタン → 割当先ボタンの順に選ぶ
だけでリマップが追加されます。

Shiftを押しながら使う割当も指定できます。TOMLでは `"base|shifted"` 形式
(例: `["Digit2", "2|at"]` = 通常は `2`、Shift時は `@`)、GUIでは「Shift割当
モード」をONにして割当先ボタンを押すと Shift側が設定されます。

## 複数ウィンドウで同時接続

ツールバーの **「＋新規ウィンドウ」** を押すと、選択中のプロファイルで
新しいウィンドウ (別プロセス) が開き、そのまま接続します。各ウィンドウは
独立した接続・キーボード設定を持つため、複数台を同時操作できます。
子ウィンドウは設定ファイル (`config.toml`) を書き戻さない (編集ボタン等も
無効) ので、プロファイルの編集・保存は元のウィンドウで行ってください。

コマンドラインからも起動できます: `--profile <名前>` でプロファイル選択、
`--connect` で起動時接続 (例: `glintvnc-app --profile office --connect`)。
`--help` / `-h` で使い方、`--version` / `-V` でバージョンを表示します。
接続中は **Ctrl+R** で再描画 (非インクリメンタル全更新要求) を送れます。

## 表示スケール

| 設定 | 動作 |
|---|---|
| `fit` | ウィンドウに収まるよう等倍率で縮小/拡大 (レターボックス、既定) |
| `1:1` | 1 物理ピクセル = 1 画面ピクセル。画面より大きい場合はスクロール |
| `stretch` | ウィンドウいっぱいに縦横非等倍で引き伸ばし |

ポインタ座標はスケールを考慮して変換されます。ホイールは 50px ごとに
VNC ボタン 4/5 (横方向 6/7) として送られます。

## 自動再接続とクリップボード

- 切断を検知すると、押下中のキー / マウスボタンをまず解放
  (`release_all_inputs`) してから、バックオフ付きで自動再接続します
  (0.55 秒 → 1.1 → 2.1 → 4.5 → 8.6 → 16.6 → 最大 30 秒、ジッター付き)。
  再接続後は非インクリメンタル要求で画面全体を再同期します。
  接続中は切断前の最後のフレームを表示し続けます。
- UI には切断理由と再接続待ち (試行回数・残り秒数) が表示され、
  「↻ 再接続」(バックオフを即時リセット) / 「⏹ 切断」 /
  「再描画」(非インクリメンタル全更新要求、Ctrl+R/F5 相当) ボタンがあります。
- クリップボードは接続中、常に双方向で共有されます。サーバーからの
  ServerCutText をローカルクリップボードへ、ローカルのコピーをサーバーへ
  送ります (直近送信文を保持するループ防止付き)。ローカルのコピーは
  100ms 間隔のポーリングとウィンドウへのフォーカス回復時に即時同期され、
  Wayland / X11 (XWayland) の両バックエンドを自動で切り替えて読みます。
  テキストは UTF-8 で送受信されます (受信時は UTF-8 優先、無効な場合は
  Latin-1 へフォールバック) ため、日本語もそのまま往復します。

## ⚠ セキュリティに関する注意

**標準 VNC プロトコル (RFB) は通信を暗号化しません。** VNC 認証は
チャレンジレスポンス方式ですが、これはパスワード自体を送らないだけで、
**画面内容・入力・クリップボードはすべて平文**で流れます (中間者に丸見えです)。

- 必ず **信頼できる LAN 内** でのみ使用してください。
  インターネット経由で使う場合は SSH トンネルや VPN 経由にしてください
  (例: `ssh -L 5900:localhost:5900 user@server` して `localhost:5900` に接続)。
- パスワードを保存したくない場合はプロファイルのパスワード欄を空にしてください
  (その場合は接続ごとに…ではなく、None 認証として接続します。サーバー側で
  認証が必須の設定になっている場合は接続が拒否されます)。

## トラブルシューティング

### 「OS の秘密情報ストア (Secret Service) を利用できません」と表示される

Secret Service が動いていない環境です (最小構成の WM、`dbus-daemon` 未起動、
GNOME Keyring 未インストール等)。パスワードはメモリ上にのみ保持され、
終了時に失われます (毎回入力が必要です)。Debian 13 のデスクトップ環境なら
通常 `gnome-keyring` / `kwalletd` が動いています。必要なら:

```sh
sudo apt install gnome-keyring   # または kwalletd を提供するパッケージ
```

### Wayland セッションで起動しない / 画面が出ない

このアプリは X11 / XWayland で動作します (glutin の GLX/EGL は XWayland 上で
動作します)。Wayland ネイティブは未対応です。`DISPLAY` が設定されているか
確認してください (`echo $DISPLAY`)。GNOME / KDE の Wayland セッションでは
XWayland が自動で使われます。最小構成の Wayland コンポジタで
XWayland が無い場合は X11 セッションで起動するか、`xwayland` を有効にして
ください。うまく切り替わらない場合は環境変数で X11 を強制できます:

```sh
WINIT_UNIX_BACKEND=x11 glintvnc-app
```

### 認証に失敗して再接続を繰り返す (auth loop)

パスワードが違う場合、自動再接続ではバックオフ付きで再試行しますが、
**認証失敗が 5 回連続したら自動再接続を停止**します (無限ループ防止)。
その場合は「切断」理由とともに未接続画面に戻ります。修正するには:

- 「⏹ 切断」ボタンで止め、プロファイル編集でパスワードを修正する
- 自動再接続を off にしたプロファイルを使う (1 回だけ試行します)
- Secret Service に保存済みの古いパスワードが使われている可能性があります。
  プロファイル名を変えるか、編集画面でパスワードを再入力して保存してください
  (パスワード欄を空で保存すると保存済みパスワードは削除されます)
- 8 文字を超えるパスワードは 8 文字に切り詰められます (上記参照)

### その他

- 「接続がタイムアウト」: ホスト / ポートを確認 (ディスプレイ番号 `:N` は
  ポート `5900+N`)。ファイアウォールも確認してください。
- 画面が更新されない: 「再描画」ボタンで全更新を要求できます。
- 日本語 IME による入力は送れません (下記の既知の制限)。

## 既知の制限

- **Tight JPEG 矩形**: 対応済み (純 Rust の `jpeg-decoder` でデコード)。
  ただし Tight の gradient フィルタは未対応で、その矩形を受け取ると
  `Unsupported` エラーになり切断→自動再接続します。
- **日本語 IME は非対応** (オリジナルの GlintVNC と同様)。`Event::Text` /
  IME 確定文字は「Unicode keysym として送る」トグル (既定 on) で送られますが、
  リモート側の IME との組み合わせは完全ではありません。
- クリップボードは UTF-8 で送受信します (受信時は Latin-1 へフォールバック)。
  厳密に Latin-1 のみのサーバーでは日本語などは文字化けします。
- カーソル疑似エンコーディングは要求しません。サーバーがフレームバッファに
  描画するカーソルがそのまま表示されます。
- Wayland ネイティブは未対応 (XWayland 経由で動作)。
- デスクトップのリサイズ (DesktopSize) は対応。画面の回転は VNC では送れないため
  サーバー側の設定で行ってください。

## 開発者向け

```sh
cargo test --workspace          # 216 テスト (rfb-protocol + glintvnc-app)
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release
```

詳細は `crates/glintvnc-app/README.md`, `crates/rfb-protocol/README.md` を参照してください。

## ライセンス

MIT License。オリジナルの **GlintVNC (Studio Rizi)** を参考仕様としており、
その作者に感謝します (https://studio-rizi.pages.dev/projects/gkintvnc/)。
