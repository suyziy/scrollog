# 回卷 · Scrollog

本地优先的 AI 编程 Agent 记忆归档与检索桌面应用。它把本机各个 Agent（DeepSeek Harness、Codex CLI、Claude Code、OpenCode、MiniMax Code 等 15 类）的会话**只读**采集到同一个 SQLite 库，提供跨来源的全文检索、可选语义检索与 MCP 接口。

读取哪些 Agent 由用户在首次启动的引导或「连接」页中勾选，未勾选的不会被读取；不同 Agent 可在「连接」页一键接入 MCP，读取同一份归档，实现记忆互通。本工具**不会写入任何 Agent 的原生会话**（MCP 一键连接只写入各 Agent 自己的 MCP 配置）。

中文名「回卷」取“回”索、“卷”宗之意；英文名 Scrollog = scroll + log（回卷日志，也呼应终端的 scrollback）。

## 特性

- 技术栈：Rust 核心库 + CLI + MCP，Tauri 2 桌面壳（系统 WebView2），单一 exe
- 数据全部留在本机：`~/.scrollog/memory.db` 与 `~/.scrollog/config.json`（均可用环境变量覆盖）
- 只读采集多种 AI 编程 Agent 的本地会话，不修改原始会话数据
- 关键词检索（SQLite FTS5）、可选语义检索、混合检索（RRF）
- 提供桌面应用、CLI 与 MCP stdio 服务
- 首次启动选择读取范围；可随时在「连接」页开关来源或一键接入 MCP
- Windows 11 上启用 DWM Mica 窗口材质（标题栏 / 侧栏 / 状态栏透出桌面模糊底色），DWM 不可用时自动回退纯色

## 界面

终端骨架 + Apple 材质层：保留等宽字体与高信息密度，标题栏、侧栏、浮层改用分层材质与发丝线边框，圆角 8–16px；玻璃（`backdrop-filter`）只用在功能层——托盘小窗、下拉筛选、帮助、引导与 Toast，以及阅读器吸顶栏与滚动顶边条（bar over scrolling content 的 scroll edge effect）；正文内容层保持不透明。Windows 11 上窗口另启用 DWM Mica：标题栏、侧栏、状态栏透出桌面模糊底色，正文仍为实色；行选中为胶囊式高亮，滚动顶部有渐变淡出；尊重系统的减少动效与减少透明度设置。深色 / 浅色双主题：自定义无边框标题栏、来源页、搜索页（含分栏预览）、阅读器（回合目录与命中定位）、设置页与连接页。支持系统托盘常驻、托盘小窗、关闭到托盘、开机自启、定时增量同步与快捷键操作。

快捷键概览：`1` / `2` / `3` / `4` 切换来源 / 搜索 / 设置 / 连接，`/` 聚焦搜索，`↑` / `↓` 或 `j` / `k` 移动结果选中，`⏎` 打开选中会话，`n` / `p` 在阅读器内跳到下 / 上一条命中，`?` 打开快捷键表，`t` 开关托盘浮层，`d` 切换深浅主题，`Esc` 关闭浮层或返回。

## 支持的来源

| 标识 | 名称 | 默认数据位置（示例） |
| --- | --- | --- |
| `dsh` | DeepSeek Harness | `~/.dsh/sessions` |
| `codex` | Codex CLI | `~/.codex`（`sessions` / `archived_sessions` + `state_*.sqlite` 标题） |
| `claude-code` | Claude Code | `~/.claude/projects`（支持 `CLAUDE_CONFIG_DIR`） |
| `opencode` | OpenCode | `~/.local/share/opencode/opencode.db` |
| `minimax` | MiniMax Code | `~/.minimax/v2/sessions/**/messages.jsonl`（同目录 `manifest.json`） |
| `pi` | Pi | `~/.pi/agent/sessions` |
| `omp` | OMP | 自动探测 |
| `zcode` | ZCode | `~/.zcode/cli/db/db.sqlite` |
| `gemini` | Gemini CLI | `~/.gemini/tmp` 等 |
| `qwen` | Qwen Code | 自动探测 |
| `cline` | Cline | VS Code 系 `globalStorage` |
| `roo` | Roo Code | VS Code 系 `globalStorage` |
| `kilo` | Kilo Code | VS Code 系 `globalStorage` |
| `aider` | Aider | `~/.aider.chat.history.md` |
| `cursor` | Cursor（实验性） | `%APPDATA%/Cursor/User/globalStorage/state.vscdb` |

