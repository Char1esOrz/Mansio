# Mansio｜纯 Rust + GPUI 的 macOS 编程 Agent 工作台

[English](README.md) · **简体中文** · [繁體中文](README.zh-TW.md) · [日本語](README.ja.md) · [下载 macOS 版](https://github.com/Char1esOrz/Mansio/releases/latest)

<!-- i18n-source: README.md @ blob:0d974623d3779239853b0e9a6096c6c76fbd6cc4 -->

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#许可证)
[![Platform: macOS](https://img.shields.io/badge/platform-macOS-lightgrey.svg)](#系统要求)
[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-orange.svg)](https://www.rust-lang.org/)
[![Status: Stable](https://img.shields.io/badge/status-stable-brightgreen.svg)](#项目状态)

**在一个原生窗口里管理 Claude Code、Codex、Antigravity 和 pi。**

忘了上次用哪个 Agent 调试？直接搜对话内容，恢复会话，再从时间线查看每条提示改了哪些文件。应用逻辑与原生界面采用**纯 Rust** 编写，界面由 Zed 使用的 GPU 加速框架 [GPUI](https://www.gpui.rs/) 渲染。

[从源码构建](#从源码构建) · [支持的 Agent](#支持的-agent) · [使用指南](docs/zh-CN/guide.md) · [给编程 Agent 的指南](AGENTS.md)

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/images/main-light.png">
  <img src="docs/images/main-dark.png" alt="Mansio 的新版界面，左侧按项目列出会话，中间显示对话，右侧显示 Git 改动">
</picture>

*所有截图均使用 [demo-home.py](scripts/demo-home.py) 生成的虚构项目、模拟对话和用量数据。*

## 功能

| 想做的事 | 操作方式 |
|---|---|
| 找回昨天的调试会话 | 跨项目、跨 Agent 搜索提问和回复，按 ⌘K 跳转并恢复会话。 |
| 对比两种实现 | 从当前会话分叉，或按 `⌘\` 将两个会话并排显示。 |
| 检查某一轮改动 | 在时间线选择提示，查看逐行差异，写批注后发给 Agent。 |
| 撤销代码改动 | 从本地 Git 检查点恢复文件。对话回退可以单独操作。 |
| 跟进后台工作 | 按 ⌘I 查看等待处理的会话。按 ⌘⇧S 设置定时任务，运行时需保持 Mansio 开启、Mac 唤醒。 |
| 分析用量 | 按 ⌘⇧U 按模型和项目查看 Token 用量及 API 估算费用。估算值与实际订阅账单可能不同。 |

| [审阅改动](docs/images/review.png) | [用量统计](docs/images/usage.png) |
|---|---|
| ![逐行审阅示例 Rust 代码](docs/images/review.png) | ![模拟的每日费用和各模型用量](docs/images/usage.png) |

### 第一次使用

先在终端安装并登录常用的 CLI。[构建 Mansio](#从源码构建) 后按 **⌘T**，选择项目文件夹和 Agent，试着让它说明项目的测试命令。支持聊天的会话可按 **⌘⇧M** 在聊天与 CLI 之间切换。Codex 和 Claude Code 需要等当前任务结束后再切换。

[使用指南](docs/zh-CN/guide.md) 介绍权限、定时任务、侧边对话、浏览器预览、自定义工具、快捷键和清理功能。

<details>
<summary>键盘快捷键</summary>

| 快捷键 | 功能 |
|---|---|
| ⌘T | 新建会话 |
| ⌘K | 切换到标签或会话 |
| ⌘P | 打开项目中的文件 |
| ⌘F、⌘G / ⌘⇧G | 在标签中查找，下一个 / 上一个匹配 |
| ⌘I | 跳到下一个待处理会话 |
| ⌘W / ⌘⇧T | 关闭标签 / 重新打开 |
| ⌘1 … ⌘9、⌃Tab、⌘⇧[ / ⌘⇧] | 选择标签 |
| ⌘L / ⌘E | 聚焦 / 隐藏输入框 |
| ⌘B / ⌘J | 显示或隐藏侧栏 / 时间线 |
| ⌘; | 侧边对话 |
| ⌘⇧M | 切换对话 / CLI |
| ⌘⇧B | 浏览器 |
| ⌘\ | 分屏或单屏 |
| ⌘⇧D | 分叉当前会话 |
| ⌘⇧R | 回退对话 |
| ⌘R | 刷新会话列表 |
| ⌘, | 设置 |
| ⌘⇧U | 用量统计 |
| ⌘⇧S | 定时任务 |
| ⌘+ / ⌘− / ⌘0 | 放大、缩小或恢复文字大小 |
| ⌘/ | 全部键盘快捷键 |

</details>

## 支持的 agent

| Agent | 命令 | 恢复 | 分叉 | 会话历史 | 时间线 | 对话回退 |
|---|---|:---:|:---:|:---:|:---:|---|
| Claude Code | `claude` | ✅ | ✅ | ✅ | ✅ | `/rewind` |
| Codex | `codex` | ✅ | ✅ | ✅ | ✅ | Esc Esc |
| Antigravity | `agy` | ✅ | 聊天¹ | ✅ | ✅ | Esc Esc |
| pi | `pi` | ✅ | ✅ | ✅ | ✅ | `/tree` |
| 终端 | 登录 shell | — | — | — | — | — |

Claude Code、Codex 和 Antigravity 支持聊天与 CLI 两种视图。pi 与自定义命令在终端标签中运行。在**设置 → 自定义 Agent** 中可添加 OpenCode、Aider 等工具。自定义命令没有会话索引和用量统计。

¹ 在聊天视图中。

## 项目状态

旧版用户请先手动安装一次 1.1.0。之后可从 **Mansio → 检查更新…** 获取正式版。应用在前台运行时默认每天向 GitHub 请求一次带签名的更新清单，不发送会话或项目文件。可在“设置 → 通用”关闭自动检查。下载和重启均需确认。

**1.1.0** 支持 Apple 芯片和 Intel Mac。本机编译和使用无需 Apple 开发者账号。下载的安装包未经 Apple 公证。

## 系统要求

- macOS 13 Ventura 或更高版本，Apple 芯片或 Intel 均可
- 至少安装并登录一个受支持的 agent 命令行工具
- Git（随 Xcode Command Line Tools 提供），用于代码检查点

从源码构建还需要：

- [Rust](https://rustup.rs/)（stable 工具链）
- Xcode Command Line Tools（`xcode-select --install`）

## 从源码构建

```bash
git clone https://github.com/Char1esOrz/Mansio.git mansio
cd mansio
scripts/bundle.sh --release      # 构建 target/release/bundle.noindex/Mansio.app
open target/release/bundle.noindex/Mansio.app
```

要安装到本机，请退出 Mansio，在访达中将构建出的应用拖到“应用程序”。运行 `scripts/dmg.sh` 可在 `target/release/bundle.noindex/` 中创建本地磁盘映像。

未配置本地证书时，app 包默认使用 ad hoc 签名，足以在本机使用并让 macOS 允许通知。这种签名每次构建都会变，所以每次重新构建后 macOS 都会再次询问文件访问权限。如果经常构建，请运行一次 `scripts/signing-identity.sh`：它会创建一个仅供本机使用的证书，之后的构建会保留已授予的权限。

请运行 app 包而不是裸二进制：macOS 只为 app 包内的程序提供完整的窗口、菜单栏和通知。

命令行参数是可选的：`open -a Mansio --args [-C <目录>] [程序 [参数...]]` 会在新标签中打开该程序。设置 `MANSIO_LOCALE`（例如 `zh-CN`，或在调试构建中用 `en-XA` 做伪本地化）可覆盖语言设置；设置 `MANSIO_DATA_DIR` 可把设置、聊天和检查点存到另一个目录，例如用来体验首次启动。

设置、打开的标签列表、代码检查点和每个聊天的副本（用于即时打开）保存在 `~/Library/Application Support/Mansio`。

## 工作原理

Mansio 使用你已安装并登录的 CLI。终端标签使用 PTY 和 `alacritty_terminal`。聊天适配层内部采用 Agent Client Protocol（ACP），Codex 通过 `codex app-server` 接入，Antigravity 的两个视图共用一个 `agy` 进程。可选的浏览器面板使用 macOS WebKit。

设置、聊天缓存和 Git 检查点保存在本机。Mansio 没有独立账号服务或遥测。各 CLI 仍可能根据自身配置向服务商发送提示词或文件。详见[技术架构](docs/zh-CN/design.md)、[源码导航](AGENTS.md)和[机器可读文档索引](llms.txt)。

## 文档

| 文档 | English | 简体中文 |
|---|---|---|
| 用户指南 | [docs/en/guide.md](docs/en/guide.md) | [docs/zh-CN/guide.md](docs/zh-CN/guide.md) |
| 设计概览 | [docs/en/design.md](docs/en/design.md) | [docs/zh-CN/design.md](docs/zh-CN/design.md) |
| 国际化 | [docs/en/i18n.md](docs/en/i18n.md) | [docs/zh-CN/i18n.md](docs/zh-CN/i18n.md) |
| 贡献指南 | [CONTRIBUTING.md](CONTRIBUTING.md) | [CONTRIBUTING.zh-CN.md](CONTRIBUTING.zh-CN.md) |

## 本地化

可在**设置 → 通用 → 语言**随时切换界面语言。

| 语言 | 标签 | 应用 | 文档 |
|---|---|:---:|:---:|
| English（英文） | `en-US` | ✅ 源语言 | ✅ 源语言 |
| 简体中文 | `zh-CN` | ✅ | ✅ |
| 繁體中文 | `zh-TW` | ✅ | [快速入門](README.zh-TW.md) |
| 日本語 | `ja` | ✅ | [クイックスタート](README.ja.md) |

欢迎帮忙翻译更多语言。应用使用 [Project Fluent](https://projectfluent.org/)，译者不需要接触任何 Rust 代码。新增语言的方法见 [docs/zh-CN/i18n.md](docs/zh-CN/i18n.md)。

## 参与贡献

欢迎任何形式的贡献：代码、翻译、文档、问题报告和设计建议。提交 PR 前请先阅读[贡献指南](CONTRIBUTING.zh-CN.md)。

本项目遵守[行为准则](CODE_OF_CONDUCT.md)。参与本项目即表示你同意遵守它。

## 安全

请**不要**通过公开 issue 报告安全漏洞。私下报告的方式见 [SECURITY.md](SECURITY.md)。

## 商标声明

Mansio 是一个独立的开源项目，与 Anthropic、OpenAI、Google 或其他任何 agent 厂商均无关联，也未获得它们的认可或赞助。Claude、Claude Code、Codex、Antigravity、Gemini 等产品名称是其各自所有者的商标，此处仅用于指明兼容的软件。

通过 Mansio 使用某个 agent 时，你仍需遵守该 agent 自身的服务条款。

## 许可证

Mansio 采用双许可证，你可以任选其一：

- Apache License 2.0（[LICENSE-APACHE](LICENSE-APACHE) 或 <https://www.apache.org/licenses/LICENSE-2.0>）
- MIT 许可证（[LICENSE-MIT](LICENSE-MIT) 或 <https://opensource.org/licenses/MIT>）

除非你另行明确声明，否则你有意提交并纳入 Mansio 的任何贡献（按 Apache-2.0 许可证的定义），都将按上述方式双重授权，不附加任何其他条款或条件。

> 许可证的法律文本以英文原文为准，本节仅为说明。
