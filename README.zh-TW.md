# Mansio｜以純 Rust 與 GPUI 打造的 macOS 程式開發 Agent 工作台

[English](README.md) · [简体中文](README.zh-CN.md) · **繁體中文** · [日本語](README.ja.md) · [下載 macOS 版](https://github.com/Char1esOrz/Mansio/releases/latest)

<!-- i18n-source: README.md @ blob:0d974623d3779239853b0e9a6096c6c76fbd6cc4 -->

將 Claude Code、Codex、Antigravity（`agy`）與 pi 的工作階段依專案整理。即使忘記上次用了哪個工具，也能搜尋對話、繼續工作，或找出某次提示改了哪些檔案。應用程式邏輯和原生介面以 Rust 撰寫，使用 Zed 採用的 [GPUI](https://www.gpui.rs/) 繪製。

請先手動安裝 1.1.0，之後可從 **Mansio → 檢查更新…** 取得正式版。每天向 GitHub 自動檢查更新的功能可在設定中關閉。下載和重新啟動都需要確認。

![示範工作階段、程式碼與專案概覽](docs/images/main-dark.png)

*畫面中的專案、對話與用量皆為虛構的示範資料。*

## 快速入門

請準備 macOS 13 以上版本、Xcode Command Line Tools 和穩定版 [Rust](https://rustup.rs/)。先在終端機安裝並登入要使用的 CLI。

```sh
git clone https://github.com/Char1esOrz/Mansio.git mansio
cd mansio
scripts/bundle.sh --release
open target/release/bundle.noindex/Mansio.app
```

1. 在 **Settings → General → Language** 選擇「繁體中文」。
2. 按 **⌘T** 選擇專案與 Agent。按 **⌘K** 切換分頁或繼續先前的工作階段。
3. 按 **⌘⇧M** 切換聊天與 CLI。pi 和自訂命令在終端機分頁執行。
4. 在時間軸選取提示，檢視該次變更，也可從 Git 檢查點還原檔案。還原程式碼與回溯對話可分開操作。

設定和檢查點都儲存在 Mac 上。各 CLI 仍會依自己的設定與服務提供者通訊。執行排程時，請保持 Mansio 開啟且 Mac 處於喚醒狀態。

[使用指南（簡體中文）](docs/zh-CN/guide.md) · [開發指南](AGENTS.md) · [MIT](LICENSE-MIT) / [Apache-2.0](LICENSE-APACHE)
