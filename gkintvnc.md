# GlintVNC 保守メモ（公開）

このファイルは共通ルール（ルール6）に従い、今後の開発向けの備考を集約するものです。
詳細な保守情報・非公開メモは、プライベートの `oriyu90/common-rules-document` リポジトリ
（`gkintvnc.md`）で管理します。ここには秘密情報を記載しません。

## 現状（v1.0.0 / 2026-11-19）

- 公開リポジトリ: https://github.com/oriyu90/gkintvnc
- Release: https://github.com/oriyu90/gkintvnc/releases/tag/v1.0.0
- 紹介サイト: https://studio-rizi.pages.dev/projects/gkintvnc/
- DMG は **ad-hoc 署名・未公証**です。初回起動は右クリック→「開く」、
 または「システム設定 → プライバシーとセキュリティ」での許可が必要です。
- 再ビルドごとに cdhash が変わるため、Keychain の許可を再度求められる場合があります。

## 今後の作業（未実装の機能）

- TLS / VeNCrypt / Apple ARD / RA2、Tight / Hextile、Continuous Updates / Fence、
 ExtendedDesktopSize、IME の完全対応は未実装（意図的な先送り）。
- 実機 GUI の手動確認はオーナーにより完了（2026-11-19）。本番環境完了を宣言済み。
- 4K / 5K の長時間負荷測定、fuzz テスト、`cargo audit` / `cargo deny` は未実施。
- Developer ID 署名・notarization へ移行する場合は entitlements を別途レビューする。

## バージョン更新時に触れる箇所

1. `Cargo.toml` の workspace version、`assets/Info.plist`（`package-macos.sh` が同期）
2. `README.md` / `README_JA.md` のバージョン・リンク・検証結果
3. `docs/VERIFICATION_LOG.md` のテスト件数と DMG SHA256
4. GitHub Release のタグ・ノート・添付 DMG
5. studio-rizi の `website/content.js`（PROJECT / RELEASE 情報）と各言語ページ
 （`npm run build` → `validate` → `count-files` → `npm test`）

---

## GlintVNC for Linux（`linux/`）— v1.1.0 / 2026-12-23 追加

- 公開範囲: 本リポジトリの `linux/` サブディレクトリ（macOS 版と同一リポジトリ）。
  タグは `linux-v<version>`、Release 資産は `.deb` / AppImage / `SHA256SUMS`。
- 紹介サイトは既存の https://studio-rizi.pages.dev/projects/gkintvnc/ に Linux 版
  セクションを追加（新規 slug は作らない）。
- Linux 版の既知の制約: Tight gradient フィルタ未対応、TLS/VeNCrypt/ARD 未対応
  （fail-closed）、IME の完全対応なし、Wayland は XWayland 経由。
- バージョン更新時に触れる箇所（Linux 版）:
  1. `linux/Cargo.toml` の workspace version（`linux/packaging/` の両スクリプトが自動取得）
  2. `linux/README.md` / `linux/README_JA.md` のバージョン・テスト件数・検証結果
  3. `linux/CHANGELOG.md` の該当版エントリ
  4. GitHub Release（`linux-v<version>`）のノートと資産、SHA256SUMS の再生成
  5. studio-rizi の `website/projects/gkintvnc/`（4言語）・`website/content.js`・
     `website/sitemap.xml`（`npm run build` → `validate` → `count-files`）
- 検証: `linux/scripts/check.sh`（fmt / check / test / clippy -D warnings）。
  モックサーバーは `linux/tests/mock_rfb.py`。
- 追補（2026-12-23）: 初回接続40秒問題の修正 `f7b19bd`（再接続時の初回要求を
  インクリメンタル化し、消灯中のMacの起床待ちを15秒タイムアウト切断→再接続
  ループなしで待てるようにした）。Release 資産は修正版へ差し替え済み
  （.deb SHA-256 `06361aaa…ad0108` / 3,655,456 bytes、AppImage `698bafcc…ebdd`）、
  紹介サイトの SHA・fileSize も追随（studio-rizi `c19841c`）。
