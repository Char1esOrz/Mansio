# Mansio — Rust と GPUI で作る macOS 向け AI コーディングエージェントの作業環境

[English](README.md) · [简体中文](README.zh-CN.md) · [繁體中文](README.zh-TW.md) · **日本語** · [macOS 版をダウンロード](https://github.com/Char1esOrz/Mansio/releases/latest)

<!-- i18n-source: README.md @ blob:0d974623d3779239853b0e9a6096c6c76fbd6cc4 -->

Claude Code、Codex、Antigravity（`agy`）、pi の会話をプロジェクトごとにまとめて検索できます。アプリ本体とネイティブ UI は Rust で実装し、描画には Zed と同じ [GPUI](https://www.gpui.rs/) を使っています。

1.1.0 は手動でインストールしてください。以降は **Mansio → アップデートを確認…** から安定版を入手できます。GitHub への毎日の自動確認は設定で無効にできます。ダウンロードと再起動には確認が必要です。

![デモ用の会話と変更ファイルの一覧](docs/images/main-light.png)

*画面内のプロジェクト、会話、使用量はすべてデモ用の架空データです。*

## クイックスタート

macOS 13 以降、Xcode Command Line Tools、安定版の [Rust](https://rustup.rs/) が必要です。使いたい CLI をインストールし、ターミナルでログインしてください。

```sh
git clone https://github.com/Char1esOrz/Mansio.git mansio
cd mansio
scripts/bundle.sh --release
open target/release/bundle.noindex/Mansio.app
```

1. **Settings → General → Language** で「日本語」を選びます。
2. **⌘T** でプロジェクトとエージェントを選択します。過去の会話は **⌘K** で再開できます。
3. **⌘⇧M** でチャットと CLI を切り替えます。pi とカスタムコマンドはターミナルで動作します。
4. タイムラインでプロンプトを選ぶと、その回の差分を確認できます。コードの復元と会話の巻き戻しは別の操作です。

設定とチェックポイントは Mac に保存されます。各 CLI は自身の設定に従って外部サービスと通信します。定期タスクの実行には Mansio の起動と Mac のスリープ解除が必要です。

[ユーザーガイド（英語）](docs/en/guide.md) · [開発者向け案内](AGENTS.md) · [MIT](LICENSE-MIT) / [Apache-2.0](LICENSE-APACHE)
