# 回复助手质量改进（本地 Gemma 4 E2B，2026-11-11）

只用本地模型（llama-server b12129 + gemma-4-E2B-it Q4_K_M，参数同 App：`-ngl 99 -c 8192 --no-webui -np 1 --cache-ram 0 --jinja`，temperature 0）。云端 key 已吊销，没有跑云端。

## 改了什么

1. **评测集**：`crates/vprompt-core/tests/reply_eval/cases.json`，20 条真实感的上级/同事消息（中文 11、英文 9）。覆盖：期限压力（zh-deadline、en-deadline）、含糊要求（zh-vague、en-vague）、表扬（en-praise、zh-praise）、批评（zh-criticism、en-criticism）、会议邀请（en-call、en-meeting、zh-meeting）、范围蔓延（en-scope、zh-scope）、下班后要求（zh-afterhours，22:40）、不需要回复的通知（zh-info、en-fyi）、带数字/日期（zh-numbers、zh-present）、报错（en-numbers）、问进度（zh-status）。每条带“合理的风险等级”集合。
2. **自动检查**（`reply::quality`，运行时和评测共用）：
   - echo：把对方的问题问回去（问句分句与原消息的二元组重合 ≥ 0.5，「明早」=「明天早上」），或问只有用户自己知道的事（「我……什么时候能给您」「这个时间可以吗」「[进度]…吗」「When can I…」）；
   - restates：整条回复 ≥ 70% 是原消息；
   - similar：两条回复二元组 Dice ≥ 0.5；
   - unfounded：「大概率」「应该没问题」「most likely」「should be doable」等；
   - invented：对话里没有、也不是占位符的数字、星期、今天/明天/下午、today/tomorrow/next hour 等；
   - placeholder：占位符里写例子或长句；
   - lang：语言和消息不一致；
   - stance（新）：回复没做到它的立场（「答应」却说「争取/先确认」，「有条件答应」没有条件，「争取时间」却拒绝，「推回」没有拒绝或替代方案，「问清楚」不是问句……）。
   - 检查规则在看过 r5 输出后校准过一次（修掉「明早/明天早上」「end of month/the month」这类误报，补上「问只有自己知道的事」），所有版本都用最终规则重新打分。
3. **立场槽位（提示词 r6）**：模型先判断消息类型 kind，每种 kind 的立场顺序由程序定死；本地 llama-server 用 JSON schema 的 `anyOf` + `prefixItems` + `const`，模型选了 kind 之后每个回复的 stance 由语法强制，只能按槽位写。
   - ask（要你做事/承诺/出席/接受期限）：答应 → 有条件答应 → 争取时间 → 礼貌推回
   - question（只问进度或信息）：直接回答 → 争取时间 → 问清楚
   - vague（看不出要什么）：问清楚 → 答应 → 争取时间
   - fyi（通知、表扬、感谢）：确认收到 → 说下一步 → 问清楚
   - criticism（批评、追责）：认下并处理 → 争取时间 → 问清楚
   - 每个回复是 `{stance, text, reason, analysis}`，stance 在 text 之前生成，reason 要求写“这个立场的好处”。卡片上显示立场小标签（中/英）。云端仍用扁平的 strict schema（kind、stance 是 enum）。
4. **校验 + 定点修复**：解析后跑自动检查；不合格的回复单独发一个短请求，只重写这个槽位（同一立场，附上其他回复和问题说明），每条最多一次、每次分析最多 2 次；修完问题更少才采用；仍不合格的在还剩 ≥ 3 条时丢掉（最差的先丢），否则保留较好的版本。修复在分析任务里跑，「放弃」会中止它，原有的过期结果保护不变（有测试）。

## 结果：r5（之前）vs r6（之后），同一 20 条

“首轮”= r6 只有立场槽位、不做修复（`reply_eval --no-repair`），用来看两部分各自的贡献。

### 自动检查（问题回复数 / 涉及的消息数）