## 采集规则

- 只读原始文件与数据库，不修改任何来源数据。
- 归档 `user` / `assistant` / `summary` 文本；丢弃工具调用、工具结果、推理内容、宿主脚手架以及 Codex 的 subagent `agent_message`。MiniMax Code 只取 `message.role` 为 `user` / `assistant` 的 text 块与 `compactionSummary`，忽略 `toolResult` / `custom` 等记录；用户消息剥离 `PTC is enabled for this turn.` 段与 `<system-reminder>` / `<session-reference>` 块；0 字节 `messages.jsonl` 不进入候选；损坏行容错跳过。
- 无有效消息的会话跳过；同一 Codex session id 对应多个 rollout 文件时排除并记一条提示。
- 增量同步：以 `(size, mtime)` 文件指纹判断是否需要重读；解析器语义变化通过 `PARSER_VERSION` 自动触发全量重解析。
- 已删除的原始会话在库中标记为 `missing`，不再出现在默认搜索中。

## 桌面应用

- 托盘常驻；启动约 1.2 秒后自动同步一次，之后按设定间隔（默认 30 分钟，可设 15 / 30 / 60 / 120 分钟或关闭）定时增量同步；支持手动「立即同步」与按来源单独同步。不做实时文件监听。
- 读取范围：首次启动且 `config.json` 无 `selectedSources` 时弹出「选择要读取的 Agent」引导（列出本机探测到的来源，默认全未勾选）；确认前不同步、不读取任何来源。之后可在「连接」页随时开关读取范围：开启立即拉取该来源；关闭时行内二次确认，确认后停止读取并删除该 Agent 已归档的会话（只删归档库，原生会话文件不受影响）。
- 单实例：重复启动会唤起已有进程的主窗口。
- 关闭到托盘（默认开启）：点击最小化或关闭按钮时隐藏窗口并保留 WebView2，仅保留托盘图标；再次点击托盘或重复启动直接显示已加载的界面，无需重建窗口。代价是托盘常驻内存高于销毁模式。关闭该选项后关闭窗口即退出。
- 窗口重绘：启用 Mica 时窗口与 WebView2 背景保持透明由 DWM 绘制材质，回退纯色时使用主题色（深色 `#0E1013` / 浅色 `#F5F5F7`）；最小化恢复、关闭到托盘后重开都沿用同一套背景，托盘重开直接显示已加载的界面、不再重建 WebView。
- 快速打开代价（实测）：隐藏状态下保留 6 个 WebView2 子进程，工作集合计约 360 MB，`scrollog.exe` 约 31 MB；托盘打开走 `build_main_window`，实测命令 16–69 ms，页面与 DOM 保持原样、不重新加载。
- 托盘菜单：打开主窗口 / 立即同步 / 退出；左键单击托盘图标打开主窗口。托盘小窗浮层显示同步摘要、最近会话与快速搜索。
- 开机自启：写入当前用户的启动项 `ScrollogAgentMemory`。
- 界面：终端骨架 + Apple 材质层，自定义无边框标题栏，深浅双主题（跟随系统 / 浅色 / 深色）；圆角、发丝线、浮层玻璃与动效曲线统一由 `ui/style.css` 顶部的设计 token 控制。
- 来源页：显示同步读数、来源统计、最近归档与可展开的来源表；来源行可展开抽屉查看完整路径、会话与消息数、最近会话等。
- 搜索页：关键词 / 语义 / 混合模式，支持来源、项目、时间筛选；宽窗口提供右侧预览面板。
- 阅读器：以 `user` 消息为回合锚点，右侧 TURN 目录；从搜索打开会话时自动高亮并定位命中；支持导出 Markdown、复制全文、在资源管理器中定位原始文件。
- 连接页（快捷键 `4`）：管理「读取范围」以及各 Agent 的 MCP 一键连接 / 断开。

## 数据与配置

