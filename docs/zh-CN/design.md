# Mansio 设计概览

[English](../en/design.md) · **简体中文**

<!-- i18n-source: docs/en/design.md @ blob:47d57edaf06e2f536bd2d49aa42f0ada6e1eb4fc -->

> 本文说明 Mansio 的工作方式和这样设计的原因。使用方法见[用户指南](guide.md)。本文译自英文版，内容不一致时以英文版为准。

## 1. 定位

**Mansio 是一个 macOS 桌面 GUI，用来包装终端里的 coding agent。** 底层依旧是原生 CLI（Claude Code、Codex、Antigravity `agy`、pi 等），Mansio 不替代它们，也不修改它们，只解决终端里操作不便的问题：

- 在多个 agent、多个会话之间切换，要记 ID、手敲 `--resume`；
- 把会话回退到某个时间点（对话和代码），要手敲命令或在 TUI 菜单里翻找；
- 历史会话分散在各 agent 自己的目录里，难以统一浏览和搜索；
- 在 TUI 里输入中文或多行文本体验差。

名字取自罗马帝国驿传系统 *cursus publicus* 中的 **mansio**（驿站）：信使在这里歇脚、补给，再从停下的地方继续上路。每个 agent 是一名信使，Mansio 是它们共同落脚的地方。

**非目标**：

- 不做自己的 agent，不直接调用模型 API；
- 不使用 Agent SDK，也不用打印模式（`-p`）进行对话；聊天使用厂商自带的交互式程序；
- 只支持 macOS，不做跨平台。

## 2. 合规原则（硬约束）

Anthropic 和 Google 目前的条款都把线划在**凭证的使用方式**上：原样运行官方 CLI、由它自己登录和发请求，是允许的；把订阅 OAuth 凭证交给第三方程序使用，或者把 CLI 当成模型代理，是禁止的。因此 Mansio：

1. **永不接触凭证。** 不读取、不复制、不保存 `~/.claude` 中的凭证、`~/.codex/auth.json`、`~/.pi/agent/auth.json`、钥匙串条目或任何其他凭证存储，也不代理模型请求。
2. **只启动未修改的官方二进制。** 登录由各 CLI 自己完成。
3. **每个会话都通过 CLI 自己支持的界面运行：** 要么是 PTY 中的终端界面，和用户在终端里操作完全一样；要么在聊天视图中使用 CLI 自带的结构化接口，即使用 JSON 输入输出的交互式 `claude`，以及 Codex 的 app server（`codex app-server`）。Antigravity 的聊天视图则是同一标签页中终端界面的另一种显示方式（§5.7）。Mansio 只与它交换消息，登录和访问模型仍由 CLI 自己完成。
4. **读取会话文件时只解析消息记录。** 其余记录（如元数据、认证相关条目）一律跳过，不缓存、不复制。

参考：