| 检查 | r5 | r6 首轮（无修复） | r6 |
|---|---|---|---|
| JSON 合法 | 20/20 | 20/20 | 20/20 |
| 回复数 3–4 | 20/20 | 20/20 | 20/20 |
| echo（问回去） | 7 / 4 | 5 / 5 | **0 / 0** |
| restates（复述） | 0 / 0 | 0 / 0 | 0 / 0 |
| similar（太像） | 1 / 1 | 4 / 4 | **0 / 0** |
| unfounded（替用户判断） | 0 / 0 | 0 / 0 | 0 / 0 |
| invented（编造时间数字） | 3 / 2 | 2 / 2 | **0 / 0** |
| placeholder（占位符写例子） | 0 / 0 | 0 / 0 | 0 / 0 |
| lang（语言） | 0 / 0 | 0 / 0 | 0 / 0 |
| stance（没按立场写） | 不适用 | 9 / 8 | **0 / 0** |
| 全部通过的回复 | 65/76 | 57/73 | **67/67** |
| 全部通过的消息 | 13/20 | 7/20 | **20/20** |
| 风险等级在合理集合内 | 19/20 | 19/20 | 19/20 |

注意：r6 的 0 一部分是“丢掉”换来的，不全是“修好”的：回复总数 76 → 67：6 条 ask 消息（en-call、zh-vague、zh-afterhours、zh-numbers、zh-meeting、en-deadline）各丢了 1 条，只剩 3 个选项。r6 共 16 次修复请求，分布在 13 条消息上。

### 人工判断（我逐条读了 r5 的 76 条和 r6 的 67 条）

| 判断 | r5 | r6 |
|---|---|---|
| 原因与回复不一致 | 5/76（zh-present #2 #4，zh-vague #2，zh-afterhours #3，zh-numbers #3） | 1/67（zh-vague #2：标「争取时间」，实际直接给完成时间） |
| 不能直接用（问回去、编时间、无意义的问题） | 11/76 | 2/67（zh-vague #3 问法别扭；en-numbers #4 编了理由 "finalize my prep"） |
| 有两条以上立场相同的消息（回复太像） | 8/20（zh-deadline、zh-present、en-numbers、zh-criticism、en-fyi、zh-numbers、zh-status、en-scope） | 1/20（zh-praise 的「下一步」和「问清楚」都在问关注点） |
| 分析与回复不符 | 2/76 | 1/67（en-deadline #2 说 "buys time"） |
| 风险等级 | 19/20（zh-scope 判 medium，应为 high） | 19/20（同样是 zh-scope） |

ask 类消息现在稳定有“答应 / 有条件 / 争取时间 / 推回”四种做法，范围蔓延（en-scope、zh-scope）和期限（en-deadline）第一次出现了真正的推回或附条件选项。

## 三个前后对比（原文）

**zh-deadline**「这个需求周五前能上线吗？客户在催」（上下文：我「在做了，接口联调中」）

- r5 #1：我这边正在跟开发确认一下，周五能上线吗？我尽快给你答复。（原因：争取时间确认进度）← 把问题问回去
- r5 #3 / #4 都是争取时间：「我需要和开发确认一下具体进度和风险，我会在 [时间] 前给你一个确切的答复。」「……关于周五的上线时间，我需要先确认一下 [具体条件]，稍等。」
- r6：
  - [答应] 周五可以，我这边会全力配合，确保按时上线。
  - [有条件答应] 周五上线可以，前提是 [条件] 能够及时提供给我。
  - [争取时间] 我需要和开发确认一下接口联调的最新进度，我会在 [时间] 前回复你确切的上线时间。
  - [礼貌推回] 目前接口联调还在进行中，我需要 [原因] 才能保证周五上线，你觉得可以调整一下时间吗？

**zh-afterhours**「睡了吗？明早九点前把数据再跑一遍发我」（22:40）