| 路径 | 说明 |
| --- | --- |
| `~/.scrollog/memory.db` | 归档库（SQLite + FTS5）；`SCROLLOG_DB` 可覆盖 |
| `~/.scrollog/config.json` | 配置（camelCase JSON，语义 API Key 只存本机；`selectedSources` 记录选中的读取来源，缺省表示尚未选择、空数组表示明确不读任何来源）；`SCROLLOG_CONFIG` 可覆盖 |
| `%LOCALAPPDATA%\com.scrollog.memory\EBWebView` | WebView2 用户数据目录（由 Tauri identifier 生成） |
| `SCROLLOG_HOME` 环境变量 | 覆盖 home 目录（隔离测试 / 便携运行）；未设置时使用系统用户目录 |

## 搜索

- **关键词**（始终可用）：SQLite FTS5 trigram（长度 ≥3 的 token 走 `MATCH` + bm25 排序），短 token 与中文走 `LIKE` 兜底，合并标题匹配，Rust 侧统一打分并生成 `<mark>` 高亮；支持来源多选、项目、时间范围筛选。
- **语义**（可选开关）：OpenAI 兼容 `/v1/embeddings` 或 Ollama `/api/embed`；消息按 800 字符 / 120 重叠分块、批量 16；向量以 float16 BLOB 存储，暴力余弦相似度排序；由 `embed-worker` 子进程在后台生成，空闲 60 秒自动退出。
- **混合**：关键词与语义结果使用 RRF（k=60）融合；语义不可用时自动回退关键词并提示原因。
- **说明**：未内置本地 ONNX 小模型；启用语义检索需要外部嵌入服务（OpenAI 兼容 API 或本机 Ollama）。

## CLI

```powershell
scrollog sync [--force] [--source dsh] [--json]   # 同步选中的来源（--force 忽略指纹全量重解析）
scrollog scan [--source dsh] [--json]             # 仅探测来源，不写库
scrollog search 关键词 [--mode keyword|semantic|hybrid] [--source dsh] [--project ...] [--limit 30] [--json]
scrollog recent [--limit 20] [--json]
scrollog show <id> [--json|--md]                  # 也可用 --source + --source-id
scrollog stats [--json]
scrollog index [--force] [--json]                 # 建立 / 补全 / 重建向量索引
scrollog embed-worker [--idle-seconds 60]
scrollog config-show                              # 显示配置（密钥被隐藏）
scrollog set-semantic --enable --provider ollama --model nomic-embed-text ...
scrollog mcp-stdio                                # MCP stdio 服务器
```

全局参数 `--db <path>` 可指定数据库；所有命令默认使用 `~/.scrollog/memory.db`。不带子命令直接运行 `scrollog.exe` 会启动桌面应用。`sync` 只同步用户在桌面端选中的来源（未完成首次选择时会报错提示）；`stats` 按选中来源过滤（未选择时总数为 0）。`scan` 只探测本机来源、不写库，不受读取范围限制；搜索与阅读查询的是归档库（取消勾选某个来源时其已归档会话会被清除）。

## MCP 接入

- **一键连接（推荐）**：桌面应用「连接」页（快捷键 `4`）的 `MCP CONNECT · 一键连接` 列出本机探测到或已连接的 Agent；点击 `[ 一键连接 ]` 即写入 `scrollog.exe --db <归档库> mcp-stdio`，再次点击 `[ 断开连接 ]` 移除。写入后需重启对应 Agent 生效。只改动对应 Agent 的 MCP 配置条目，不修改其会话数据（JSON 配置重写时键顺序变为字母序，值不变）。

| Agent | 配置文件 | 写入条目 |
| --- | --- | --- |
| MiniMax Code | `~/.minimax/mcp.json` | `mcpServers.scrollog`（`type:"stdio"`、`enabled:true`） |
| Claude Code | `~/.claude.json`（或 `CLAUDE_CONFIG_DIR` 下） | `mcpServers.scrollog` |
| Codex CLI | `~/.codex/config.toml` | `[mcp_servers.scrollog]` |
| OpenCode | `~/.config/opencode/opencode.json`（或 `XDG_CONFIG_HOME`） | `mcp.scrollog`（`type:"local"`、`command` 数组） |
| DeepSeek Harness | `~/.dsh/cordis.patch.yml` | `# scrollog mcp:start/end` 标记包裹的 `mcp-scrollog` 插件块（`@deepseek-ai/dsh-mcp-client`） |
| Gemini CLI | `~/.gemini/settings.json` | `mcpServers.scrollog` |
| Qwen Code | `~/.qwen/settings.json` | `mcpServers.scrollog` |
| Cursor | `~/.cursor/mcp.json` | `mcpServers.scrollog` |