- [Claude Code — Legal and compliance](https://code.claude.com/docs/en/legal-and-compliance)
- [Claude Agent SDK overview](https://code.claude.com/docs/en/agent-sdk/overview)
- [Antigravity FAQ](https://antigravity.google/docs/faq/)：允许以无界面方式运行未修改的 CLI，或通过 ACP 包装它；禁止在第三方软件中使用它的凭证
- Antigravity 条款修订的相关报道（[Chip Dispatch](https://chipdispatch.com/articles/google-rewrites-antigravity-terms-bans-now-stop-at-the-app)，二手来源，需以 Google 原文为准）

## 3. 技术选型

| 层 | 选择 | 说明 |
|---|---|---|
| 语言 | Rust | 团队偏好；全栈单语言 |
| UI | [GPUI](https://github.com/zed-industries/zed) + [gpui-component](https://github.com/longbridge/gpui-component) | Metal 渲染，长列表和大量终端输出下性能好；Zed 是同类应用的成熟先例 |
| 终端 | `alacritty_terminal`（VT 解析）+ GPUI 自绘 | 和 Zed 的思路相同；工作量最大的单点 |
| PTY | `alacritty_terminal::tty` | 使用 `alacritty_terminal` 自带的 PTY 和 I/O 事件循环，不再引入第二个 PTY 库 |
| 会话索引 | 保存在内存中；`serde_json`（宽松解析 JSONL）和 `rusqlite`（只读打开 Antigravity 的数据库） | 窗口处于活动状态时每隔几秒重新扫描 |
| 代码快照 | 影子 Git 仓库，通过 `git` 命令操作 | |
| 本地化 | Project Fluent（`fluent-bundle`、`fluent-langneg`） | 见 [i18n.md](i18n.md) |
| 设置 | `~/Library/Application Support/Mansio` 中的 JSON | |
| 打包 | `scripts/bundle.sh` | 公证需要开发者账号，尚未完成 |

**依赖版本**：GPUI 和 gpui-component 变化很快，两者必须相互匹配。在 `Cargo.lock` 中钉死某个 rev 或版本，升级作为单独的工作处理。

**许可证边界**：GPUI、gpui-component、alacritty_terminal 都是 Apache-2.0，可以放心依赖。**Zed 的应用代码是 GPL/AGPL，opcode 是 AGPL，只能参考思路，绝不复制代码。**

### 被否决的方案

- **Tauri 2 或 Electron 加 Web 前端**：更容易做得好看，同类项目大多也用它；但团队选择了全 Rust 栈和原生性能。
- **SwiftUI 加 Rust（UniFFI）**：原生体验最好，但要维护两门语言和 FFI 边界，在长列表里流式渲染 Markdown 的性能也较差。
- **Agent SDK**：用 Claude 订阅登录走 Agent SDK 违反其条款。
- **用 tmux 做底座**：渲染要经过 control mode，多出一层复杂度。

## 4. 支持的 agent（本机实测，2026-12-21）

| | Claude Code | Codex | Antigravity（`agy`） | pi |
|---|---|---|---|---|
| 版本 | 2.1.352 | codex-cli 0.174.0 | 1.6.1 | 1.10.0 |
| 会话存储 | `~/.claude/projects/<编码后的 cwd>/<id>.jsonl` | `~/.codex/session_index.jsonl`（ID 和标题）+ `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`，较旧的为 `.jsonl.zst` | `~/.gemini/antigravity/conversation_summaries.db`（SQLite，带全文索引）+ `conversations/*.db` | `~/.pi/agent/sessions/<编码后的 cwd>/` |
| 恢复 | `claude -r <id>` | `codex resume <id>` | `agy -r <id>`（`--conversation`） | `pi --session <id>` |
| 分叉 | `claude -r <id> --fork-session` | `codex fork <id>` | 通过 ACP，仅整个会话 | `pi --fork <id>` |
| 自带回退 | `/rewind`（Esc Esc，可以连代码一起回退） | Esc Esc 回溯 | Esc Esc（仅对话）或 `/rewind` | 会话树 |

会话文件是各家的**内部格式**，会随版本变化。每个 agent 用独立的适配器解析。解析失败只会降低体验（不显示时间线），绝不妨碍打开和切换会话。Antigravity 的 SQLite 数据库**以只读方式打开，不持有锁**。

## 5. 架构

```
 app (GPUI): 会话列表 │ 标签、聊天、输入框 │ 侧边面板
   │          │           │            │            │
 agents     acp ──────► claude       term        snapshot
 会话文件   ACP 客户端  面向 claude  PTY 与      影子 Git
 与用量                 程序的 ACP   终端屏幕
                        服务
```

`app` 包含界面和标签状态。其他 crate 不依赖 GPUI，可以单独测试。`i18n` 提供界面文案。

### 5.1 进程模型

PTY 运行在 GUI 进程内。agent 会自己把会话写盘，所以 GUI 退出或崩溃后重新打开，通过 `--resume` 就能接上，只有正在进行的那一轮会中断。会话层和 UI 层分开实现，以后可以改成独立的 daemon（关掉窗口后 agent 继续运行），改动很小。

### 5.2 浏览与切换会话

- 按项目目录（cwd）汇总所有 agent 的会话，显示标题、时间和最后几条消息，支持搜索。
- 搜索也会查找对话内容。输入两个及以上字符、停止输入 0.25 秒后，会在所有会话的提问和回复中（不区分大小写）匹配，会话由新到旧，最多 200 处、每个会话 3 处；结果中每个会话只列一次，并显示每处匹配附近的文字。会话文件逐行读取，只解析原文匹配的行，因此在 750 MB 的本地历史上实测约 0.15 秒搜完。只搜索消息文字，跳过工具输出、附件和文件。Antigravity 的文字读自它自己的搜索表（`conversations_fts`，只读）；它还没有索引的会话，改搜 Mansio 保存的聊天副本。实现位于 `mansio-agents` crate 的 `search` 模块。
- 项目内的会话按最后一条消息的时间排列，这个时间取自记录本身。不能用文件的时间：agent 只是打开会话也会写文件。项目的顺序由 Mansio 自己决定，保存在设置里（`projects.rs`）：新项目放在最上面，之后只有用户拖动才会改变位置，列表不会在指针下移位。空项目会一直保留，直到目录不存在或用户移除它；被移除的项目在其中某个会话有更新的消息时重新出现。
- 双击历史会话：新开一个 PTY 标签页，运行对应的 resume 命令。
- 运行中的会话 PTY 常驻，切换标签页是瞬时的。
- `⌘K` 打开全局会话切换器。

### 5.3 回退

**检查点**：用户发出的每一条 prompt 都是一个检查点。

- **代码回退**：Mansio 在每个检查点自己给工作目录拍快照，对所有 agent 一样有效。
  - 影子仓库放在 `~/Library/Application Support/Mansio/snapshots/<项目哈希>`，通过独立的 `GIT_DIR` 访问，绝不碰用户自己的仓库；
  - 快照遵守项目的 `.gitignore`；
  - 不是 Git 仓库的目录也能用。
- **对话回退**：
  - 终端标签页：使用各 agent 自带的界面（`/rewind`、Esc Esc、`/tree`），同时恢复代码快照；
  - 聊天标签页中的 Claude Code：指针移到用户的某条消息上，会出现"回退到这里"和"从这里分叉"。两者遵循 ACP 的会话游标草案：Mansio 的 Claude Code 服务在第一条之后的每条用户消息前公布一个游标（`cursor_update`，以该消息的记录 ID 命名，这个 ID 由 Mansio 随每条 prompt 提供）。回退（`session/rewind`）以 `--resume=<id> --resume-session-at=<助手记录>` 重新启动 `claude`，这在 stream-json 模式下同样有效；下一条消息从那里继续，成为同一文件中的新分支。分叉（`session/fork`）启动 `claude --resume=<源会话> --resume-session-at=<记录> --fork-session --session-id=<新 ID>`，回复中附带到该位置为止的历史，供新标签页显示。被回退的消息会放回输入框。Claude Code 只在分叉会话的第一条消息时才保存它，在此之前标签页会记住来源，恢复时重新分叉；
  - 聊天标签页中的 Codex：同样的两个操作，通过 app server 自己的 `thread/fork` 和 `thread/revert` 完成。回退后 Codex 会在新文件中继续，新文件的第一条记录（`history_base`）指明历史在哪个旧文件的哪个位置结束。一个会话的多个文件算作一个，时间线和搜索沿着这条链读取；
  - 聊天标签页中的 Antigravity：Mansio 在该标签页的 `agy` 中按两下 Esc，在 agy 显示的列表（"Rewind Conversation (chat only)"）中选中这条消息；内容相同的消息从末尾数起。只有屏幕上是这个列表时才会继续，`/rewind` 的列表还可能改动文件，不会使用。是否成功以 agy 自己的记录为准。分叉是整个会话的副本，agy 只能通过 `agy acp` 创建；Mansio 仅为复制运行它，然后在新标签页中打开副本，再用同样的方式回退；
  - 编辑消息就是先回退，再发送改过的文字。第一条消息之前没有可以回去的位置：回退或编辑它会开始一个新会话，旧会话保留；
  - 消息下方的时间来自 agent 的记录：Claude Code 记录中的时间戳、Codex 每一轮的开始时间，以及 agy 数据库中的步骤；
  - 从不修改会话文件。
- **快照的触发**：从 Mansio 的输入框发送提示，或在终端中按回车（§8）。

### 5.4 状态检测

聊天会报告一轮何时开始、何时结束，以及 agent 何时提问。对于终端标签，Mansio 观察终端的活动：持续产生输出的会话是工作中；工作至少五秒后安静下来的是已完成；终端响铃表示需要关注。输出内容从不解析。状态用于标记、等待列表、Dock 图标上的数字和通知。

### 5.5 输入框

终端下方的多行编辑器，通过 bracketed paste 写入 PTY，避开 TUI 里的输入法问题。

### 5.6 快捷操作

每个 agent 常用的斜杠命令和按键序列显示为输入框上方的按钮。用户可以在 `quick-actions.json` 中添加自己的按钮。

### 5.7 聊天视图

会话可以显示为对话，而不是终端：消息、可折叠的思考过程、带输出和 diff 的工具调用卡片、计划、以按钮呈现的权限请求，以及模型、思考强度和模式选择器。聊天视图使用 [Agent Client Protocol](https://agentclientprotocol.com)（ACP，`mansio-acp` crate）。目前支持的三个 agent 都不是直接通过它连接的，协议背后是 Mansio 为每个 agent 编写的一部分。Mansio 不向 agent 提供自己的文件系统或终端能力，agent 使用它自带的工具。“对话 / CLI”（⌘⇧M）在聊天与 agent 的命令行界面之间切换标签页。

**Antigravity。** 每个标签页只有一个 `agy`，即在终端中运行的官方程序，与用户自己运行时一样。聊天视图只是它的另一种显示方式，所以切换不会中断任何事：后台命令、子 agent 和正在进行的一轮都会继续。`mansio-agy` crate 在 Mansio 进程内连接二者：

- 说了什么、做了什么，读自 agy 为每个对话保存的记录（`~/.gemini/antigravity-cli/brain/<id>/.system_generated/logs/transcript_full.jsonl`），随写随读。
- agy 正在做什么（空闲、工作中、后台任务数、模型、模式、上下文用量），来自 agy 自己的 `title` 设置：agy 会运行指定的命令，并以 JSON 传入自己的状态。Mansio 通过 `--settings` 仅为这个进程把自身设为该命令（`mansio --agy-state`），不改动用户的配置文件。状态中只有聊天需要的部分会写入一个仅用户本人可读的文件，标签页关闭时删除；账号地址属于被丢弃的部分。
- 消息粘贴到 agy 的输入框中，确认完整到达后才按回车。用户正在那里写的内容，在切换到聊天时移到聊天的输入框；如果其间聊天发出了消息，则会放回原处。权限询问、选项和计划从屏幕读取，显示为卡片，并用 agy 在屏幕上标明的按键作答。如果屏幕上是 Mansio 不认识的内容，它不会按任何键，而是提供查看命令行界面的按钮。
- 模型通过 agy 的 `/model` 选择，这同时会成为 agy 新对话的默认模型。模式用 Shift+Tab 切换。重新打开标签页时，二者和思考强度会再次传给 agy。

从 1.6.2 起，agy 在收到第一条消息时才给新对话编号。在那之前，聊天使用 Mansio 自己的临时编号，这个编号不会保存。

解析器把 agy 的屏幕当作文本读取，已用 agy 1.6.1 和 1.6.2 验证。以后的版本可能有所不同，那时聊天会说明哪件事没有做成，而命令行界面始终可用。

agent 重放完会话历史之前，Mansio 先显示上次保存的副本：即 agent 发来的更新，保存在 `~/Library/Application Support/Mansio/chats/<会话>.jsonl`（仅用户本人可读，30 天未使用即删除）。副本只含对话更新，不含任何登录信息。这期间输入的消息会在会话打开后发出。启动时恢复的标签页在后台启动，选中时已经就绪。

**Claude Code** 没有 ACP 服务，但有 Claude 桌面版使用的结构化模式：未经修改的官方 `claude`，以交互方式运行（从不使用 `-p`），参数为 `--input-format stream-json --output-format stream-json --verbose --permission-prompt-tool=stdio`。消息、流式文本和权限询问都以 JSON 行的形式经由它的标准输入输出传递。Mansio 以自身作为中间层（`mansio --claude-acp`，即 `mansio-claude` crate）：向聊天视图提供 ACP 服务，并在会话目录中为每个会话启动一个 `claude`，把消息和工具调用转换为会话更新，把权限询问转换为 ACP 权限请求。模型列表和各模型的思考强度来自 `claude` 自己，菜单只显示每个系列的最新型号，其余放在“更多模型”中。新会话使用 Mansio 设置中选定的模型和思考强度（初始为最新的 Opus、中等强度），以前的会话沿用其中最后一次回复所用的模型；两者都只对当前会话生效（`--model`、`--effort`、`apply_flag_settings`），不改动用户的配置文件；模式即它的权限模式（`--allow-dangerously-skip-permissions` 只是让“跳过权限确认”可供选择，会话仍以用户的默认模式启动），上下文详情显示它自己的分项统计（`get_context_usage`），包括为自动压缩预留的部分。`claude --resume` 不会回放对话，所以历史从 `~/.claude/projects/` 下的会话文件读取，沿最后一条分支展开，只读取消息记录。`claude` 自行登录，凭据和模型请求都不经过 Mansio。

**Codex** 有自己的 app server（`codex app-server`），也就是它的编辑器扩展所用的结构化接口：通过标准输入输出传递 JSON 消息。Mansio 以同样的方式充当中间层（`mansio --codex-acp`，即 `mansio-codex` crate），每个打开的会话对应一个 `codex`，因为 `codex` 会在对话打开期间将其锁定。需要批准的命令和文件修改转换为 ACP 权限请求。权限模式即 `codex` 自己 `/permissions` 中的三种，如果 `config.toml` 中有用户自己的设置，则再加上这一种；重新打开的标签页从不保留“完全访问”。`codex` 自行登录，凭据和模型请求都不经过 Mansio。

对于 Claude Code 和 Codex，聊天和命令行界面是两个程序。切换时会关闭其中一个，再用另一个打开同一会话，所以在一轮对话或后台任务运行期间不允许切换。

**agent 工作时发送的消息。** 一轮进行中发送的消息会在输入框上方等待，这一轮结束后发出。“立即发送”（或 ⌘↩）会马上交给 agent，用的是各程序自己的方式：Claude Code 的消息优先级 `now`、Codex 的 `turn/steer`，以及 agy 中发送排队消息的按键。agent 会在同一轮中处理它。没有这种方式的 agent 会先被停下。

**额度用完时。** 各程序以自己的方式说明：Claude Code 发送 `rate_limit_event`，Codex 返回错误 `usageLimitExceeded`，agy 在屏幕上显示提示。聊天随后显示要等到什么时候，并提供一个开关。开关打开时（初始状态由“通用”中的设置决定），Mansio 等到额度重置，向该 agent 自己的程序确认额度确实已恢复（§5.11），再发送一条简短的消息请它继续。如果额度仍然是用完的，就等下一次重置，最多五次。等待状态随标签页保存。Mansio 关闭或 Mac 睡眠期间不会发生任何事，之后会补上，除非已超过一天。这里只是等待：不会绕过额度、切换账号或模型，也不会购买任何东西。

所有聊天共用一种模型与思考强度菜单：显示最常用的模型，其余放在“更多模型”中。Claude Code 显示每个系列的最新型号，Antigravity 显示 Gemini Neon、Carbon 和 Helium。

**文件与图片。** 在输入框中输入 `@` 会列出项目的文件和文件夹（Git 视角下的列表，与"文件"页相同），选中的项以 `@路径` 写入文本。拖到聊天上或用附件按钮选择的文件也以同样方式引用，图片（粘贴、拖入或选择）则作为附件。消息以 ACP 内容块发送给 agent：文本；所提到的每个文件作为嵌入的 `resource`，附带文件文本（最多 256 KB，且 agent 声明了 `embeddedContext`；否则使用 `resource_link`）；以及图片。Antigravity 直接接收这些内容块。对于 Claude Code，不含图片的消息以纯文本发送，由 `claude` 像在终端中一样自行读取 `@` 引用；含图片的消息必须是内容块列表，而 `claude` 在这种情况下不展开引用，因此服务端把每个嵌入文件作为文本块（`<file path="…">`）加入，历史回放和会话标题会略去这些块。

### 5.8 扩展面板

侧边面板的「扩展」页显示当前标签页的 agent 在其工作目录下会加载的内容：MCP 服务器、技能（读取 `SKILL.md` 的 frontmatter）、插件和说明文件，并标出项目、全局、插件或内置范围。来源：Claude Code 读取 `~/.claude/skills`、已启用的插件、`.mcp.json`，以及 `~/.claude.json` 中仅限 `mcpServers` 的表；Codex 读取 `~/.codex/config.toml` 和 `~/.codex/skills`；Antigravity 读取 `~/.gemini/config` 以及从项目目录向上到仓库根的 `.agents/` 目录；pi 读取 `~/.pi/agent`。MCP 条目只保留名称、传输方式、程序或 URL、启用状态；环境变量、请求头和看起来像选项的参数一律跳过，URL 去掉查询串和用户信息。

### 5.9 侧边面板与上下文详情

侧边面板有九页：概览、时间线、改动、任务、文件、终端、浏览器、侧边对话、扩展。「概览」汇总其他页面已有的信息（分支、未提交的行数、MCP 服务器）、项目的说明文件和 Claude Code 的记忆索引，以及 agent 在聊天中创建的文件，即没有旧文本、已完成且文件仍存在的编辑。它的按钮只把提示放进输入框；发布时会要求 agent 先检查有无私密内容，并等待用户决定仓库名和可见性。「改动」比较用户自己仓库的工作区与最近一次提交，包括未跟踪文件；Git 以 `GIT_OPTIONAL_LOCKS=0` 运行，不向仓库写入任何内容。「文件」列出 Git 能看到的文件（已跟踪和未跟踪，不含被忽略的），不在仓库中时遍历目录，并以只读方式预览文本文件。「终端」是在标签页目录启动的登录 shell。「任务」显示 agent 的计划（agy 通过 `update_steps` 工具报告）和当前这一轮的工具调用。

**后台任务。** 「任务」页还会列出 agent 留在后台运行的内容。Claude Code 在消息流中报告后台命令和子 agent，Mansio 向它请求输出或要求停止。对于 Codex，则是在本轮不再等待之后仍在运行的命令。Mansio 的两个服务把它们作为 ACP 的扩展传给聊天视图。对于 agy，则来自它的记录和它报告的后台任务数。输出读自 agy 写下的文件。agy 只能在它自己的页面中停止任务，所以“停止”会转到命令行界面。

**侧边对话。** Claude Code 有专门的请求用来在对话之外提问。对于 Codex 和 agy，Mansio 会分叉对话并向副本提问：Codex 的副本不保存，agy 的副本以不做改动的计划模式运行。agy 会保存副本，所以 Mansio 记住它属于哪个对话，不在列表中显示，并随原对话一起删除。

**浏览器。** `web_view.rs` 把 macOS 自带 WebKit 的 `WKWebView` 放在 GPUI 自己的绘制层之下，因此菜单和对话框照常覆盖在网页上。这只让应用增加约 0.3 MB，而内置一个浏览器引擎要大得多。网站数据保存在 WebKit 为 Mansio 的 bundle identifier 建立的存储中。起始页列出的服务是工作目录位于项目内、正在监听端口的进程（`lsof`）。网页不能打开其他应用，也不能下载文件。

聊天输入框的上下文圆环会展开上下文窗口的构成。Claude Code 自己按类别统计，并列出 MCP 工具、记忆文件和技能及其大小（`get_context_usage`）；Mansio 只传递名称、来源和大小。Codex 和 agy 只报告总量，所以它们的构成按说明文件和技能清单的大小估算，并如实标明。同一张卡片上还有压缩按钮；对于 agy，还有根据它的记录统计的上一轮和本会话 token。

agy 的自动压缩阈值由服务器按模型决定（Gemini Neon 实测为 512K，窗口为 1,048,576 token，即 1M）。用户可在设置中另选阈值，Mansio 通过 agy 官方的 `AGY_CLI_AUTO_COMPACT_OVERRIDE` 环境变量在启动 agy 时传入，不修改 agy 自己的配置文件。设了阈值时，圆环与百分比按阈值计算，与 agy 自己的 `/context` 一致。Claude Code 的阈值通过 `CLAUDE_CODE_AUTO_COMPACT_WINDOW` 传入，它会按该大小的上下文工作，并在略低于该值时压缩。两者都只在启动时读取，所以在上下文卡片中更改后，agent 会用同一个对话重新启动。

### 5.10 用量统计

token 数读自各 agent 自己写下的记录，从不查询它们的服务器：Claude Code assistant 记录中的 `usage`（每个内容块一条记录，所以按消息 ID 和请求 ID 只计一次，并且跨文件去重，因为分叉会复制历史；包括子 agent 的文件）、Codex 每次回复的用量记录，旧文件则取累计值之差（分叉时从源会话复制来的记录不计）、pi assistant 消息中的 `usage`，以及 Antigravity 在 `brain/<id>/.system_generated/logs/transcript_full.jsonl` 中的 `PLANNER_RESPONSE` 行（查找位置参考了 CC Switch，MIT）。输入不含缓存读取和写入，二者各占一列；每次模型回复算一次请求。读到的数据保存在 Mansio 数据目录的 SQLite 文件 `usage.db` 中：每次请求的时间、模型、项目文件夹、token 数、耗时，以及是否失败。只有大小或修改时间变化的文件才会重新读取，agent 删除会话后数字仍会保留。Mansio 运行期间每半小时读取一次新记录，以免漏掉存在时间较短的文件。在 840 MB 的本地历史上实测，首次读取约 2.2 秒，之后约 0.6 秒。

agent 并不直接记录速度，因此由记录中的时间推算。Claude Code：从回复所针对的消息到回复的最后一条记录，并根据第一段思考的时长得知何时开始输出。Codex：从本轮开始或上一个结果算起，以第一个条目的开始时间为首字时间。Antigravity：对话数据库中每一步的开始和结束时间。没有可用时间的请求不计入平均值。成功率统计 Claude Code、Antigravity 和 pi 记录下的错误；Codex 不记录错误，所以没有成功率。

页面（⌘⇧U，或侧栏的图表按钮）可按 agent 以及当天、近 24 小时、7、30、90 天或全部筛选，显示四项汇总（点击可切换图表，使用 gpui-kit 的图表组件；前两个范围按小时，其余按天）、可按任意列排序的模型、项目、每日明细表，以及 53 周热力图。费用按各厂商的 API 标价估算，价格及其来源页面记录在 `crates/agents/src/pricing.rs` 中；计算时区分一小时缓存写入、快速模式和长提示的较高价格。表中没有的模型不计费用，除非用户在 `prices.json` 中给出价格。

### 5.11 额度

`crates/agents/src/limits.rs` 向各 agent 自己的程序查询账号额度，用的是该程序本身提供的方式：`claude` 结构化模式中的 `get_usage`（不保存会话，关闭 MCP 服务器和钩子）、`codex app-server` 的 `account/rateLimits/read`，以及 `agy --no-server usage --json`。三者都不向模型发送消息。登录由各程序自己完成；按第 2 节的要求，Mansio 不读取任何 token，也不访问厂商的地址。pi 没有自己的额度。

各种回答统一成一种形式：共用额度的模型为一组，每组有若干时间窗口，各带已用百分比和重置时间。套餐各不相同，所以窗口长度取自回答本身。侧边栏显示每组中对所有模型都有效的、最短的两个窗口，卡片则显示全部。查询时机为：启动时；窗口处于活动状态时每 15 分钟；一轮结束或回到窗口且数据超过 5 分钟时；以及手动刷新。用户隐藏的 agent 不会被自动查询。后来的查询失败时，仍保留先前的数字，并标明读取时间。

在 agy 终端主动打开额度页时，即使侧边栏隐藏了该分组，也会重新查询。终端视图在回车后识别已打开的页面，保留原终端进程，单独显示新结果。查询前清空旧值，忽略过期请求迟到的结果。

### 5.12 定时任务

任务就是 Mansio 到时间后在新对话中发送的一条消息，走的是与用户手动输入完全相同的聊天视图，没有另外一套运行 agent 的方式。`schedule.rs` 包含任务和时间规则，不涉及界面；`scheduled.rs` 启动并跟踪运行；`tasks_view.rs` 是页面。任务和最近 30 次运行保存在 `scheduled.json` 中；无法读取的文件会在旁边保留为 `scheduled.json.bad`。

- **时间。** 使用本地时间。Mansio 每五秒查看一次，每次最多启动一个任务，并在自身启动或 Mac 唤醒后先等 20 秒。七天内错过的时间只补做最近的一次，并记录另外错过了几次。这与 Claude 桌面应用的定时任务规则一致。不在系统中安装任何内容，所以 Mansio 关闭时什么也不会运行。
- **运行。** 每次运行在后台打开一个标签页。agent 的一轮结束且没有后台任务时，运行结束。等待额度重置的运行（§5.7）在重启后继续，其他运行随 Mansio 退出而结束。如果上一次还在进行，或者文件夹、agent 不存在，则跳过这次并记录原因。
- **权限。** 每个任务有自己的权限模式。agent 从不询问的模式不提供，因为可能没有人在看。可选项取自上一次与该 agent 的聊天，因为只有运行中的 agent 才会给出这些信息。
- **睡眠。** 有定时任务时，Mansio 会请求 macOS 不要降低它的运行频率（`NSProcessInfo` 的 activity）。只有用户打开开关后，才会阻止 Mac 在闲置时睡眠。

## 6. 仓库结构

```
crates/
├── app/        应用本身：GPUI 界面
├── agents/     agent 定义；只读的会话、用量与扩展信息
├── acp/        Agent Client Protocol 客户端
├── agy/        把运行中的 `agy` 显示为聊天
├── claude/     面向 `claude` 程序的 ACP 服务
├── codex/      面向 `codex app-server` 的 ACP 服务
├── term/       PTY 与终端屏幕（alacritty_terminal）
├── snapshot/   影子 Git 仓库中的检查点
└── i18n/       Fluent 文案与语言选择
xtask/          仓库检查：翻译与许可证
locales/        界面文案，每种语言一个目录
scripts/        打包、图标、演示数据
docs/en, docs/zh-CN
```

## 7. 界面

- 三栏：左边是按项目分组的会话列表，中间是终端标签页和原生输入框，右边是可折叠的时间线。
- 快捷键：`⌘K` 切换会话，`⌘T` 新建会话，`⌘/` 查看其余快捷键。
- 主题可选浅色、深色或跟随系统。界面的颜色和五级字号都定义在 `theme.rs`，各视图不写字面值。用户设置的文字大小会同时缩放这五级字号；高度取决于文字的行使用 `theme::scaled`。
- 首次启动绝不在用户主目录里启动 agent：选中 agent 后会打开对话框，要求选择项目。终端标签的 shell 找不到的 agent 会链接到官方安装说明；Mansio 自己不安装任何东西。
- **从第一天起就做本地化。** 界面提供英语、简体中文、繁体中文和日语，任何面向用户的文案都不硬编码，运行时可以切换语言。详见 [i18n.md](i18n.md)。

## 8. 实现说明


- **agent 配置。** 有历史记录的 agent 在代码中定义（`crates/agents`）。会开启新会话的命令（`/clear`、`/new`）不作为快捷操作提供，因为标签会因此丢失对会话的跟踪。
- **Git。** 改动页只读用户的仓库，从不写入（`GIT_OPTIONAL_LOCKS=0`）：当前分支、最近一次提交的标题，以及与 HEAD 不同的文件。提交交给 agent 来做：“让 agent 提交”和“让 agent 审查”会把一段提示词放进输入框，由用户确认后发送。
- **程序与数据目录。** `locate.rs` 查找每个 agent 的程序：先用用户选择的，其次是交互式登录 shell 找到的，最后是各安装程序常用的文件夹。`mansio-agents` 的 `dirs` 模块以同样方式处理数据目录，并把用户选择的目录通过 agent 自己的变量传给它（`CLAUDE_CONFIG_DIR`、`CODEX_HOME`、`PI_CODING_AGENT_DIR`）。代码中没有写入任何特定电脑的路径。
- **删除。** Codex 和 agy 有删除对话并清理数据库的命令，Mansio 先运行这些命令，再移除它们留下的内容。Claude Code 和 pi 没有这样的命令，所以 Mansio 移除带有该对话 ID 的文件，以及 Claude Code 历史文件中属于它的提示。对话文件本身最后删除，这样中途失败的删除可以重做。路径由 ID 拼成，所以 ID 必须是 UUID。正在别处运行的对话不会动。
- **清理。** `crates/agents/src/clean.rs` 只查看 agent 自行创建文件夹的那些位置，所以不可能找到用户自己选的文件夹。一个文件夹只有在没有对话使用、一天内没有变化，并且只含空文件夹和已知无用的文件时，才可以删除。删除前会再检查一次，只移除这些内容，不跟随链接。含有其他文件的文件夹会显示，但不能删除。用户启动过会话的每个文件夹都记在设置里并排除在外，打开着的标签所在的文件夹也一样。
- **macOS 权限。** macOS 把 agent 的行为算在 Mansio 名下，所以一次授权对所有 agent 有效。Mansio 只申请 agent 可能用到的权限：受保护的文件夹逐个申请，从不申请完全磁盘访问，因为那会把一切都开放给每个 agent。检查文件夹的方式是列出其内容，但只在用户点过“申请”之后进行，因为访问本身就会促使 macOS 询问。本地网络既没有申请接口也没有查询接口，所以 Mansio 让一个 UDP 套接字连接随机的链路本地地址：这不会发送任何数据，但会促使 macOS 询问（见 Apple 的 TN3179）。权限与代码签名绑定：ad hoc 签名的构建每次更新都会失去权限，权限页会对此给出提示。
- **PR。** `pull_request.rs` 在显示改动页时运行用户自己的 `gh pr view`，每分钟最多一次，且只针对有远程的仓库。`gh` 使用它自己的登录，Mansio 从不读取。没有 `gh`、未登录或没有网络时不显示任何内容。创建 PR 和修复检查都是交给 agent 的提示词。
- **分屏。** `Workspace::split` 保存两个标签的 ID，其中一个始终是当前标签，因此侧边面板、快捷键和输入框仍旧跟随当前标签。已在屏幕上的标签只会获得焦点；其他标签会替换当前面板。两个面板里的标签在通知逻辑中都算“已看到”。
- **其他 agent。** `tools.rs` 列出终端标签的 shell 能找到的已知 CLI，以及用户在 `agents.json` 里添加的命令，它们作为程序在终端标签中运行。这类标签不会在启动时重新打开：Mansio 无法恢复它们，也不会擅自重跑任意命令。
- **改动审阅。** 差异来自与检查点相同的影子仓库，用 gpui-kit 的 diff 查看器显示。行批注用的是查看器的注释功能：在悬停的行或选中的行旁点 +，下方出现输入框，回车保存，Esc 取消；正在输入时，审阅页的方向键和 Esc 不会抢走按键。“发送给 agent”把每条批注连同 `路径:行号`、相关代码和内容写成一条消息，放进当前标签页的输入框，而不是直接发出。语法颜色（diff 和代码块中）来自 syntect 及 bat 的语法集合，经由 gpui-kit 的 `syntect` 功能开启，并跟随主题。与当前工作目录比较时只写入树对象，不记录检查点。
- **Antigravity 的运行状态**：在别处运行的会话从它的数据库读取；Mansio 自己的标签页由 agy 直接告知（§5.7）。
- **检查点触发。**聊天消息会等检查点完成后再发出，最多等五秒，这样 agent 不会抢先改动文件。在终端标签中，从输入框发送提示或在终端中按回车时记录检查点。若与上一个检查点相比没有变化，则不记录。
- **对话回退。** 终端标签页使用各 agent 自带的界面（`/rewind`、Esc Esc、`/tree`）；聊天可以在任意消息处回退和分叉（§5.3）。截断会话文件仍不在范围内。
- **Antigravity 的提示记录。** 提示读自 Antigravity 的搜索索引，只覆盖部分对话。较新的对话以 protocol buffers 存储，Mansio 不解析。

## 9. 已知风险

| 风险 | 应对 |
|---|---|
| GPUI 和 gpui-component 的 API 不稳定 | 钉死版本；UI 代码与 core 分离 |
| 在 GPUI 里实现终端渲染工作量大 | M1 优先验证；参考 Zed 的思路（绝不复制代码） |
| 中文输入法（组字、候选框位置、回车冲突） | M1 验证；原生输入框兜底 |
| 各 agent 的会话格式随版本变化 | 适配器隔离、宽松解析、平稳降级 |
| 各 agent 的条款变化 | 坚持第 2 节的原则，并定期复查 |
| 译文落后于英文原文 | 原文提交标记加 CI 过时报告（见 [i18n.md §3.3](i18n.md#33-保持译文同步)） |

## 10. 同类项目

| 项目 | 技术栈 | 与 Mansio 的关系 |
|---|---|---|
| [Clave](https://github.com/codika-io/clave) | Electron + xterm.js，MIT | agent 覆盖面最接近（Claude、Codex、agy、pi），但没有时间线和回退 |
| [opcode](https://github.com/getAsterisk/opcode) | Tauri 2 + React，AGPL | 时间线和检查点的交互可以参考；只支持 Claude Code |
| [agent-session-manager-desktop](https://github.com/izll/agent-session-manager-desktop) | Wails + Svelte + tmux，MIT | 全局历史搜索、按 hunk 撤销 |
| cmux | Swift + Ghostty，GPL | 提示哪个 agent 需要你处理 |
| [CC Switch](https://github.com/farion1231/cc-switch) | Tauri + React，MIT | 从会话日志统计用量，包括速度和首字时间；Antigravity 的 token 记录位置 |

## 11. 许可证

`MIT OR Apache-2.0` 双授权，与 Rust 生态和 Mansio 的依赖保持一致。
