# 参与贡献 Mansio

[English](CONTRIBUTING.md) · **简体中文**

<!-- i18n-source: CONTRIBUTING.md @ blob:452426eea83b5201bf073a8fbfebe70956d2cf8f -->

> 本文译自英文版，内容不一致时以英文版为准。

感谢你对 Mansio 的关注！欢迎任何形式的贡献：代码、翻译、文档、问题报告和设计建议。

参与本项目即表示你同意遵守[行为准则](CODE_OF_CONDUCT.md)。

## 目录

- [贡献方式](#贡献方式)
- [开始之前](#开始之前)
- [开发环境](#开发环境)
- [Pull Request 流程](#pull-request-流程)
- [编码规范](#编码规范)
- [国际化规则](#国际化规则)
- [翻译](#翻译)
- [文档](#文档)
- [贡献的授权](#贡献的授权)

## 贡献方式

- **报告 bug**：使用 bug 报告模板，并写明 macOS 版本、Mansio 版本和涉及的 agent 版本。
- **提出功能建议**：使用功能建议模板，先讲清楚要解决的问题，再谈方案。
- **翻译**：把应用或文档翻译成你的语言，见[翻译](#翻译)。
- **改进文档**：修正错别字、补充说明、澄清含糊之处都很有价值。
- **写代码**：可以从标记为 `good first issue` 和 `help wanted` 的 issue 开始。

## 开始之前

- 对于比小修复更大的改动，请**先开一个 issue**，讨论好方案再投入时间。
- 请阅读[设计概览](docs/zh-CN/design.md)，尤其是第 2 节的**合规原则**。读取 agent 凭证、修改 agent 二进制或代理模型请求的改动不会被接受。
- 安全问题必须私下报告，见 [SECURITY.md](SECURITY.md)。

## 开发环境

需要：

- macOS（最低版本见 README）
- [Rust](https://rustup.rs/) stable 工具链
- Xcode 命令行工具：`xcode-select --install`
- 至少一个支持的 agent 命令行工具，用于手动测试

常用命令：

```bash
cargo build                  # 构建所有 crate
cargo run -p mansio          # 运行应用
cargo test --workspace       # 运行测试
cargo fmt --all              # 格式化
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask i18n-check       # 检查各语言文案与翻译文档
scripts/bundle.sh            # 构建 target/debug/bundle.noindex/Mansio.app
scripts/signing-identity.sh  # 运行一次：让 macOS 权限在多次构建间保留
```

改动涉及窗口、菜单或通知时，请用打包后的应用测试，不要用 `cargo run`。

想让测试不碰你自己的数据，可以换用其他目录启动：

```bash
# 把 Mansio 自己的设置、检查点和缓存放到临时目录
open --env MANSIO_DATA_DIR=/tmp/mansio-data target/debug/bundle.noindex/Mansio.app

# 连项目和会话也用虚构的，适合截图
scratch=$(mktemp -d)
demo=$(scripts/demo-home.py "$scratch/home") || exit 1
open -n --env HOME="$demo" --env SHELL=/bin/zsh --env ZDOTDIR="$demo" \
  --env MANSIO_DATA_DIR="$demo/Library/Application Support/Mansio" \
  --env CODEX_HOME="$demo/.codex" --env CLAUDE_CONFIG_DIR="$demo/.claude" \
  --env PI_CODING_AGENT_DIR="$demo/.pi/agent" \
  --env PI_CODING_AGENT_SESSION_DIR="$demo/.pi/agent/sessions" \
  target/debug/bundle.noindex/Mansio.app
```

宣传图和公开演示只使用模拟数据。仅设置 `MANSIO_DATA_DIR` 无法隔离各 Agent 自己的会话。确认侧栏只有 atlas、ledger 和 field-notes 三个演示项目，再导出应用窗口。

代码结构：

| 路径 | 内容 |
|---|---|
| `crates/app` | GPUI 应用：工作区、聊天、终端视图、右侧栏、对话框 |
| `crates/agents` | agent 定义、会话索引、搜索和用量，全部只读 |
| `crates/acp` | Agent Client Protocol 客户端 |
| `crates/claude` | 把 Claude Code 接入聊天视图 |
| `crates/term` | PTY 与终端状态 |
| `crates/snapshot` | 代码检查点，以及项目仓库的只读视图 |
| `crates/i18n`、`locales` | 本地化及其文案 |
| `xtask` | 仓库检查 |

## Pull Request 流程

1. Fork 仓库，从 `main` 创建分支（例如 `feat/session-search` 或 `fix/ime-enter`）。
2. 改动保持聚焦：一个 PR 只做一件事。
3. 确保本地 `fmt`、`clippy`、`test`、`i18n-check` 全部通过。
4. 提交信息遵循 [Conventional Commits](https://www.conventionalcommits.org/zh-hans/) 规范：
   - `feat(timeline): add fork from checkpoint`
   - `fix(term): handle IME composition on Enter`
   - `docs(zh-CN): sync design overview`
   - `i18n(ja): add Japanese translation`
5. 提交 PR，填写模板，并关联对应的 issue。
6. 维护者会进行审阅，请耐心等待并及时回应反馈。

面向用户的改动，请在 [CHANGELOG.md](CHANGELOG.md) 的 **Unreleased** 下添加一条记录。

## 编码规范

- 使用 `rustfmt` 默认风格。CI 中 Clippy 警告视为错误。
- `crates/agents`、`crates/acp`、`crates/claude`、`crates/snapshot`、`crates/i18n` 不依赖 GPUI，保证可以单元测试。
- agent 适配器必须**宽松地**解析会话文件：跳过未知字段和记录；解析失败时降级功能，而不是崩溃。
- 绝不记录、缓存或复制 agent 会话文件中的非消息记录。
- 优先使用小而命名清晰的函数；库代码使用明确的错误类型（`thiserror`），只在应用边界使用 `anyhow`。

## 国际化规则

Mansio 从第一天起就做本地化，完整规范见 [docs/zh-CN/i18n.md](docs/zh-CN/i18n.md)。要点：

- **不硬编码任何面向用户的文字。** 在 `locales/en-US/*.ftl` 中添加消息，界面代码里用 `t!(cx, "message-id")`。
- **不在 Rust 中拼接句子或按复数分支。** 使用 Fluent 的占位符和选择器。
- 消息 ID 用 `kebab-case`，以功能区域为前缀（`session-`、`timeline-`、`settings-`、`error-` 等），描述含义而不是措辞。
- 含义不直观的消息，加一行 `#` 注释给译者。
- 如果改变了现有消息的**含义**，请使用新的 ID。
- 你只需要更新 `en-US`。在同一个 PR 里顺便更新其他语言很欢迎，但不是必须的。

## 翻译

### 应用

1. 把 `locales/en-US/` 复制为 `locales/<标签>/`，`<标签>` 为 BCP 47 语言标签，如 `ja`、`zh-TW`、`pt-BR`。
2. 翻译消息。保持消息 ID 和占位符（`{ $name }`）不变，并按你的语言调整复数选择器。
3. 确认 `locale-native-name` 是该语言的本地名称。构建时会自动发现该语言；运行 `cargo test -p mansio-i18n` 检查能否加载。

### 文档

1. 创建 `README.<标签>.md` 和/或 `docs/<标签>/…`，路径与英文版一致。
2. 在文档开头加上语言栏，并更新**所有**已有译文文档的语言栏。
3. 在语言栏下方加上原文标记，写明你翻译时依据的英文提交：
   `<!-- i18n-source: docs/en/design.md @ <commit> -->`

法律和治理类文件（`LICENSE-*`、`CODE_OF_CONDUCT.md`、`SECURITY.md`、`CHANGELOG.md`）不翻译。

### 语言维护者

| 语言 | 标签 | 维护者 |
|---|---|---|
| English | `en-US` | 核心团队 |
| 简体中文 | `zh-CN` | 核心团队 |

想维护一种新语言，请用翻译模板开一个 issue。

## 文档

- `docs/en/` 中的英文文档是权威来源，译文放在 `docs/<标签>/`，路径相同。
- 修改英文文档时，不要求同时更新译文，`cargo xtask i18n-check`（CI 中运行）会把它们标记为过时。
- 用平实、直接的语言写作，参考类内容优先使用表格和列表。

## 贡献的授权

Mansio 采用 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 双许可证。除非你另行明确声明，否则你有意提交并纳入 Mansio 的任何贡献（按 Apache-2.0 许可证的定义），都将按上述方式双重授权，不附加任何其他条款或条件。

## 发布版本

更新工作区版本号和 Cargo.lock，将 CHANGELOG.md 中待发布的内容移到对应的 `## [X.Y.Z]` 标题下，合并到 main。确认本地 main 已同步且工作区干净后，将示例版本号替换成待发布版本。

```sh
version=1.1.0
GITHUB_REF_NAME="v$version" scripts/release.sh check
git tag -a "v$version" -m "Mansio $version"
git push origin "refs/tags/v$version"
```

推送标签后，CI 和两种架构的 macOS 构建全部通过才会自动发布。带有 `-rc.1` 等后缀的版本会标为预发布。日常分支推送不会发布。遇到临时故障，可在原标签上重跑失败的任务。请勿移动已发布的标签。

发布任务使用仓库密钥 MANSIO_UPDATE_KEY，通过 Ed25519 为 Mansio-update.json 签名。私钥保存在仓库外。应用内置 assets/update-public.pem，直接更换公钥会导致旧版无法验证更新。本地验包时设置 GITHUB_REF_NAME 并确保 PATH 中有 OpenSSL 3 或更高版本，运行 scripts/release.sh sign，再运行 cargo test -p mansio signed_distribution -- --ignored。签名脚本默认读取 ~/.config/mansio-release/update.pem。