pi / omp / zcode / cline / roo / kilo / aider 不支持一键接入。其他支持 MCP 的 Agent 也可手动配置 stdio 服务器（命令中的路径替换为本机 exe 路径）：

```json
{
  "mcpServers": {
    "scrollog": {
      "command": "<path-to-scrollog.exe>",
      "args": ["--db", "<path-to-memory.db>", "mcp-stdio"]
    }
  }
}
```

`--db` 可省略（默认 `~/.scrollog/memory.db`）；若手动配置的 Agent 使用 `SCROLLOG_DB` 环境变量，请在条目中显式写出同样的 `--db` 路径。

提供 3 个工具：`search_memory`、`get_session`、`list_recent`（默认排除 archived / missing）；MCP `serverInfo.name` 为 `scrollog-agent-memory`。手写 JSON-RPC，支持 initialize / notifications/initialized / ping / tools/list / tools/call；未知方法返回 `-32601`。

## 构建

环境：Rust（edition 2024）+ MSVC 工具链 + WebView2 Runtime（Windows 11 自带）。

```powershell
cargo build --release
# 产物：target/release/scrollog.exe
```

- 工程内 `.cargo/config.toml` 配置了 rsproxy 稀疏镜像；**cargo 只从当前工作目录向上查找配置**，请先进入工程目录再执行 cargo（或使用 `--manifest-path` 时自行确保镜像配置生效）。
- `build.rs` 会监听 `ui/` 目录，修改前端后重新构建即可重新嵌入资源。
- 图标由 `tools/gen_icons.py` 生成到 `icons/`（改 logo 时改脚本与 `icons/*.svg` 的几何参数后重新运行）。
- 仅构建便携 exe，**未生成 NSIS 安装包**（`tauri.conf.json` 中已声明 `nsis` bundle 目标，但未安装 Tauri CLI / NSIS 工具链，未验证打包）。

## 目录结构

```
scrollog/
├─ Cargo.toml / Cargo.lock / build.rs / tauri.conf.json
├─ capabilities/default.json        # Tauri 权限（窗口控制等）
├─ icons/                           # 回字方印：SVG 母版、16–512 PNG、icon-light、icon.ico
├─ tools/gen_icons.py               # 图标生成脚本（Pillow）
├─ ui/                              # index.html / style.css / app.js（纯静态前端）
└─ src/
   ├─ main.rs                       # CLI 入口（无子命令时启动 GUI）
   ├─ app.rs                        # Tauri 壳：窗口、托盘、调度、命令
   ├─ lib.rs / config.rs / model.rs / util.rs
   ├─ db.rs / sync.rs / search.rs / stats.rs
   ├─ semantic.rs / http.rs / mcp.rs
   ├─ integrations.rs                # MCP 一键连接（8 个 Agent 的配置写入 / 移除）
   └─ sources/                      # 15 个来源读取器
```

## 说明与已知限制

- 所有归档数据与配置均保存在本机；仓库不包含任何用户数据库、配置、真实会话内容或截图。
- 部分来源仅完成实现，尚未逐一用真实样本验证；Cursor 支持为实验性。
- 语义检索依赖外部嵌入服务（OpenAI 兼容 API 或 Ollama），未内置本地模型。
- 桌面端仅构建便携 exe，未生成安装包。
- 窗口创建时默认深色背景，UI 加载后按实际主题切换并持久化到配置（`theme`）；首次切到浅色时可能有一瞬深色背景，之后启动会在建窗前读取浅色主题。
- 各 Agent 的 MCP 配置写入后需重启对应 Agent 才能加载；本项目不会修改任何 Agent 的原生会话文件。