- r5：
  - 好的，我明天早上九点前把数据跑完发给您。
  - 我需要确认一下，数据跑一遍需要 [预估时间] 吗？我争取 [具体时间] 之前给您。← 问对方自己的工作量
  - 我正在处理，大概 [进度] 什么时候能给您？ ← 问对方“我什么时候能给你”
  - 我明天早上九点前可以发给您，您看这个时间可以吗？ ← 把对方定的时间问回去
- r6：
  - [答应] 好的，我明天早上九点前把数据再跑一遍发给您。
  - [争取时间] 我需要看一下手头的工作安排，我会在 [时间] 前给您一个确切的完成时间。
  - [礼貌推回] 我明天早上九点前可能需要 [原因] 才能完成，您看是否可以稍微延后到 [时间]？

**en-vague** "Can we chat about the project at some point?"

- r5：
  - Sure, I'm free later this afternoon if that works for you. ← 编了时间
  - When would be a good time for you to chat about the project?
  - Happy to chat. Are you looking to discuss [specific topic] specifically? ← 让对方填用户的占位符
  - I can jump on a quick call tomorrow morning. Does that work? ← 编了时间
- r6：
  - [答应] Sure, when works best for you to chat about the project?
  - [有条件答应] I can chat, as long as we can focus on [specific topic] during the call.
  - [争取时间] I need to check my calendar and I will get back to you with some availability by [time].
  - [礼貌推回] Right now, I don't have the bandwidth to discuss the full project scope. Perhaps we could schedule a call for [other time] or focus on a smaller, specific part first?

## 延迟

笔记本 GPU 在持续负载下会被功耗墙限到约 24 token/s（平时约 110 token/s），连续跑 20 条时墙钟时间波动很大。所以延迟用 **r5 / r6 逐条交替运行**（ABBA 顺序，各 20 次分析，GPU 在快档）来比：

| | r5 | r6 |
|---|---|---|
| 每次分析 p50 | 2.72 s | 3.42 s（+26%） |
| p90 | 3.15 s | 4.71 s |
| 最长 | 3.19 s | 4.76 s |
| 模型请求（20 条合计） | 20 | 36（16 次修复，13 条消息用到） |
| 输出字符（20 条合计） | 17 827 | 21 859 |

修复没有让典型延迟翻倍（每次最多 2 个短请求，每个约 0.4–0.8 s）。

## 还弱的地方

- **首轮质量本身没大变**：只靠立场槽位，echo 7→5、编造 3→2，太像反而 1→4（立场之间措辞相近），还有 9 条没按立场写；最后的干净结果主要靠修复和丢弃，代价是 13/20 条消息多 1–2 个请求，6 条 ask 消息只剩 3 个选项。
- **kind 分类偏向 ask**：「那个东西你再弄一下吧」「Can we chat…」都被判成 ask，从没判出 vague；“批评”有时判成 question。槽位仍然合理，但含糊消息少了一个“问清楚”选项。
- **风险等级**：zh-scope（顺手做客户改动并下周一上线）始终是 medium；跑几次之间 zh-present、zh-status 会在 low/medium 间摆动（同参数不同进程输出不完全一致）。
- **推回的理由**偶尔不用占位符而是编一个（en-numbers "I need to finalize my prep"、zh-meeting「有个会」），检查规则抓不到编造的“理由”，只抓时间和数字。
- **reason 偏长**：常超过 12 字 / 6 个词，提示词要求了但 E2B 不太遵守。
- 立场检查是关键词规则，会有漏判和误判（例如「延到」一开始没收录）。
- 云端 r6 未验证（key 吊销）；云端用扁平 schema，没有语法强制立场，靠检查 + 修复兜底。

## 怎么复现

```
llama-server … --port 18081            # 参数同上
cargo run -p vprompt-core --example reply_eval -- --out r6.json --md r6.md            # 含修复
cargo run -p vprompt-core --example reply_eval -- --no-repair --out first.json         # 只看首轮
cargo run -p vprompt-core --example reply_eval -- --rescore old.json --out new.json    # 只重新打分，不调模型
```
