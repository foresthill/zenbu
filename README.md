<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
  <img src="docs/logo.svg" alt="Zenbu" width="280">
</picture>

# イチブで、ゼンブ。

名前の一部を打った瞬間に、Mac中のファイルが全部見つかる検索アプリ。Windowsの[Everything](https://www.voidtools.com/)に憧れて作りました（提携・公認関係はありません）。

**[ダウンロード](https://github.com/foresthill/zenbu/releases/latest/download/Zenbu.dmg)** ・ [紹介ページ](https://foresthill-mandala.pages.dev/works/zenbu/) ・ [English](https://foresthill-mandala.pages.dev/works/zenbu/en/)

- **速い** — 100万ファイルでも、ほとんどの検索が20ms前後
- **正確** — Spotlightに頼らず、自前の索引でディスクと一致させる
- **日本語に強い** — `ガイド`で`がいど`も`ｶﾞｲﾄﾞ`も、Mac特有の濁点分離（NFD）も見つかる。ローマ字の`gaido`でも可
- **安全** — 読むだけ。ファイルを変更せず、情報を外へ送らない。通信は更新の確認と、下の「類推」をオンにしたときのダウンロード1回だけ。どちらも既定では自分で押したときだけ

> 状態: 0.1（プレビュー版）。検索・変更の追従・アプリの起動はApple SiliconのMacで自動テスト済み。Intel Macでは未確認。漢字の読み（`mitsumori`で`見積`）には未対応。

## 入れ方（macOS 12以降、Apple Silicon / Intel）

[Zenbu.dmg](https://github.com/foresthill/zenbu/releases/latest/download/Zenbu.dmg)を開き、「アプリケーション」に入れて起動する。初回は画面のガイドに沿って「フルディスクアクセス」を1つ許可する。Developer ID署名とAppleの公証済み。

## ビルド（macOS 12以降）

[Rust](https://rustup.rs)とNode.jsを入れてから：

```bash
cd app/src-tauri && npx @tauri-apps/cli@2 build
```

`target/release/bundle/macos/Zenbu.app` ができる。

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

## 類推（ラボ、初期設定オフ）

メニューの「表示」→「類推でも探す（ラボ）」をオンにすると、「税金」で`確定申告.pdf`、「去年の京都の写真」で去年の画像のように、意味の近いものを「もしかして」として別枠に出す。結果が多いときは右下のボタンか⌘Gで見られる。

オンにするとき約49MBのデータを1回だけダウンロードし、計算はMacの中で行う。対象はホームフォルダの書類・画像・動画・音楽・フォルダの名前。推測なので外れることもある（[精度の実測](lab/README.md)）。

## 開発

`scripts/verify.sh --ui` ですべて確認できる。方針は [CLAUDE.md](CLAUDE.md)、安全性は [脅威モデル](docs/THREAT_MODEL.md)。

参加のしかたは [CONTRIBUTING.md](CONTRIBUTING.md)、脆弱性の報告は [SECURITY.md](SECURITY.md)。

MIT License。同梱する他のソフトウェアの表記は [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt)。