- 追補（2026-12-23）: 接続中の20秒超ラグの修正 `901ce4d`（ネットスレッドが
  PingPong ロックを保持したままポーリングし、UI の `try_lock` が50秒間0回成功する
  飢餓状態だった。デコードをロック外スクラッチへ移し、変更行コピーのみ短時間ロック）。
  Release 資産は修正版へ差し替え済み（.deb SHA-256 `bb5917fe…e8cc` / 3,655,984 bytes、
  AppImage `b51b23c6…5d49`）、紹介サイトも追随（studio-rizi `504e395`）。
- 追補（2026-12-24）: 表示経路の最適化 `210f6d6`（残像の原因だった行全体コピーを
  矩形範囲コピーに修正、プロトコル層 `poll_event` で二重コピーを排除、
  256×256タイル部分更新で転送量を削減）。Release 資産は修正版へ差し替え済み
  （.deb SHA-256 `b5a2afd1…52d2a` / 3,656,768 bytes、AppImage `0535dde5…32b69`）、
  紹介サイトも追随（studio-rizi `7460d51`）。
- 追補（2026-12-25）: 複数同時接続でのクリップボード同期 `dc75a28`（単一の既知値方式に変更し、
  最新イベントが全接続先とこのPCに反映されるよう収束させる。実機 192.0.2.108 とモックの2接続で検証）
  と、ホイール倍率の設定追加 `f62be1a`（プロファイル毎 1〜10倍、既定1）。
  Release 資産は修正版へ差し替え済み（.deb SHA-256 `75728d6c…2532` / 3,636,000 bytes、
  AppImage `ea3b7f56…1b07a`）、紹介サイトも追随（studio-rizi `50da278`）。
- 追補（2026-12-25）: デバッグパス `3c1efb2`（クリップボード日本語の文字化け/「?」化を修正:
  受信UTF-8優先+Latin-1フォールバック、送信UTF-8。自動再接続時のクリップボード再送も追加）。
  Release 資産は修正版へ差し替え済み（.deb SHA-256 `0d51ff2a…67e8d5` / 3,636,568 bytes、
  AppImage `cb367d97…89b957`）、紹介サイトも追随（studio-rizi `2116338`）。
- 追補（2026-12-26）: クリップボード即時化・大文字入力・ホイール上限拡張 `2956320`。
  クリップボードはポーリング 200ms→100ms（macOS 版は 500ms→100ms）+ フォーカス回復時
  即時同期 + Wayland/X11 バックエンド自動切替（読めない選択所有者で固定されないため）。
  大文字は英字に Shift レベル（大文字 keysym）を持たせ、送信済み keysym から Shift を
  判定し CapsLock 追跡も追加（x11vnc `-xkb` / macOS 画面共有で Shift+A が 'a' になる問題を
  実機で再現・修正確認: 旧 `abcxyz` → 新 `AbCxyZ`）。ホイール倍率は 1〜10倍から 1〜50倍へ
  （プリセット ×20/×50 + スライダー、キュー上限も拡張）。
  Release 資産は修正版へ差し替え済み（.deb SHA-256 `641f4530…503f` / 3,656,844 bytes、
  AppImage `d05e6597…b34ce` / 6,916,600 bytes）。
- 追補（2026-12-26）: クリップボード受信時の `\uXXXX` エスケープ復元 `eeb3c60`。
  x11vnc は U+00FF 超の文字を `\uXXXX` リテラルに変換して ServerCutText で送るため、
  リモートの日本語コピーが `\u30ea\u30af...` のままローカルに貼られていました
  （生プロトコルで確認: 11文字の日本語+ABC が69バイトで到着）。
  受信デコード時にエスケープを元の文字へ戻す（サロゲートペア含む）よう修正し、
  Linux/macOS 両版に適用。送信は従来どおり UTF-8（リモート X11 の UTF8_STRING では
  元の日本語で読めることを確認）。実機で「リクエストの詳細テストABC」がそのまま
  ローカルに届くことを再確認。Release 資産は修正版へ差し替え済み
  （.deb SHA-256 `ee19d437…3340` / 3,658,792 bytes、AppImage `2c773a47…262c` / 6,912,504 bytes）。
