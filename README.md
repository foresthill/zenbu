# Zenbu（全部）

Windowsの[Everything](https://www.voidtools.com/)のように、打った瞬間にMac中のファイルが見つかる検索アプリ。

- **速い** — 100万ファイルでも、ほとんどの検索が20ms前後
- **正確** — Spotlightに頼らず、自前の索引でディスクと一致させる
- **日本語に強い** — `ガイド`で`がいど`も`ｶﾞｲﾄﾞ`も、Mac特有の濁点分離（NFD）も見つかる。ローマ字の`gaido`でも可
- **安全** — 読むだけ。ファイルの変更も通信もしない

> 状態: 0.1（開発中）。検索・変更の追従・アプリの起動はmacOSのCIで検証済み。画面操作、⌥⇧Space、プレビュー、フルディスクアクセス、iCloudは実機で未確認。

## 入手（Apple Silicon）

Actionsの最新の成功した実行から `Zenbu-mac` をダウンロードし、中のdmgを開いて「アプリケーション」に入れる。公証前なので、初回は「システム設定 → プライバシーとセキュリティ → このまま開く」で許可する。

## ビルド（macOS 12以降）

[Rust](https://rustup.rs)とNode.jsを入れてから：

```bash
cd app/src-tauri && npx @tauri-apps/cli@2 build
```

`target/release/bundle/macos/Zenbu.app` ができる。初回起動後、システム設定 → プライバシーとセキュリティ → フルディスクアクセス で許可して再起動する。

## 検索のしかた

| 入力 | 意味 |
|---|---|
| `見積 2026` | 両方を含む（全角スペース可） |
| `見積\|請求` | どちらかを含む |
| `!下書き` | 含まない |
| `"Application Support"` | 空白ごとそのまま |
| `*.pdf` `IMG_????.jpg` | ワイルドカード |
| `ext:xlsx;csv` | 拡張子 |
| `size:>100mb` `size:1mb..5mb` | サイズ（Finderと同じ1000単位） |
| `dm:today` `dm:先週` `dm:last7days` `dm:2026-12` `dm:>2026-01-01` | 変更日 |
| `file:` `folder:` | ファイルだけ／フォルダだけ |
| `in:~/Documents` | そのフォルダの中 |
| `path:project` `src/main` | パス全体から探す |
| `regex:^IMG_\d+` | 正規表現 |

`|` は空白（AND）より先に結びつく。`a b|c` は「aかつ（bまたはc）」。

⌥⇧Space 表示/非表示、↩ 開く、⌘↩ Finderで表示、⌘Y プレビュー、⇧⌘C パスをコピー、Esc 消去/隠す。

外付け・ネットワークドライブ（`/Volumes`）は既定で対象外。右下の「設定」で開く `config.json` の `exclude` を編集し、再起動すると対象になる。

## 開発

`scripts/verify.sh --ui` ですべて確認できる。方針は [CLAUDE.md](CLAUDE.md)、安全性は [脅威モデル](docs/THREAT_MODEL.md)。

MIT License
