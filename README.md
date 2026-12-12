# tokrs

**简体中文** | [English](README.en.md)

[![Latest Release](https://img.shields.io/github/v/release/TiaoFeng/tokrs)](https://github.com/TiaoFeng/tokrs/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/language-Rust-orange.svg)](https://www.rust-lang.org/)

使用 Rust 编写的本地 Token 用量统计 CLI。读取 Claude Code、Codex、OpenCode V2 (V1)、Gemini CLI、Grok Build、Pi、Kimi Code、Deepseek Harness、VS Code Copilot Chat 在本地留下的日志/数据库文件，统计各 app、各模型、各日期的 Token 消耗与成本。无守护进程、无网络请求、对数据源只读。

> 本工具仅在运行时扫描日志/数据库，不保存日志或持久化记录。因此统计的数据仅代表当下本地日志/数据库中的token总量。结果会因删除了一些对话而小于cc-switch

## 特性

- 支持 9 种 agent：Claude / Codex / OpenCode / Gemini / Grok / Pi / Kimi / Deepseek Harness / Copilot
- 按 app、模型、日期三种维度分组统计
- 支持按起止日期（`--since` / `--until`）筛选
- 成本估算优先级：
  - 定价表 force 覆盖 > 上游自报成本 > 定价表估价 > unpriced（计数提示，不计为 0）
- 定价表 `pricing.json` 支持每模型时间版本价、长上下文加价、峰时加价
- 统计时自动为定价表中缺失的模型追加空模板，不覆盖已有条目
- 支持多线程：可选`--threads N` 指定每 app 并行线程数（缺省 = min(CPU 核数, 16, 文件数)；`--threads 1` 串行）
- 表格中的 token 数字默认折叠为 K/M/B/T（保留两位小数），`--raw` 可恢复千分位显示；`--json` 始终输出原始整数
- 支持 `--json` 格式输出
- 可选的 WebDAV 多装置同步：远端只存密文，`--merged` 同时显示本机与多装置合计

## 安装

下载预编译的最新版本：
[![Latest Release](https://img.shields.io/github/v/release/TiaoFeng/tokrs)](https://github.com/TiaoFeng/tokrs/releases/latest)

或从源码构建（见下方「从源代码构建」章节）。

## 快速开始（示例）

```
$ tokrs

--------------------------------------------------------------------------------------------------
 Key        Requests   Input      Output     Cache Read   Cache Write   Total        Cost
==================================================================================================
 Today      128        18.43K     96.51K     1.20M        88.00K        1.41M         $4.21
--------------------------------------------------------------------------------------------------
 claude     3,412      1.20M      2.89M      88.31M       6.50M         98.91M        $156.20
--------------------------------------------------------------------------------------------------
 codex      1,208      601.22K    1.10M      40.12M       0             41.82M        $61.03
--------------------------------------------------------------------------------------------------
 opencode   875        320.11K    441.03K    12.09M       1.02M         13.87M        $21.55
--------------------------------------------------------------------------------------------------
 gemini     642        220.48K    310.22K    18.20M       0             18.73M        $12.77*
--------------------------------------------------------------------------------------------------
 Total      6,137      2.35M      4.84M      159.93M      7.61M         174.73M       $251.55*
--------------------------------------------------------------------------------------------------
  * 64 request(s) unpriced, cost not counted

$ tokrs --by model --app claude --since 2026-09-01

-------------------------------------------------------------------------------------------------------------
 Key                          Requests   Input      Output     Cache Read   Cache Write   Total      Cost
=============================================================================================================
 Today                        128        18.43K     96.51K     1.20M        88.00K        1.41M      $4.21
-------------------------------------------------------------------------------------------------------------
 claude/claude-sonnet-4-5     96         18.22K     88.43K     1.20M        88.00K        1.40M      $4.19
-------------------------------------------------------------------------------------------------------------
 claude/claude-opus-4-6       32         212        7.94K      0            0             8.15K      $0.13
-------------------------------------------------------------------------------------------------------------
 Total                        128        18.43K     96.51K     1.20M        88.00K        1.41M      $4.21
-------------------------------------------------------------------------------------------------------------
$ tokrs --by day

------------------------------------------------------------------------------------------------------
 Key          Requests   Input      Output     Cache Read   Cache Write   Total        Cost
======================================================================================================
 Today        128        18.43K     96.51K     1.20M        88.00K        1.41M        $4.21
------------------------------------------------------------------------------------------------------
 2026-08-30   210        40.11K     122.01K    3.11M        210.00K       3.48M        $9.88
------------------------------------------------------------------------------------------------------
 2026-08-31   165        22.88K     90.22K     2.01M        88.00K        2.21M        $6.42
------------------------------------------------------------------------------------------------------
 2026-09-01   128        18.43K     96.51K     1.20M        88.00K        1.41M        $4.21
------------------------------------------------------------------------------------------------------

$ tokrs --json
{
  "rows": [
    {
      "key": "claude",
      "totals": {
        "requests": 3412,
        "input_tokens": 1204553,
        "output_tokens": 2891004,
        "cache_read_tokens": 88312440,
        "cache_creation_tokens": 6501220,
        "total_tokens": 98909217,
        "cost_usd": 156.2,
        "unpriced": 0
      }
    }
  ],
  "total": { "...": "..." },
  "today": { "...": "..." }
}
```

## CLI 命令说明

tokrs 只有一个入口，通过参数控制统计范围与输出：

```
tokrs [--app <APPS>] [--by <GROUP>] [--since <DATE>] [--until <DATE>] [--json] [--raw] [--price] [--threads <N>] [--merged] [sync ...]
```

| 参数 | 说明 |
|---|---|
| `--app <a,b,c>` | 只统计指定 app，逗号分隔，可选值：`claude` `codex` `opencode` `gemini` `grok` `pi` `kimi` `dsh` `copilot`；缺省统计全部 |
| `--by <GROUP>` | 分组方式：`app`（默认）/ `model` / `day` |
| `-s, --since <YYYY-MM-DD>` | 起始日期（含），按本地时区 |
| `-u, --until <YYYY-MM-DD>` | 结束日期（含），按本地时区 |
| `--json` | 以 JSON 输出，便于脚本二次处理（始终为原始整数，不受 `--raw` 影响） |
| `--raw` | 表格中以千分位显示 token 数字，不折叠为 K/M/B/T；Requests 列不受影响 |
| `--price` | 用 `$VISUAL`/`$EDITOR`（按空白切分，不支持引号；缺省时 Unix 依次探测 nano/vim/vi，Windows 用记事本）打开 `pricing.json` 编辑，退出后校验；不统计，其他参数被忽略 |
| `--threads <N>` | 每 app 并行扫描线程数；缺省 = min(CPU 核数, 16, 文件数)，0 视为缺省，1 = 串行；超过 16 提示后按 16 执行；非法值（负数/非数字）报错终止 |
| `--merged` | 合并已同步到本机缓存的其他装置用量（先执行 `tokrs sync`），并在报表后附装置小计（最后一行为所有装置合计） |
| `sync` | WebDAV 同步子命令：`tokrs sync`（先拉后推）、`sync init`（建立设定）、`sync status`、`sync devices`、`sync rename <name>` |

示例：

```bash
tokrs                                # 全部 app，按 app 分组
tokrs --by day                       # 按日期分组
tokrs --app claude,opencode          # 只统计 Claude 与 OpenCode
tokrs -s 2026-09-01 -u 2026-09-30    # 统计 9 月份
tokrs --by model --json              # 按模型分组并输出 JSON
tokrs --raw                          # 表格以千分位显示 token 数字
tokrs --price                        # 打开价目表编辑
```

输出表格首行 **Today** 为当天小计（无论是否使用日期筛选），末行 **Total** 为筛选范围内总计；Cost 列带 `*` 表示存在未定价请求（其成本未计入合计）。token 字段默认折叠为 K/M/B/T 并保留两位小数（如 `10.00M`），`--raw` 可恢复千分位；Requests 列始终为千分位。

## 定价表

> 成本来源优先级：**force 强制覆盖 > 上游自报成本 > 定价表估价 > unpriced**。

- 自报成本目前来自 OpenCode 的 `cost` 字段、Grok 的 `costUsdTicks`（`costIsPartial=true` 时不采信）、Pi 的 `usage.cost.total`；
- 定价表未填（全 `null`）且无自报成本的请求计入 `unpriced`，只计数不计价。
- 定价表位于 `~/.config/tokrs/pricing.json`（遵循 `$XDG_CONFIG_HOME`）；可执行 `tokrs --price` 直接打开编辑（遵循 `$VISUAL`/`$EDITOR`，按空白切分、不支持引号；VS Code 请设 `EDITOR='code --wait'`，Windows 为 `EDITOR='code.cmd --wait'`，否则编辑器会在保存前返回）。

> 仓库中`./pricing.json`是根据[opencode](https://opencode.ai/docs/zen/)的价格表，以供参考。
> 如果需要使用，可执行命令：
```bash
mkdir -p ~/.config/tokrs && cp pricing.json ~/.config/tokrs/
```

首次运行时自动扫描所有出现过的模型并追加 `null` 模板条目（跳过 `unknown` 兜底名），填好价格即可计价。

示例（单价均为 **USD / 百万 token**）：

```json
{
  "version": 1,
  "models": {
    "deepseek-v4-flash": [
      {
        "since": "2026-01-01",
        "input": 0,
        "output": 0,
        "cache_read": 0,
        "cache_write": 0
      },
      {
        "since": "2026-08-01",
        "input": 0.14,
        "output": 0.28,
        "cache_read": 0.028,
        "cache_write": 0
      }
    ],
    "gpt-5.6-sol": [
      {
        "since": "2026-01-01",
        "input": 2.00,
        "output": 10.00,
        "cache_read": 0.20,
        "cache_write": 2.50,
        "long_context": {
          "above": 252000,
          "input": 4.00,
          "output": 15.00,
          "cache_read": 0.40,
          "cache_write": 5.00
        }
      }
    ],
    "deepseek-v4-pro": [
      {
        "input": 0.66,
        "output": 1.98,
        "cache_read": 0.022,
        "cache_write": 0,
        "peak": {
          "hours": [[9, 12], [14, 18]],
          "utc_offset": 8,
          "input": 1.32,
          "output": 3.96,
          "cache_read": 0.044,
          "cache_write": 0
        }
      }
    ]
  }
}
```

字段说明：

| 字段 | 说明 |
|---|---|
| `version` | 价目表格式版本，当前为 `1`，不匹配直接报错 |
| `models` | 模型名 -> 价格版本列表（数组，可含多个时间版本） |
| `since` | 该版本的生效日期（`YYYY-MM-DD`，本地时区），缺省表示始终生效；同一模型取「`since` <= 使用日期」中最新的一条 |
| `force` | `true` 且该版本已填基础价时，忽略上游自报成本，一律按本表计价 |
| `input` / `output` / `cache_read` / `cache_write` | 基础单价；全为 `null` 视为未填价，不产生估价 |
| `long_context` | 上下文加价：当 `input + cache_read + cache_write >= above` 时，块内非空字段覆盖基础价 |
| `peak` | 峰时加价：`hours` 为 `[start, end)` 小时区间列表（`start > end` 支持跨午夜回绕），`utc_offset` 为解释区间所用的时区偏移；命中时段时块内非空字段覆盖基础价 |

模型名查找规则：**精确匹配优先，其次最长前缀匹配**（前缀边界须为非字母数字字符）。例如键 `gpt-5` 可匹配 `gpt-5-codex`、`gpt-5.1-2026`，但不会误配 `gpt-51x`。

## 多装置同步（WebDAV）

tokrs 可以把各装置的用量纪录同步到一个 WebDAV 目录，`--merged` 报表会同时显示本机与其他装置的小计，装置小计表最后一行为所有装置合计。服务器上只保存密文，合并在客户端完成。

### 设定

1. 初始化 `~/.config/tokrs/sync.json`（权限 0600）：

```bash
tokrs sync init
# 依序提示 WebDAV URL、帐号、装置名
# 也可直接给旗标: tokrs sync init --url https://dav.example.com/dav/ \
#   --account you@example.com --device-name laptop
```

未设定时 `tokrs sync` 会提示先执行 `tokrs sync init`。已存在时会在 TTY 询问是否覆写；非互动环境需 `--force`。

2. 用环境变量提供秘密（非互动环境必须）：

```bash
export TOKRS_WEBDAV_PASSWORD='WebDAV 应用密码'
export TOKRS_SYNC_PASSPHRASE='同步加密口令'
```

在 TTY 上也可以交互输入；这两个密钥**永远不会写入磁盘**。

### 使用

```bash
tokrs sync              # 拉取远端并推送本机变更
tokrs sync status       # 上次同步时间、缓存装置
tokrs sync devices      # 已知装置清单
tokrs sync rename <名>  # 重新命名本机装置（下次同步生效）
tokrs --merged          # 本机 + 已缓存的其他装置
```

### 升级与迁移

跨装置去重键以上游稳定讯息 id 为主（没有 id 时才退回内容键）。旧版纪录的键无法识别，改键后必须清空远端与本机快取再重建：

1. 删除远端 `tokrs/` 整个目录；
2. 删除本机 `~/.local/state/tokrs/sync/state.json` 与 `~/.cache/tokrs/sync/`；
3. 两台装置各执行一次 `tokrs sync`。

未清空会让旧纪录与新纪录并存，`--merged` 一次性重复计算。

### 隐私与安全

- 远端档案全部是 ChaCha20-Poly1305 密文，金钥由口令经 Argon2id 派生。
- 同步内容只有 app、模型、时间戳与 token 计数，不含提示词、路径或 session id。去重键以上游稳定讯息 id 为主（键中只含 app 与该 id 的哈希），没有 id 时才退回内容键（稳定哈希，非加密哈希）。
- 每台装置只写自己的目录，没有共享可写档案，因此不存在同步冲突。
- 服务器仍看得到 metadata：装置数、哪些日期有活动、档案大小。
- 装置 id 必须唯一：不要把 `state.json` 复制到另一台机器。目前不支持更换口令（旧档案会解不开），也不提供对抗恶意服务器的完整防回滚保护。
- 首次建立 vault 时口令会成为唯一口令、日后无法更换：TTY 输入会要求再输入一次确认；以环境变量提供时会印出警告。若打错，删除远端 `tokrs/` 后重来。
- 日档案只增不减：即使本机日志被清理，远端历史也不会消失。
- 解密后的远端纪录缓存在 `~/.cache/tokrs/sync/`，让 `--merged` 不必每次输口令；它与同机的原始日志一样是明文。
- 口令错误时会在任何写入前中止，避免用错口令建立分裂的装置资料。

### 合并取舍

- **逐栏取 max**：同一键的纪录合并时保留各栏最大值。parser 修正「调低」数值时，远端旧值仍会被保留（可能高估），需要按上面的迁移步骤重建才会套用新值；换来的是改 parser 不再双算。
- **日归属**：纪录留在写入时的 UTC 日档案；同键但时间戳被修正时不会搬移（`ts` 取先到者）。
- **Codex 位置键**：Codex 没有逐事件 id，使用「执行绪 + 档内事件索引 + 时间戳」位置键。fork 前缀过滤改变导致索引位移时，该档案会一次性重复（可见，而非静默错合并）。
- **Kimi**：同一 agent 同一毫秒的两笔呼叫会合并为一（实务上不可能发生）。
- **无 id 的纪录**：仍使用内容键，碰撞机率极低但非零。

## 支持的数据源

| App | 数据位置 | 说明 |
|---|---|---|
| Claude | `<数据根>/projects/**/*.jsonl`（根可用 `$CLAUDE_CONFIG_DIR` 覆盖，默认 `~/.claude`） | 按 `message.id` 去重 |
| Codex | `<数据根>/{sessions/**,archived_sessions/*.jsonl}`（根可用 `$CODEX_HOME` 覆盖，默认 `~/.codex`） | `token_count` 事件；文件内同源快照/紧邻重复判零，fork 回放按父链前缀过滤，archived 同名副本保留最长 |
| OpenCode | `<数据根>/opencode.db`：`$OPENCODE_DB` > `$XDG_DATA_HOME/opencode` > `~/.local/share/opencode`（SQLite 只读访问） | `OPENCODE_DB` 绝对路径直用、相对路径基于数据目录 |
| Gemini | `~/.gemini/tmp/*/chats/session-*.json` | 单 JSON 对象流式逐消息解析（峰值内存 O(单条消息)），损坏文件警告并跳过 |
| Grok | `~/.grok/{sessions,archived_sessions}/**/updates.jsonl` | 逐轮 `turn_completed` 面值 |
| Pi | `$PI_CODING_AGENT_SESSION_DIR` > `$PI_CODING_AGENT_DIR/sessions` > `~/.pi/agent/sessions`（旧布局 `~/.pi/sessions` 兜底） | 按 `entry.id` / 内容哈希去重 |
| Kimi | `<数据根>/sessions/**/agents/*/wire.jsonl`（根可用 `$KIMI_CODE_HOME` 覆盖，默认 `~/.kimi-code`） | `usage.record` 每调用面值，model 统一归一化（剥 provider 前缀/小写，全 app 同款），内容签名去重（fork 副本不双算） |
| dsh | `$DSH_HOME`（默认 `~/.dsh`）/sessions/**/session-*/session.jsonl.zstd | zstd 压缩 JSONL，逐行流式解压；`assistant/message` 事件；首行须为 `type:"session"` header；按 `message.id`（缺内容哈希兜底）first-wins 去重 |
| Copilot | `<用户目录>/workspaceStorage/*/chatSessions/*.jsonl`（空窗口：`<用户目录>/globalStorage/emptyWindowChatSessions/*.jsonl`；用户目录默认 `~/.config/Code/User`） | VS Code 聊天会话操作日志，按每请求 `promptTokens`/`completionTokens` 面值统计；`requestId` 去重；无缓存拆分（input 即 `promptTokens`）；扩展模型 id 装饰（命名空间/`::` 变体）已剥除以对齐统一模型名；Auto 模式优先经 `autoModeResolution` 解析，缺失时用 `result.metadata.resolvedModel` 兜底（明确 `modelId` 不被覆盖；两者都缺失时回退 `auto`） |

> 环境变量路径支持 `~` 前缀展开，但须为绝对路径；非法值（如相对路径）会警告并回退默认。

## 从源代码构建

> Rust ≥ 1.88

```bash
git clone https://github.com/TiaoFeng/tokrs.git
cd tokrs
cargo build --release
# 产物: target/release/tokrs
```

## 项目结构

```
src/
├── main.rs           # 程序入口
├── commands.rs       # CLI 参数解析与命令分发
├── model.rs          # 共享类型（AppKind / UsageEntry / TokenTotals）
├── tokens.rs         # 统计核心：日期筛选、按 app/model/day 分组、总量
├── error.rs          # AppError 自定义错误类型
├── apps/
│   ├── mod.rs        # 各数据源统一收集 + fresh input / provider 前缀归一
│   ├── claude.rs     # ~/.claude/projects/**/*.jsonl
│   ├── codex.rs      # ~/.codex/{sessions,archived_sessions}
│   ├── opencode.rs   # ~/.local/share/opencode/opencode.db（SQLite 只读）
│   ├── gemini.rs     # ~/.gemini/tmp/*/chats/session-*.json
│   ├── grok.rs       # ~/.grok/{sessions,archived_sessions}/**/updates.jsonl
│   ├── pi.rs         # ~/.pi/agent/sessions/*.jsonl
│   ├── kimi.rs       # ~/.kimi-code/sessions/**/agents/*/wire.jsonl
│   ├── dsh.rs        # ~/.dsh/sessions/**/session-*/session.jsonl.zstd
│   ├── copilot.rs    # ~/.config/Code/User/workspaceStorage/*/chatSessions/*.jsonl
│   ├── prince.rs     # pricing.json 定价（版本价 / 长上下文 / 峰时 / force）
│   └── tests/        # 单元测试
├── io/
│   ├── load.rs       # JSON/JSONL 解码、时间戳归一（epoch 秒）
│   ├── cli_print.rs  # 终端表格与 JSON 输出
│   └── progress.rs   # 绘制扫描读取进度条
├── sync/
│   ├── mod.rs        # 同步编排：拉取 → 合并 → 推送
│   ├── config.rs     # sync.json、XDG 路径、秘密来源（环境变量 / TTY）
│   ├── crypto.rs     # 加密信封（Argon2id + ChaCha20-Poly1305）
│   ├── webdav.rs     # 最小 WebDAV 客户端（PROPFIND/GET/PUT/MKCOL）
│   ├── remote.rs     # 远端布局与读写
│   ├── state.rs      # 装置 id、ETag 索引、解密缓存
│   └── merge.rs      # 跨装置去重与合并
└── tests/            # 单元测试
```

## License

本项目使用 [MIT License](LICENSE)。

## 声明与鸣谢

- 项目由 GLM-5.3-Flash、Qwen3.8 Flash 构建
- 实现参考 [cc-switch](https://github.com/farion1231/cc-switch)
- [opencode](https://github.com/anomalyco/opencode) 提供优秀、开源的工具
