# Agent Usage Dashboard

一个本地用量看板，计划在同一界面查看 Google Antigravity 和 OpenAI Codex 的 Token 用量、额度、用量热力图和生成速度。

当前处于项目初始化阶段，下面是首版的实现范围。

## 首版功能

| 功能 | 计划支持 |
| --- | --- |
| Token 用量 | 按平台、模型和日期统计输入、缓存输入、输出及推理 Token。提供今日、近 7 天和近 30 天视图。 |
| 用量热力图 | 按天显示一年的使用量。可切换 Antigravity、Codex 和合并视图，点选日期查看当日的模型用量。 |
| 额度与重置 | 显示各平台返回的额度窗口、剩余比例、重置时间和最后更新时间。 |
| 用量折算 | 按模型与 Token 类别的费率计算参考消耗，显示费率来源和单位。官方额度、参考 credits 和 API 等价费用各自标注。 |
| 生成速度 | 显示活跃会话的实时速度和最近请求的平均速度（tok/s）。进行中的估算值和响应完成后的速度分开标注。 |
| 数据源状态 | 显示各平台的历史覆盖范围和最近一次更新。记录缺失、读取失败和实际零用量使用不同状态。 |

## 后端思路

- **Antigravity** 只读解析本地会话 SQLite 中的生成记录，提取模型、Token 分类、请求标识和时间戳。同一请求重复出现在会话或续接记录中时只计一次。
- **Codex** 读取本地会话和归档 JSONL。优先使用带响应标识的请求用量记录，对旧日志使用累计计数的增量。分支、子代理、压缩请求以及重复上报的累计快照都需要纳入对账测试。
- **额度与折算** 分别维护平台返回的额度快照和带版本的模型费率。缺少适用费率时，继续显示已有的 Token 计数。额度窗口及重置时间以平台返回的数据为准。
- **生成速度** 用同一响应的输出 Token 和匹配的时间段计算平均速度。对于进行中的响应，在只有活动信息时，用近期样本估算短窗口速度。收到最终用量和时间戳后，用完成记录校正该请求。缺少可配对的计数或时间时，显示速度不可用。

历史采集和汇总在本机运行，计划只保留统计所需的用量和时间信息。查询账号额度时使用客户端已有的登录状态。

## 技术参考

以下项目提供后端实现思路。

- Antigravity 会话库的读取、请求元数据解析和用量聚合。[Agy Powertools](https://github.com/WhiteBr1ck/agy-powertools)
- Codex 用量事件、累计计数去重、会话分支和压缩用量处理。[ccusage](https://github.com/ccusage/ccusage)
- Codex 本地历史用量的核对和账号额度的读取。[CodexBar](https://github.com/steipete/CodexBar)
- 已完成响应的 Token 与流式耗时配对，以及测速样本的有效性判断。[TokenPulse](https://github.com/zzccchen/token-pulse)
- Antigravity 和 Codex 的实时测速后端，包括会话增量监听、滑动窗口、进行中估算与完成后校正。[Agent Speed](https://github.com/zoefix/agent-speed) · [测量规范](https://github.com/zoefix/agent-speed/blob/main/spec/METRICS.md)
