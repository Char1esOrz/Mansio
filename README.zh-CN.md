<div align="center">

# Mansio

**终端 coding agent 的驿站**

[English](README.md) · **简体中文**

[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#许可证)
[![Platform: macOS](https://img.shields.io/badge/platform-macOS-lightgrey.svg)](#系统要求)
[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-orange.svg)](https://www.rust-lang.org/)
[![Status: RC 1](https://img.shields.io/badge/status-RC%201-blue.svg)](#项目状态)

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/images/main-light.png">
  <img src="docs/images/main-dark.png" alt="Mansio 的窗口：左侧是按项目分组的会话，中间是与 agent 的对话，右侧是项目的改动">
</picture>

</div>

<!-- i18n-source: README.md @ blob:fd6f70b9456742981318918f474867d852ec860d -->

---

Mansio 是一个 macOS 原生应用，把你在终端里使用的各个 coding agent 集中到一处。[Claude Code](https://code.claude.com/)、[Codex](https://github.com/openai/codex)、[Antigravity](https://antigravity.google/)（`agy`）、[pi](https://pi.dev/) 以及其他命令行 agent，都在 Mansio 里**按原样运行**：不做修改，跑在真正的伪终端里，由它们自己登录。Mansio 在外面补上终端缺少的能力：统一的会话浏览器、一键切换，以及对话和代码都能回退的时间线。

Mansio 用 Rust 编写，界面使用 [GPUI](https://github.com/zed-industries/zed) 渲染。GPUI 是 Zed 编辑器背后的 GPU 加速 UI 框架。

> **为什么叫这个名字？** 古罗马的帝国驿传（*cursus publicus*）沿着大道设立了一系列驿站。信使在每一座 *mansio* 歇脚、补给，然后从停下的地方继续上路。Mansio 为你的 agent 做的是同一件事。

| 审查改动 | 用量统计 |
| --- | --- |
| ![审查改动](docs/images/review.png) | ![用量统计](docs/images/usage.png) |

## 目录

- [功能](#功能)
- [支持的 agent](#支持的-agent)
- [项目状态](#项目状态)
- [系统要求](#系统要求)
- [从源码构建](#从源码构建)
- [设计原则](#设计原则)
- [文档](#文档)
- [本地化](#本地化)
- [参与贡献](#参与贡献)
- [安全](#安全)
- [商标声明](#商标声明)
- [许可证](#许可证)

## 功能

- **统一的会话浏览：** Claude Code、Codex、Antigravity 和 pi 的会话按项目目录分组，项目的顺序由你决定。搜索既匹配标题，也匹配对话内容：跨项目、跨 agent 搜索每个会话里的提问和回复。
- **命名与置顶：** 可以在列表中重命名、置顶或隐藏会话，agent 自己的文件不会改动。
- **删除：** 删除一个对话，连同 agent 和 Mansio 为它保存的全部内容。项目文件、代码检查点和用量数字会保留。
- **清理：** 设置中有一页列出 agent 留下的内容，例如没有对话的文件夹和空对话，由你选择删除哪些。你自己选的文件夹不会出现在里面。
- **即时切换：** 正在运行的会话常驻在标签页中。点击历史会话即可在新标签中恢复，按 ⌘K 可跳转到任意标签或会话，不必再查 ID 或输入 `--resume`。
- **分屏：** 两个会话并排显示，聊天或终端均可，中缝可拖动。按 ⌘\ 分屏，或按住 ⌥ 点击标签，在当前标签旁打开。下次启动时会恢复分屏。
- **任意终端 agent：** PATH 中的其他 CLI（OpenCode、Amp、Aider、Cursor、Copilot、Goose、Kimi、Qwen Code 等）会出现在新建会话对话框里，也可以在“设置 → 自定义 Agent”或 `agents.json` 中添加任意命令。它们在终端标签中运行，没有历史、搜索和用量统计。
- **对话或 CLI：** 点一下，或按 ⌘⇧M，即可在聊天界面和 agent 自己的命令行界面之间切换，会话不变。
- **分叉：** 把一个会话复制为新会话，尝试另一条思路。
- **回退：** 时间线列出会话中的每条提示。“代码恢复到此处”会把工作目录恢复到发送该提示时的状态，且可以撤销。“回退对话”会打开 agent 自带的回退功能（Claude Code 的 `/rewind`、Codex 和 Antigravity 的 Esc Esc、pi 的 `/tree`）。在聊天里，把指针移到你的某条消息上，可以看到它的发送时间，并从那里分叉、回退到它之前、编辑后重新发送，或复制它。
- **改动审阅：** 点击时间线中的任意记录，即可查看这一轮改动了哪些文件，以及每个文件带行号和语法高亮的差异。“全部改动”显示会话开始以来的所有改动。把鼠标移到某一行（或选中多行）后点 + 即可写批注；“发送给 agent”会把所有批注连同文件、行号和代码放进输入框。
- **代码检查点：** 每次发送提示时，Mansio 会把工作目录记录到自己数据目录下的影子 Git 仓库中，绝不触碰你的仓库、暂存区和分支。
- **输入框：** 终端下方的多行编辑器，完整支持输入法。提示以粘贴方式发送给 agent，中日韩文字和长提示都能完整送达。
- **状态一目了然：** 每个标签都会显示 agent 是在工作、空闲、已完成还是需要你处理。后台会话完成时会发送 macOS 通知。
- **待处理收件箱：** 你不在时已经完成、或需要你回应的会话会在侧边栏中标出，并在顶部显示数量。按 ⌘I 跳到等得最久的那个。
- **快捷操作：** 输入框上方的常用命令按钮，例如中断 agent、压缩上下文、切换模型。可以在 `quick-actions.json` 中添加自己的按钮（设置 → 自定义…）。
- **外观：** 深色、浅色或跟随系统；窗口的字体和文字大小（⌘+ / ⌘−），以及终端和代码的字体与字号；回滚历史行数。
- **聊天视图：** Claude Code、Codex 和 Antigravity 会话可以像桌面聊天应用一样以对话形式显示。Claude Code 的运行方式与 Claude 桌面版相同（交互式 `claude`，结构化输入输出，从不使用 `-p`）；Codex 的运行方式与它的编辑器扩展相同（`codex app-server`）；Antigravity 的聊天是标签页中正在运行的 `agy` 的另一种显示方式，所以工作时也可以来回切换，不会中断任何事。视图包括流式 Markdown 回复、可折叠的思考过程、带输出和 diff 的工具调用卡片、按钮式权限请求、模型、思考强度与模式选择、斜杠命令提示。代码块和 diff 带语法高亮。输入 `@` 可引用项目中的文件或文件夹；图片可以粘贴、拖入或通过回形针按钮添加，随消息一起发送。任何聊天标签页都可以切换到 agent 自己的终端再切回来，会话保持不变。
- **侧边面板：** 仿照桌面编码应用，可拖动边缘调宽，分为：概览（项目的文件夹、分支、指令、记忆和 MCP 服务器，agent 创建的文件，以及未提交的改动）；时间线；改动（项目 Git 仓库的当前分支、最近一次提交、未提交的文件及其 diff，分支对应的 PR 及其检查结果，以及让 agent 审查、提交、创建 PR 或修复失败检查的按钮；Mansio 自己从不写入仓库）；任务（agent 的计划、当前这一轮的步骤，以及后台运行的任务，可查看输出或停止）；文件（项目文件树，可只读预览：代码高亮、Markdown 排版、图片；把文件拖进消息，或点“引用”）；终端（在项目目录打开的 shell）；浏览器；侧边对话；扩展。
- **内置浏览器：** 在对话旁边查看 agent 做出的页面（⌘⇧B）。它会列出项目正在运行的服务，打开聊天和终端中的 `localhost` 链接，并能把页面截图加入消息。
- **侧边对话：** 就当前对话提问而不写入对话，agent 工作时也可以（⌘;）。
- **上下文详情：** 聊天输入框里的圆环可展开上下文窗口的构成，细到每个 MCP 工具、记忆文件和技能，并提供自动压缩阈值和压缩会话的按钮。对于 Antigravity，还显示上一轮和本会话的 token。
- **命令行工具：** 在设置中查看各 agent 程序的已装版本并更新。Mansio 与你的 shell 在相同位置查找它们，无论是用 Homebrew、npm 还是官方安装程序安装的；也可以自己选择程序和数据目录。
- **集中管理权限：** 设置中会显示 Mansio 及其 agent 拥有哪些 macOS 权限（文件夹、本地网络、通知），并可逐项提前申请，避免 agent 工作到一半被打断。从不申请完全磁盘访问。
- **额度：** 在侧边栏底部并排显示 Claude Code、Codex 和 Antigravity 的 5 小时额度和每周额度，以及各自的重置时间，可以自己选择显示哪些。数据来自各 agent 自己的程序，查询不发送消息，也不消耗额度。额度用完时，聊天可以等到重置后自动继续，并可用开关控制。
- **定时任务：** 让 agent 每小时、每天或在指定的星期做一件事，每次运行都是独立的对话，可单独设置文件夹、模型和权限。Mac 睡眠时错过的时间会补做。
- **用量统计：** 按小时、天、模型和项目统计各 agent 的 token 用量，数据读自 agent 自己的会话记录：按 API 标价估算的费用、请求数、缓存命中率、成功率、输出速度和首字时间，配有每日图表、可排序的明细表和一年的热力图（⌘⇧U）。agent 删除旧会话后，已统计的数字仍会保留。
- **扩展面板：** 侧边面板列出当前标签页的 agent 在项目和全局范围加载的 MCP 服务器、技能、插件和说明文件（`CLAUDE.md`、`AGENTS.md`、`GEMINI.md`）。只读；只读取名称、描述和地址，从不读取环境变量、请求头或令牌。
- **手动压缩上下文：** 上下文详情中的「压缩会话」按钮，以及所有支持该命令的 agent 的 `/compact` 快捷操作。
- **终端渲染：** ⌘ 点击打开链接，拖入的文件以路径形式输入；内置配色方案（One Dark、Catppuccin、Tokyo Night、Dracula、Gruvbox、Nord、Solarized、GitHub Light），可设光标形状与闪烁；框线和方块字符按图形绘制，边框与进度条无缝衔接。
- **桌面端会话：** 由桌面端创建的 Claude Code 会话会带有标记；打开可能仍在别处运行的会话前，Mansio 会先确认。
- **重启后保留标签：** 下次启动时会恢复上次打开的标签，选中时自动恢复对应会话。
- **多语言：** 支持英文和简体中文，可在设置中随时切换。

### 快捷键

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

## 支持的 agent

| Agent | 命令 | 恢复 | 分叉 | 会话历史 | 时间线 | 对话回退 |
|---|---|:---:|:---:|:---:|:---:|---|
| Claude Code | `claude` | ✅ | ✅ | ✅ | ✅ | `/rewind` |
| Codex | `codex` | ✅ | ✅ | ✅ | ✅ | Esc Esc |
| Antigravity | `agy` | ✅ | 聊天¹ | ✅ | ✅ | Esc Esc |
| pi | `pi` | ✅ | ✅ | ✅ | ✅ | `/tree` |
| 终端 | 登录 shell | — | — | — | — | — |

代码检查点对所有 agent 都可用。

¹ 在聊天视图中。

## 项目状态

**1.0.0-rc.1** 可在 macOS 上从源码构建。本机编译和使用无需 Apple 开发者账号。下载的安装包未经 Apple 公证。

| 里程碑 | 范围 | 状态 |
|---|---|---|
| M1 | 终端渲染、PTY、输入法、i18n 基础 | ✅ 完成 |
| M2 | 标签页、会话浏览、恢复、快速切换 | ✅ 完成 |
| M3 | 输入框、代码检查点、时间线、回退与分叉 | ✅ 完成 |
| M4 | Antigravity 与 pi、状态检测、通知 | ✅ 完成 |
| M5 | 可配置 agent、视觉打磨、签名的 1.0 | 本地候选版就绪，待发行签名与公证 |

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
cp -R target/release/bundle.noindex/Mansio.app /Applications/
```

运行 `scripts/dmg.sh` 可在 `target/release/bundle.noindex/` 中创建本地磁盘映像。

未配置本地证书时，app 包默认使用 ad hoc 签名，足以在本机使用并让 macOS 允许通知。这种签名每次构建都会变，所以每次重新构建后 macOS 都会再次询问文件访问权限。如果经常构建，请运行一次 `scripts/signing-identity.sh`：它会创建一个仅供本机使用的证书，之后的构建会保留已授予的权限。

请运行 app 包而不是裸二进制：macOS 只为 app 包内的程序提供完整的窗口、菜单栏和通知。

命令行参数是可选的：`open -a Mansio --args [-C <目录>] [程序 [参数...]]` 会在新标签中打开该程序。设置 `MANSIO_LOCALE`（例如 `zh-CN`，或在调试构建中用 `en-XA` 做伪本地化）可覆盖语言设置；设置 `MANSIO_DATA_DIR` 可把设置、聊天和检查点存到另一个目录，例如用来体验首次启动。

设置、打开的标签列表、代码检查点和每个聊天的副本（用于即时打开）保存在 `~/Library/Application Support/Mansio`。

## 设计原则

1. **agent 原样运行。** Mansio 在伪终端里启动官方的命令行程序，不打补丁，不重新实现，也不代理它们的网络请求。
2. **不碰凭证。** Mansio 从不读取、保存或转发认证 token 和 API key。每个 agent 自己登录，和在终端里用时完全一样。
3. **本地优先。** Mansio 没有遥测，也没有云端组件。它读取会话文件只是为了建立索引，而且只读取其中的消息记录。
4. **平稳降级。** 会话文件是各家 agent 的内部格式，随时可能变化。即使 Mansio 解析失败，你仍然可以在终端里打开和使用这个会话。

## 文档

| 文档 | English | 简体中文 |
|---|---|---|
| 用户指南 | [docs/en/guide.md](docs/en/guide.md) | [docs/zh-CN/guide.md](docs/zh-CN/guide.md) |
| 设计概览 | [docs/en/design.md](docs/en/design.md) | [docs/zh-CN/design.md](docs/zh-CN/design.md) |
| 国际化 | [docs/en/i18n.md](docs/en/i18n.md) | [docs/zh-CN/i18n.md](docs/zh-CN/i18n.md) |
| 贡献指南 | [CONTRIBUTING.md](CONTRIBUTING.md) | [CONTRIBUTING.zh-CN.md](CONTRIBUTING.zh-CN.md) |

## 本地化

| 语言 | 标签 | 应用 | 文档 |
|---|---|:---:|:---:|
| English（英文） | `en-US` | ✅ 源语言 | ✅ 源语言 |
| 简体中文 | `zh-CN` | ✅ | ✅ |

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
