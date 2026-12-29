---
name: verify
description: Zenbuの変更が本当に動くことを確かめる。コードを変えたら、完了と報告する前に必ず使う。
---

結果を推測で書かず、実行した出力で示す。

1. `scripts/verify.sh`（UIを触ったら `--ui` も）。テスト・lint・`find` との完全一致・100万件ベンチを行う。
2. 見た目を変えたら `node scripts/ui-check.mjs <出力先>` のスクリーンショットを自分の目で見る。
3. アプリの殻（`app/src-tauri`）を変えたら実物を起動する。
   - Mac: `cd app/src-tauri && npx @tauri-apps/cli@2 build` でできた `Zenbu.app` を開く
   - Linux: `cargo build --release -p zenbu-app && scripts/smoke.sh out.png`

変更の追従（FSEvents）とアプリの起動は、push後にCIのmacジョブが確かめる。

人の手とMac実機が要るもの（変えたら実機で確認し、できなければ「未確認」と報告する）:
⌥⇧Space、Quick Look、フルディスクアクセス、iCloudの未ダウンロードファイルが取得されないこと。

ベンチは他の重い処理と同時に走らせない。数字が2倍以上ぶれる。
