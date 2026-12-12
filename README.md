# TFLow

TFLow 是一款适用于 macOS、Windows 和 Linux 的本地用量看板。你可以在同一界面查看 OpenAI Codex 和 Google Antigravity 的 Token 用量、剩余额度、用量热力图和实时生成速度。

当前可通过 Rust CLI 导入本机用量记录，查询年度热力图、最近 24 小时趋势、每日用量、缓存命中、生成速度、模型健康状态和用量折算，并刷新两个平台的额度快照。

功能取舍、指标口径与验收条件见 [项目目标与功能范围](docs/project-goals.md)。
前端规划见 [组件清单](docs/frontend-component-inventory.md) 和 [组件分配清单](docs/frontend-component-allocation.md)。

## 安装

已发布的安装包见 [GitHub Releases](https://github.com/Comet966/TFLow/releases)。测试构建见 [Desktop packages](https://github.com/Comet966/TFLow/actions/workflows/release.yml) 中对应提交的 Artifacts。下载后先解压构建产物的 ZIP。

| 系统 | 安装包与用法 | 状态栏和窗口 |
| --- | --- | --- |
| Windows x64 | 运行 `TFLow_0.2.0_Windows_x64-setup.exe`，默认安装到当前用户，使用 WebView2 | 悬停托盘图标或右键查看 TPS 和剩余额度。关闭窗口后可左键托盘图标恢复，右键退出。 |
| Linux x86_64 | Debian 系可用 `sudo apt install ./TFLow_0.2.0_Linux_amd64.deb`。使用 AppImage 时先运行 `chmod +x TFLow_0.2.0_Linux_x86_64.AppImage`，然后双击运行。 | 托盘依赖桌面的 AppIndicator 支持，面板无法显示数字时可在菜单查看。关闭窗口直接退出。 |
| macOS Apple Silicon | 挂载 DMG，将 `TFLow.app` 拖入「应用程序」 | 点击菜单栏图标恢复窗口，右键退出。 |

Windows 构建未使用发布者证书签名。macOS 构建采用本地临时签名，未进行 Apple 公证。

首次启动会在应用数据目录中创建 `usage.sqlite3` 并导入本机记录。默认目录如下。

- Windows 使用 `%APPDATA%\com.powertools.agentusage`。
- Linux 使用 `$XDG_DATA_HOME/com.powertools.agentusage`，默认是 `~/.local/share/com.powertools.agentusage`。
- macOS 使用 `~/Library/Application Support/com.powertools.agentusage`。

Codex 订阅额度通过本机 Codex App Server 读取。找不到客户端时请安装 Codex CLI，运行 `codex login` 登录 ChatGPT 后刷新。Antigravity 额度依赖本机已登录的 `agy` 命令。没有 CLI 时仍可读取本地用量日志。Windows 版本默认读取当前 Windows 用户配置文件下的数据，WSL 内的文件和 CLI 不会自动映射到 Windows。

## 跨平台构建

长期维护 `main`，在短期功能分支开发，验证后合并。公共配置在 `src-tauri/tauri.conf.json`，平台差异分别位于 `tauri.windows.conf.json`、`tauri.linux.conf.json` 和 `tauri.macos.conf.json`。调整 macOS 窗口参数时请注意 Tauri 的窗口数组会整体覆盖公共配置。

推送版本标签或手动运行 [Desktop packages](.github/workflows/release.yml) 后，三个原生构建环境分别执行 Rust 和 IPC 测试、打包及首次启动检查，并上传带 SHA-256 校验文件的产物。工作流只有仓库读取权限，不会自动创建公开 Release。Windows 测试静默安装后的程序，Linux 测试解包后的 DEB 和 AppImage，macOS 测试应用包并验证 DMG。启动测试使用临时数据库、合成日志和模拟额度客户端，不访问真实账号。

## 启动桌面开发版

准备 Node.js 22.12 或更新版本、稳定版 Rust 和对应平台的 [Tauri 开发依赖](https://v2.tauri.app/start/prerequisites/)，然后在仓库根目录运行以下命令。

```sh
npm ci
npm run desktop
```

桌面窗口首次启动时会后台读取本机 Codex 和 Antigravity 记录。用量数据库默认位于应用数据目录。主题、图表配色、字体、显示平台和菜单栏模式自动写入本机应用配置目录的 `preferences.json`，重启时恢复。需要隔离联调数据和设置时，可分别指定路径：

```sh
AGENT_USAGE_DB="$PWD/target/dashboard-dev.sqlite3" \
  AGENT_USAGE_PREFERENCES="$PWD/target/dashboard-dev-preferences.json" npm run desktop
```

`npm run build` 检查 TypeScript 并构建前端资源。界面接入 NumberFlow 库，Pill Nav、Glide Select 和 Animated List 的交互按设计适配为本地组件。点击 macOS 菜单栏图标可重新打开窗口，右键可打开退出菜单。

## 后端命令行

```sh
cargo run --release -- sync --db target/usage.sqlite3
cargo run --release -- sync --db target/usage.sqlite3 --platform codex
cargo run --release -- sources --db target/usage.sqlite3
cargo run --release -- report --db target/usage.sqlite3 --json
cargo run --release -- heatmap --db target/usage.sqlite3 --timezone Asia/Shanghai
cargo run --release -- hourly --db target/usage.sqlite3 --timezone Asia/Shanghai
cargo run --release -- daily --db target/usage.sqlite3 --timezone Asia/Shanghai --period 7d
cargo run --release -- daily --db target/usage.sqlite3 --timezone Asia/Shanghai --date 2026-11-28 --platform antigravity
cargo run --release -- quota --db target/usage.sqlite3 --refresh
cargo run --release -- quota --db target/usage.sqlite3 --platform codex
cargo run --release -- speed --db target/usage.sqlite3 --platform codex --limit 20
cargo run --release -- speed --db target/usage.sqlite3 --watch
cargo run --release -- health --db target/usage.sqlite3 --limit 20
cargo run --release -- cost --db target/usage.sqlite3
```

`sync` 默认读取本机 Antigravity 桌面端、CLI、IDE 和 T3 Code 的 Antigravity ACP 会话目录，以及 Codex 的活跃和归档会话。T3 Code 的数据目录默认为 `~/.t3`，可由 `T3CODE_HOME` 指定。可用 `--antigravity-root` 和 `--codex-home` 指定自定义来源。再次运行会跳过未变化的文件，在活动 Codex 日志中从上次完整行继续，重新读取发生变化的 Antigravity 会话库或压缩日志。

用 `sync --platform codex|antigravity` 独立刷新或重试一个平台。Rust 调用方可用 `UsageStore::sync_platform` 拿到该平台的本轮结果。每个平台独立保存最近一次完成的同步结果、尝试时间、文件计数和错误。结果为 `succeeded`、`partial`（部分文件失败或有解析遗漏）、`failed` 或 `not_found`。只有正常完成时才更新 `last_success_ms`。重试保留此前导入的用量。

`sources` 对应 `UsageStore::source_status`，读取当前发现状态（`found`、`not_found` 或 `unavailable`）、已知来源目录、最近同步结果和历史覆盖，支持单平台与自定义路径。历史覆盖取已识别模型的记录去重后的首末观测时间和记录数，时间戳为 UTC 毫秒。覆盖为 `null` 表示尚无符合条件的记录，`last_sync` 为 `null` 表示库中尚无本功能记录的已完成同步。同步覆盖与历史记录按平台保留，自定义路径在每次调用时指定。

`report` 默认查询从当前时间往前滚动 24 小时的数据，使用 `--end` 传入 RFC 3339 时间可以复查固定窗口。报告分别显示可辨认的调用和仅能恢复 Token 的旧记录。统计 SQLite 存储在 `--db` 指定的位置，源文件以只读方式访问。

模型字段缺失、为空白或标记为 `unknown`、`未知模型` 的记录从用量、费用、活动和覆盖查询中排除。本机导入记录可在后续同步补齐模型归属后纳入统计。能识别模型但缺少费率的用量仍会显示，健康统计也保留模型已知但请求结果未知的样本。

`heatmap` 和 `hourly` 均输出 JSON，对应 Rust 的 `UsageStore::annual_heatmap` 和 `UsageStore::hourly_usage`。支持 `--end`、`--timezone`、`--platform antigravity|codex|all` 和 `--model`（精确匹配日志里的模型名称）。默认时区为 UTC，时间戳单位为毫秒，查询区间包含起点并排除终点。

- `heatmap` 返回过去 12 个月的逐日统计和总计。每天的 `coverage` 根据所选平台已识别模型的首末观测时间标记为 `observed`、`partial` 或 `unobserved`。
- `hourly` 返回本地小时边界和按平台、模型分组的序列。滚动窗口首尾按实际时间裁切。每个模型的饼图数值由同一条小时序列加总，`call_share` 和 `token_share` 为 0 到 1 的份额。总量为零或模型没有有效 Token 记录时，对应份额为 `null`。
- 两个接口都返回已记录的 Token 和可确认的调用次数。 `missing_token_records` 记录缺少 Token 的样本，`usage_only_records` 记录仅能恢复用量的样本。

`daily` 对应 `UsageStore::daily_usage`，返回区间总计、逐日覆盖和用量、以及按平台和模型的明细。支持 `--period today|7d|30d`（含今天），或用 `--date YYYY-MM-DD` 查询热力图选中的日期。三种预设都使用指定时区的当地午夜，今天截至查询时点。各层的 `cache` 都返回可配对输入、缓存读取量、样本数和命中率，命中率使用同批记录的总量相除。分母为零时返回 `null`。Token 分类无记录时也返回 `null`。

`quota` 默认读取 SQLite 中的额度快照。加 `--refresh` 时通过本机登录的 Codex App Server 和 `agy /usage` 查询，可以用 `--platform` 只刷新一个来源。返回额度池、剩余百分比、重置时间（UTC 毫秒）、最近尝试与成功时间及刷新状态。`fresh` 表示最近一次刷新成功，`stale` 表示继续显示上次成功数据，`unavailable` 表示首次刷新失败，另有 `never_refreshed` 与 `refreshing`。Antigravity 的纪元占位重置时间返回为 `null`，快照对应本机 `agy` 当前登录的额度。

`speed` 对应 `UsageStore::request_speeds` 和 `UsageStore::live_speeds`。`recent` 返回最近 24 小时内按完成时间倒序的请求，默认 50 条，支持 `--limit`（1 到 1000）、`--platform` 和 `--model`。速度使用客户端报告的输出 Token，包含平台计入输出的推理 Token。Codex 从请求起点线索（任务开始、用户输入或工具返回）计至最终用量事件。Antigravity 优先使用首 Token 等待与流式耗时之和，其次使用对应生成步骤的时间戳。两种口径都包含首 Token 等待。计算速度时将不足 500 ms 的正耗时按 500 ms 计。失败、取消、缺少计数或耗时，以及超过 15 分钟的样本仍可列出，速度为 `null`。旧版 Codex 只有累计用量的记录仍计入用量统计。

加 `--watch` 后增量读取当前客户端日志，每轮间隔 2 秒并输出一行 JSON。`in_flight` 由本机活动事件推断，Antigravity 需要日志写入开放的生成步骤。生成中尚无模型名称时，可用已完成记录中关联到同一模型编号的名称。进行中速度按近期完成样本的总输出量除以总耗时估算，依次使用同会话（10 分钟内最近 3 条）、同模型和同平台（30 分钟内最近 10 条）。没有可用样本时估算值为 `null`。请求结束后以它自己的完成统计为准。源日志延迟或请求短于轮询间隔时，监控可能只看到完成记录。显式传入 `--end` 时只查询历史完成请求。

`health` 对应 `UsageStore::model_health`，按平台和模型汇总滚动 24 小时的成功、失败、取消和未知次数。可用 `--end` 固定窗口，或用 `--platform`、`--model` 筛选。`success_rate` 为成功次数 ÷（成功次数 + 失败次数），无已知结果时为 `null`。`avg_latency_ms` 是有效成功请求的端到端耗时均值。`avg_output_tps` 是有效成功请求的总输出 Token ÷ 总测量耗时，沿用 `speed` 的 500 ms 下限。两个指标各自返回有效样本数。

每个模型的 `recent` 按从旧到新返回最近 20 次调用，`--limit` 可设为 1 到 100。Codex 的补充状态来自能关联到未结算请求的回合终止事件，带 `codex_turn_terminal` 来源，可识别的限额与超时会返回 `failure_kind`。Antigravity 读取生成步骤状态和请求错误字段，被清除或无法确认结果的请求归为 `unknown`。成功率反映本机日志可见的调用结果。运行 `sync` 时会自动补读旧的导入检查点。

`cost` 对应 `UsageStore::usage_cost`，默认查询滚动 24 小时，支持 `--start`、`--end`、`--platform` 和 `--model`。它逐条计算未缓存输入、缓存命中和输出三项费用，再按模型和平台加总。已包含在输出里的推理 Token 计一次。金额是十进制字符串，`null` 表示区间内没有可计算的样本。已定价与未定价用量各有记录数和可知的 Token 数，后者附原因。

API 等价费用采用内置版本的 OpenAI API 和 Gemini Developer API Standard 费率。适用模型的单次输入超过 272,000 Token 时，Codex 的整次请求使用长上下文费率。旧记录只含累计差值且超过阈值时，标明无法确认单次上下文档位。Gemini 4 Carbon 和 Argon 的公开促销切换按 2026-12-01 UTC 执行。此估算覆盖三类 Token 费用，缓存写入、工具、服务档位加价及账单折扣另有各自规则。模型结果列出采用的费率和公开来源。[OpenAI API 费率](https://developers.openai.com/api/docs/pricing) · [Gemini Developer API 费率](https://ai.google.dev/gemini-api/docs/pricing)

参考 credits 按平台独立返回。Codex 采用 ChatGPT Standard 公开 credits 费率，登录 ChatGPT 的自动安全审查按免费规则计为 0 credits。Antigravity 的超额计价文档提供 Gemini Enterprise 消费费率依据，缺少可直接套用的 credits 换算规则时返回 `null`。官方剩余额度和重置时间由 `quota` 接口独立提供。[ChatGPT 费率](https://learn.chatgpt.com/docs/pricing#token-rates) · [Antigravity 超额用量](https://antigravity.google/docs/plans#overages)

## 技术栈

- **桌面框架**采用 Tauri 2。Windows、Linux 和 macOS 分别通过 WebView2、WebKitGTK 和 WKWebView 渲染界面。
- **后端**使用 Rust，在 Tauri 主进程内增量读取 Codex JSONL、只读访问 Antigravity SQLite，并负责用量聚合、额度查询和速度计算。
- **前端**采用 **React + TypeScript + Vite**。React 负责界面组件，Vite 负责开发和构建。发布版由 Tauri 加载构建后的静态资源，通过 Tauri IPC 与 Rust 后端交互。

### 桌面后端接入

在 Tauri 应用的 Rust 入口调用 `agent_usage_desktop::attach(builder, BackendOptions::default())` 注册命令。默认数据库位于应用数据目录，可用 `BackendOptions.database` 指定已有数据库。默认每 2 秒增量扫描日志，每 5 分钟刷新额度。应用退出时停止轮询。

| 数据 | Tauri 命令 |
| --- | --- |
| 用量、覆盖、成本和健康 | `daily`、`hourly`、`heatmap`、`health`、`cost` |
| 活跃状态和请求 | `activity`、`requests`、`request_detail` |
| 来源与重试 | `sources`、`sync_source` |
| 额度与当前账号 | `quota`、`refresh_quota`、`account` |
| 外观偏好 | `appearance`、`save_appearance` |

- `agent-usage://source` 发布同步进行中和结束事件。导入进度报告已处理项和失败数。
- `agent-usage://quota` 提示对应平台额度快照已可重新查询。额度快照仍按平台保存。Codex 当前账号按需查询且只在返回值中提供。Antigravity 的 CLI 用量响应未提供账号标识，返回 `null`。
- `hourly` 分平台返回小时观测覆盖。覆盖依据是已识别模型的首末观测时间。`health` 按相同小时边界返回状态和可识别的失败类别。
- `requests` 按结束时间分页，下一页复用首屏的 `end_ms` 和返回的游标。`request_detail` 返回计时依据和推算起点。Antigravity 原始生成元数据可用时，另返回首 Token 和流式耗时。
- `activity` 返回近期可观测的会话阶段与每秒速度点。已完成耗时按区间摊分，进行中按近况估算，两者使用独立字段。

验证桌面 IPC 可运行 `cargo test --manifest-path src-tauri/Cargo.toml --locked`。

性能验证以发布版为准，统计主进程及其 WebView 进程的占用，分别记录空闲、实时采集和首次导入历史时的内存。

## 首版功能

| 功能 | 计划支持 |
| --- | --- |
| Token 用量 | 按平台、模型和日期统计输入、缓存输入、输出及推理 Token。提供今日、近 7 天和近 30 天视图。 |
| 用量热力图 | 用按周排列的年度方格显示每日 Token 用量，可切换平台并点选日期查看模型用量。 |
| 24 小时趋势与占比 | 按模型查看调用次数与 Token 用量的波形图和饼图。 |
| 额度与重置 | 显示各平台返回的额度窗口、剩余比例、重置时间和最后更新时间。 |
| 模型健康 | 展示本机观测的调用状态、成功率、延迟与输出吞吐。 |
| 缓存命中 | 按平台和模型汇总缓存读取 Token 与 Token 命中率。 |
| 主题与配色 | 支持浅色、深色与跟随系统。配色应用于窗口、侧栏、面板和图表。 |
| 用量折算 | 按模型与 Token 类别的费率计算参考消耗，显示费率来源和单位。官方额度、参考 credits 和 API 等价费用各自标注。 |
| 生成速度 | 显示活跃会话的实时速度和最近请求的平均速度（tok/s）。进行中的估算值和响应完成后的速度分开标注。 |
| 系统托盘与菜单栏 | 每 250 毫秒刷新过去 3 秒的 TPS。按平台累加窗口内已完成请求和生成中估算的贡献，已完成记录接替对应估算。可同时显示 GPT 和 Agy，也可仅显示 TPS 更高的平台。绿弧表示剩余可用额度。 |
| 数据源状态 | 显示各平台的历史覆盖范围和最近一次更新。记录缺失、读取失败和实际零用量使用不同状态。 |

## 后端思路

- **Antigravity** 只读解析本地会话 SQLite 中的生成记录，提取模型、Token 分类、请求标识和时间戳。同一请求重复出现在会话或续接记录中时只计一次。
- **Codex** 读取本地会话和归档 JSONL。优先使用带响应标识的请求用量记录，对旧日志使用累计计数的增量。分支、子代理、压缩请求以及重复上报的累计快照都需要纳入对账测试。
- **额度与折算** 分别维护平台返回的额度快照和带版本的模型费率。缺少适用费率时，继续显示已有的 Token 计数。额度窗口及重置时间以平台返回的数据为准。
- **生成速度** 用同一响应的输出 Token 和匹配的时间段计算平均速度。对于进行中的响应，在只有活动信息时，用近期样本估算短窗口速度。收到最终用量和时间戳后，用完成记录校正该请求。缺少可配对的计数或时间时，显示速度不可用。

历史采集和汇总在本机运行，计划只保留统计所需的用量和时间信息。查询账号额度时使用客户端已有的登录状态。

## 技术参考

以下链接记录后端和图表的参考来源。

- Antigravity 会话库的读取、请求元数据解析、用量聚合和年度热力图样式。[Agy Powertools](https://github.com/WhiteBr1ck/agy-powertools)
- 按周排列的日格、月份标签和强度图例。[GitHub 贡献热力图](https://docs.github.com/en/account-and-profile/concepts/contributions-on-your-profile#contributions-calendar)
- Codex 用量事件、累计计数去重、会话分支和压缩用量处理。[ccusage](https://github.com/ccusage/ccusage)
- Codex 本地历史用量的核对和账号额度的读取。[CodexBar](https://github.com/steipete/CodexBar)
- 已完成响应的 Token 与流式耗时配对，以及测速样本的有效性判断。[TokenPulse](https://github.com/zzccchen/token-pulse)
- Antigravity 和 Codex 的实时测速后端，包括会话增量监听、滑动窗口、进行中估算与完成后校正。[Agent Speed](https://github.com/zoefix/agent-speed) · [测量规范](https://github.com/zoefix/agent-speed/blob/main/spec/METRICS.md)
