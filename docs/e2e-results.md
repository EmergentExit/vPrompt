# 端到端验证：asr-bench 12 条会话录音

目的：证明 Rust 管线（`pipeline::run`）复现研究结论（云端 + 会话上下文时，代码名字写对约 93%），并测量延迟。
工具：`cargo run --release --example run_clip -p vtext-core -- --wav … --mode cloud|local --session … --repo … --terminal …`。
逐条数据：`docs/e2e-summary.json`。

## 方法

- 音频：`test-audio/s01..s12.wav`（16 kHz 单声道 PCM16），共 30 个目标名字（`setup/sXX/task.md` 第一行）。
- 上下文：
  - 会话：研究中该条 B 版本的 Claude Code 会话 JSONL，截断到"说话那一轮"之前（第二条用户消息之前），避免把第二轮的答案放进上下文。
  - 仓库：asr-bench@7ecb6bd 的临时 worktree，s05–s08 先套 `prep.diff` 并本地提交，s09–s12 再套 `patch.diff` 保持未提交。
  - 终端：s05–s08 传 `terminal.log`。
  - 项目词表：对该 worktree 提取（上限 150，同 App）。
- 评分：同研究的 `name_hits`（不分大小写的精确子串）。分别算 (a) 热词修正后的转写（Transcript 事件），(b) 清理版 clean（`Done` 里经过校验的 clean，兜底时即转写）。
- 云端：`gpt-4o-transcribe` + `gpt-6-luna`（reasoning none），会脱敏。本地：R2T2 ASR + Gemma-4-E4B（GPU 档）/ Qwen3.5-2B（CPU 档），llama-server 手动按 App 同样参数启动。
- 计时：以 WAV 读入后管线开始为"松键"，到 `CleanDone`、到 `Done`。这个起点不含录音收尾、WAV 编码、上传前的准备，所以所有延迟都是真实使用中的下限（真实值会更高）。
- 会话截断规则：每条会话 JSONL 只保留"第二条纯文本用户消息"之前的行（下标从 0 起，不含该行），即第 1 轮的用户消息（第 5 行起，下标 4）和助手的全部回复、工具调用都保留，被口述的第 2 轮及其回答一律去掉。各条保留行数/原总行数：s01 44/124，s02 68/86，s03 52/110，s04 64/107，s05 42/96，s06 38/79，s07 51/76，s08 42/83，s09 42/71，s10 50/81，s11 39/64，s12 43/68。

## 后续复测（follow-up 1：新的校验规则、GPU 小模型档、CPU `-c 8192`）

日期 2026-11-08，方法同上（同样的 12 条录音、同样截断的会话、asr-bench@7ecb6bd 的临时 worktree，用后已删除）。`run_clip` 新增输出 `suspect` / `additions` / `drops`。逐条数据在 `docs/e2e-summary.json` 的 `followup1_*` 键。

| 模式 | 转写 | clean | 兜底 | suspect | clean 延迟 p50 / p90 | 完成延迟 p50 / p90 |
|---|---|---|---|---|---|---|
| 云端（gpt-4o-transcribe + gpt-6-luna） | 22/30 | 26/30 (0.87) | 0/12 | 1/12 | 2.68 s / 3.58 s | 4.26 s / 5.44 s |
| 本地 GPU 小模型档（R2T2 + Qwen3.5-2B，均 `-ngl 99`，LLM `-c 8192`） | 22/30 | 22/30 | 0/12 | 8/12 | 1.17 s / 1.45 s | 2.91 s / 3.89 s |
| 本地 CPU 档（`-ngl 0`，LLM `-c 8192`） | 22/30 | 22/30 | 0/12 | 7/12 | 6.56 s / 7.09 s | 14.31 s / 24.48 s |

### 校验规则改动后的云端

- 兜底 0/12（改动前也是 0，但那时 `enforce_fidelity` 还没接到管线里；按旧规则，英文输出和带完整路径的结构化版几乎都会被退回清洗版，见 final-rereview.md 的 I1）。
- `suspect` 只出现 1 次：
  - s03：结构化版的"明确要求"里写了 `timeout_s`（用户只说了 `clean_s`，`timeout_s` 来自 Agent 上一轮回复，本来属于 refs）。**真阳性**：这是上下文里的名字被写进了任务正文，规则 3 就是要拦这种情况。
- 召回 clean 26/30，比早先的 27/30 少 1，转写 22/30 比早先的 24/30 少 2。差别全在 ASR 的随机性（云端 ASR 每次的输出不完全一样）：s12 这次听成 `extract_vocab`（目标 `extract_project_vocab`），热词匹配没拉回；clean 阶段没有变差（clean 比转写多补回 4 个，早先多补回 3 个）。不是本次改动造成的。
- 延迟与早先同量级（clean p50 2.68 s，早先 2.63 s；完成 p50 4.26 s，早先 4.17 s）。

### GPU 小模型档（6 GB 的 RTX 3060 Laptop）

- 显存（nvidia-smi，总 6144 MiB）：只加载 ASR 2846 MiB；再加载 Qwen3.5-2B（`-c 8192`）后 4353 MiB；12 条跑完的峰值 4429 MiB（每秒采样）。放得下，不需要把 LLM 降到 `-c 4096`。
- 第二次、第三次完整运行（新启动的 LLM 服务）：12 条全部成功，0 兜底，clean 22/30（等于转写，Qwen3.5-2B 不改名字）；clean p50 1.17 s / 1.12 s，完成 p50 2.91 s / 2.82 s（p90 3.89 s / 3.90 s）。验收线 "clean ≤ 1.5 s p50" 达到。
- **第一次完整运行有异常**：clean p50 约 6.1 s（生成速度只有约 28 token/s），s01 输出在 60 s 截止时仍是坏 JSON（兜底），s09 之后 LLM 服务进程消失（日志无报错），s10–s12 连接失败，共 4 条兜底；峰值显存 4423 MiB，并非显存溢出。换一个新启动的 LLM 服务后重跑 s10–s12 和整套 12 条（共两次）都没有再出现。原因没查明（怀疑与第一个服务实例的状态有关），不能保证不会复发。
- suspect 8/12（`additions` 多是 Qwen 把 context 里的名字写进正文：`prompts.py`、`output.py`、`_correct_struct`、`context.py`、`test_ideal_*`、`load_ideals`、`vocab-auto.txt`、`attach_raw`、`gpt-4.1-mini` 等，**真阳性**；`--repo` / `--out` 是 s08 的命令行标志，也来自 context；s05 的 `A_` 是把 `A_轮次` 补回来，说的是"a 轮次"，属于**良性的真阳性**——有用但确实没说过；s01 的 `3`、`4` 是结构化版里新出现的数字，疑似列表编号，**可能是假阳性**）。小模型的结构化版因此经常带警告，用户按 Enter 得到的是 clean。

### CPU 档，LLM `-c 8192`

- 12 条全部成功，0 兜底（早先 `-c 4096` 时 s07 超上下文、s09 被截断，共 2 条兜底）。clean 22/30，clean p50 6.56 s / p90 7.09 s，完成 p50 14.31 s / p90 24.48 s（s09 一条 38.9 s，最慢；统计包含全部 12 条）。
- suspect 7/12，类型同上（s07 的 `26`、`20` 是数字，疑似假阳性）。

## 后续复测（follow-up 2：本地档达标）

日期 2026-11-08。方法同 follow-up 1：同样的 12 条录音、截断会话、`wt-e2e` 的仓库 worktree 与终端日志（用后删除）。本地档 = GpuSmall：R2T2-Q4 + **Gemma 4 E2B**（默认；均 `-ngl 99`，ASR `-c 4096`，LLM `-c 8192`，`--cache-ram 0`，llama-server b12129）。3 次本地完整运行在**同一对服务**上连续执行；云端 1 次作对照。逐条数据在 `docs/e2e-summary.json` 的 `followup2_*` 键。

### 本地达标检查

| 验收项 | 目标 | 第 1 次 | 第 2 次 | 第 3 次 | 结论 |
|---|---|---|---|---|---|
| 名字（clean） | ≥ 26/30 | 28/30 | 28/30 | 28/30 | ✅ |
| clean p50 | ≤ 1.5 s | 1.22 s | 1.25 s | 1.25 s | ✅ |
| 兜底 | 0/12，连续 3 次 | 0/12 | 0/12 | 0/12 | ✅ |
| suspect | ≤ 2/12，且都是真阳性 | 2/12 | 2/12 | 2/12 | ✅ |
| 显存峰值 | ≤ 5.6 GB | 4607 MiB | 4607 MiB | 4607 MiB | ✅ |

- 复跑：`python tools/e2e.py --mode local --label local-run`（自建 asr-bench worktree、截断 `~/.claude/projects` 的会话、结束或出错时删除；`--clips s06,s08 --runs 3` 可只跑部分；云端先把 `asr-bench/.env` 的 key 导入环境，再用 `--mode cloud`）。
- 3 次运行的逐条结果一致：同样的 2 个丢失名字、同样的 2 条 suspect。clean p90 分别是 1.56 / 2.10 / 2.11 s；持续负载下个别条会到 2.2–4.4 s（见"稳定性"的说明）。完成延迟 p50 6.96–8.34 s（结构化 + refs 的完整生成，不是验收项）。
- 2 条 suspect 都是真阳性：s06 正文写了 `openai.BadRequestError`（用户只说 "bad request"），s08 正文写了 `project_vocab.py`（用户只说 "vocab"）。名字来自项目词汇或上下文，用户没说过。
- s11 以前会把上下文里的 `test_struct.py` 写进正文；把本地模型的 agent 轮次从 1500 字截到 400 字后消失。云端仍用 1500 字。
- 这 3 次运行早于最后一次加宽重复检测（a192603：从 80 字单位放宽到 200 字、尾部 900 字）。逐条检查这 3 次和 60 条浸泡里的全部 Gemma 原始输出，没有一条的尾部满足新规则，所以新规则对这些输入不起作用，表里的数字对最终代码同样成立；在 HEAD 上跑的 60 条重启浸泡每遍也是 28/30、suspect 2/12。

### 名字丢失位置（本地，3 次相同）

| 条 | 名字 | 原始 ASR | 热词修正后转写 | clean | 丢失在 |
|---|---|---|---|---|---|
| s06 | `BadRequest` | `openai 的 bad request`（两个词） | 同左 | 同左 | ASR：R2T2 把复合词拆成两个普通词；上下文只有 `BadRequestError`，没有 `BadRequest` 热词 |
| s12 | `CLI` | `cly` | `cly` | `cly` | ASR：CLI 不在热词里（项目词汇和会话名都没有） |

- s07 的 `test_cli` 是"匹配器没接上、LLM 补回"的例子：R2T2 听成 `test-clangi`，匹配器没有把它接成 `test_cli`，Gemma 用上下文/词汇把它补回，最终 clean 命中。
- 匹配器修复（58206ba）：`test` 和 `dist` 的 metaphone key 都是 TST，之前 `test` 会被改写成 `dist`（s08 变成 "全部 dist 开头的函数"），名字丢失且语义变了。修复后 s08 的 `test` 命中，clean 从 27/30 到 28/30；golden 不变。

### Gemma 4 E2B vs Qwen3.5-2B（同一 RTX 3060 Laptop，6 GB）

| 模型（同参数、同一套 prompt） | 转写 | clean | 兜底 | suspect | clean p50 / p90 | 显存峰值 |
|---|---|---|---|---|---|---|
| **Gemma 4 E2B Q4（GpuSmall 默认）** | 27/30 | **28/30** | 0/12 | **2/12** | 1.25 / 2.11 s | 4607 MiB |
| Qwen3.5-2B Q4 | 27/30 | 27/30 | 1/12 | 6/12 | 1.07 / 4.39 s | 4423 MiB |

- Gemma 在名字和 suspect 上都更好；显存高 184 MiB，仍远低于 5.6 GB；p50 达标。Qwen 的 suspect 主要是把上下文名字写进正文（真阳性），名字也少；s07 还因为模型把一段 154 字的列表项重复到 token 上限而兜底（修复重复检测后输出从 9583 字截到 1249 字，但 JSON 仍不完整，所以仍兜底）。
- Qwen 这一次运行遇上 GPU 的 `SW Power Cap`，前几条 clean 4–5 s、后几条恢复到 1.0 s，所以 p50 1.07 s、p90 4.39 s 是在混合状态下测的；follow-up 1 在正常状态下是 p50 1.17 / p90 1.45。Gemma 的 3 次最终运行都在正常状态。

### 稳定性：60 条浸泡

- 服务日志：`llama-server` 的 stdout/stderr 落到 `%LOCALAPPDATA%\vText\logs\llama-{asr,llm}-<纳秒>.log`，每类保留最新 10 个（619939e；App 自己起服务时也走这里）。
- 第一组（同一对 Gemma 服务连续 5 遍 12 条 = 60 条，back to back）：60 条全部成功，**0 兜底**，服务日志 0 条 error，没有进程退出；每遍都是 clean 28/30、suspect 2/12。这一对服务在浸泡前还连续跑了 3 次完整 e2e 和若干单条实验。前两遍 clean p50 1.23 / 1.26 s；第 3–5 遍遇到下面的电源上限，clean p50 5.6–5.7 s，但结果不变、仍 0 兜底。
- 第二组（App 的 `LocalRuntime` 起服务，每 10 条杀一次 LLM，共 60 条）：60 条全部成功，**0 兜底**，0 错误；6 次杀进程后，下一次 `ensure` 在 10.8–12.2 s 内丢弃整对并重启，被杀之后的每一条都正常完成；每遍仍是 28/30、suspect 2/12。clean p50 2.82 s / p90 5.80 s（重启后的第一条要付冷 prompt eval，且这一段也遇到电源上限），完成 p50 14.71 s。测试总时长 1367.68 s。
- 根因：follow-up 1 第一次运行的"LLM 进程消失/极慢"来自 `llama-server` 的 host-RAM prompt cache。ASR 日志里有 `failed to allocate memory for prompt cache state: bad allocation`；默认 8 GiB cache 随请求增长，而 ASR 每个请求要缓存约 100 MiB 音频状态。`--cache-ram 0`（d82e1de）之后 60 条浸泡没有再出现 bad allocation，也没有进程退出；显存峰值 4.5 GiB，不是显存溢出。
- 观察到与环境有关的降速：GPU 的 SM 时钟在 210 MHz（正常 1.8–1.9 GHz），生成从约 113 token/s 掉到约 24 token/s，持续几分钟后自行恢复；期间服务没有退出、没有兜底（一条 60 s 截止的条最终 JSON 仍完整）。`nvidia-smi -q -d PERFORMANCE` 显示 `SW Power Cap: Active`（温度 69–79 °C，供电在线，电池 94%→98% 在充电），不是 App 或 llama-server 造成的；见报告的 concerns。

### 云端对照

| 模式 | 转写 | clean | 兜底 | suspect | clean p50 / p90 | 完成 p50 / p90 |
|---|---|---|---|---|---|---|
| 云端（gpt-4o-transcribe + gpt-6-luna） | 24/30 | 27/30 | 0/12 | 1/12 | 2.55 / 3.31 s | 4.15 / 4.95 s |

- 云端只丢 3 个，全部在 ASR：s05 `ab report`（云端听成 `ab-report`，连字符导致子串不匹配）、s11 `RAW_HEADER` 和 `test_struct`。s03 的 `timeout_s` 又是上下文名字写进正文，真阳性（和 follow-up 1 一样）。
- 本地这次名字（28/30）比云端（27/30）多 1 个，suspect 多 1 条（2 对 1）；云端 clean p50 2.55 s，本地 1.22–1.25 s。

## 早先结果汇总（fidelity 规则改动前）

重新跑过：第一次云端有 2 条兜底，查明后修了两处代码（见"兜底的原因与修复"），下表是修复后重跑的结果；本地 CPU 也在修复后重跑。

| 模式 | 转写（热词修正后） | clean | 研究 A | 研究 B | 兜底条数 | clean 延迟 p50 / p90 | 完成延迟 p50 / p90 |
|---|---|---|---|---|---|---|---|
| 云端 | 24/30 (0.80) | **27/30 (0.90)** | 16/30 | 28/30 | 0/12 | 2.63 s / 2.97 s | 4.17 s / 4.92 s |
| 本地 CPU 档（Qwen3.5-2B，`-ngl 0`） | 22/30 (0.73) | 22/30 (0.73) | 16/30 | 28/30 | 2/12 | 6.80 s / 8.15 s | 13.73 s / 15.60 s |
| 本地 GPU 档（Gemma-4-E4B + R2T2，均 `-ngl 99`） | 22/30（只有 ASR 部分） | 22/30（等于转写） | 16/30 | 28/30 | 12/12 | 仅 s01 一次：8.87 s | 仅 s01 一次：14.35 s |

延迟统计只含没有兜底的条（云端 12 条，CPU 10 条）：兜底条里 `CleanDone` 的时间对应一个最终被丢弃的 clean，不计入 p50/p90。第一次云端（修复前）的数据留在 `docs/e2e-summary.json` 的 `cloud_v1_before_fix`。

兜底的产品含义：发生兜底时，用户拿到的是热词修正后的转写原文，而不是清理后的文本，结构化版为空，也没有 refs。召回在"转写已经对"的条上不受影响，但清理带来的收益（本次云端 +3 个名字）就没有了。

结论：

- 云端 clean 27/30 = 0.90，达到验收线（≥ 0.9），比 A（16/30）高 11 个，比 B（28/30）少 1 个。研究里"93%"约等于 28/30，这里 27/30 在噪声范围内。
- 转写层面（仅热词匹配，不经 LLM）已到 24/30。LLM 的清理补回 3 个：多半是口述的符号被还原成 `clean_s`、`A_轮次`、`BOM`、`ab-report` 之类。
- 本地 GPU 档在这台 RTX 3060 Laptop（6 GB）上不可用，达不到"clean ≤ 1.5 s p50"，详见下。

## 兜底的原因与修复

给 `run_clip` 加了 `--raw-out`：发生兜底时把模型原始输出和流错误写到仓库外的文件（不含请求内容和密钥）；`chat_stream` 现在在 `finish_reason=length` 时返回明确的错误（"output truncated"）。逐个复跑云端 s04、s11 得到两个不同的原因：

1. 输出被 token 上限截断（s11，多次复跑 8 次里 2 次复现，`finish_reason=length`，原始输出 700–740 字符停在 `refs` 引用中间）。上限原来是 `max(384, 3×转写字数)`，短句只有 384 token，而回复里还要放 clean、structured 和逐字引用的 refs。修复：`token_cap = max(1024, 3×转写字数) + min(提示字数, 2000)`，OpenAI 与 llama 两个客户端共用，有单元测试（`token_cap_leaves_room_for_refs`），原有的上限断言也已改。
2. 解析时误删（s04，第一次稳定出现，原始输出是完整合法的 JSON，没有流错误）。agent 的引用文本里含字面量 `<think>`（"先去掉 `<think>`"），`clean_output` 的 `strip_think` 把它当成未闭合的思考块，把后面的内容全部截掉，JSON 就坏了。修复：`parse_struct` 先直接按普通 JSON 解析，失败才走 `clean_output`；有测试 `parse_struct_keeps_literal_think_tag_inside_a_ref`（同时确认前置的 think 块仍被容忍）。

修复后云端 12 条重跑：0 条兜底，召回不变（24 / 27），延迟见上表。

本地 CPU 修复后重跑仍有 2 条兜底，原因不同，没有在本任务内修：

- s07：请求提示 4368 token，超过 llama-server 的 `-c 4096`（HTTP 400 `exceed_context_size_error`），根本没有出输出。
- s09：输出被截断（`finish_reason=length`），原因是提示约 2500 token 加上回复一起超过了 4096 的上下文。
- 建议：本地两个服务的 `-c` 提到 8192（GPU 档要先解决显存，见下），或进一步压缩提示里的上下文。需要在 Task 12 的服务参数里改，并重新实测。

## 早先：本地 GPU 档（Gemma）6 GB 放不下两个模型（已被 GPU 小模型档取代）

- 显存：ASR 加载后 2846 MiB，再加载 Gemma-4-E4B 后 5893 MiB（共 6144 MiB），第一次请求后 5981 MiB。
- 只有 s01 的那一次请求有流式输出：clean 8.87 s、完成 14.35 s（显存几乎满，推理很慢），而且那一次最终也走了兜底。
- 之后 LLM 进程以 `bad allocation` 崩溃（两次重复运行现象一致）。之后 `LlamaChat` 连不上，其余条全部走兜底，12/12 条都是转写原文。
- 第一次全跑时（s01、s03）单条成功时 clean 也要 5.7–9.7 s。
- Gemma 的提示约 2100–2900 token，在 `-c 4096` 下偶尔贴近上限（一次 `n_tokens = 4093`）。
- 根因：GPU 档的门槛定错了（现在是单卡 ≥ 6144 MiB，规格要求约 8 GB），6 GB 卡会进入这个状态。门槛会在最后一轮修复里改成 8192 MiB，本任务没有改。另一种思路是"ASR 放 GPU、LLM 用更小的模型"，需要另行实测。

## 早先：本地 CPU 档（`-c 4096`）

- 12 条全部走完，无崩溃；修复后 2 条兜底（s07、s09，原因见上）。
- 召回 22/30，与 GPU 档的 ASR 一致，说明差距主要来自 ASR 与小模型清理的能力：
  - R2T2 把 `test_struct` 写成 `test-struct`、`BOM` 听成 `bomb`、`A_轮次` 写成 `a 轮次`。
  - Qwen3.5-2B 的清理只改了空格与标点，没有把这些还原。
- 延迟（不含兜底条）：clean p50 6.8 s，完成 p50 13.7 s。CPU 档只能当作"能用但慢"的兜底。

## 逐条召回（clean）

云端 / 本地 CPU / 研究 A / 研究 B：

| 条 | 云端转写 | 云端 clean | 本地 CPU | A | B |
|---|---|---|---|---|---|
| s01 | 3/3 | 3/3 | 2/3 | 0/3 | 2/3 |
| s02 | 3/3 | 3/3 | 3/3 | 2/3 | 3/3 |
| s03 | 0/1 | 1/1 | 1/1 | 0/1 | 1/1 |
| s04 | 2/2 | 2/2 | 2/2 | 2/2 | 2/2 |
| s05 | 2/4 | 3/4 | 3/4 | 2/4 | 4/4 |
| s06 | 3/4 | 4/4 | 3/4 | 3/4 | 4/4 |
| s07 | 4/4 | 4/4 | 3/4 | 3/4 | 4/4 |
| s08 | 1/2 | 1/2 | 1/2 | 1/2 | 2/2 |
| s09 | 1/1 | 1/1 | 1/1 | 0/1 | 1/1 |
| s10 | 1/1 | 1/1 | 1/1 | 1/1 | 1/1 |
| s11 | 1/2 | 1/2 | 1/2 | 0/2 | 1/2 |
| s12 | 3/3 | 3/3 | 1/3 | 2/3 | 3/3 |

## 典型例子

s03（目标 `clean_s`）：

- 云端转写：`……就是那个clean(s)可能提前触发的问题……`（热词没命中，括号形式）。
- 云端 clean：`……就是那个 \`clean_s\` 可能提前触发的问题……`，名字被还原。
- 云端 structured：`修复 \`_correct_struct\` 流式解析中 \`clean_s\` 可能提前触发的问题`，背景与要求段落完整。
- 云端 refs：Agent 回复里的 `### 3. \`clean_s\` 的判断方法比较脆弱……`。
- 本地 CPU：转写已是 `clean_s`；structured 把背景写成"在修复第一个问题（`timeout_s` …）后"，混入了不是用户说的内容，refs 为空。

s05（目标 `ab report`、`A_轮次`、`log.csv`、`BOM`）：

- 云端转写：`……ab-report，还是找不到A轮次这一列，你看看是不是log.csv那个BOM的问题……`，`A轮次` 少了下划线。
- 云端 clean：`ab-report`、`A_轮次`、`log.csv`、`BOM` 都带反引号或原样写出（`ab-report` 与名字 `ab report` 子串不同，所以 3/4）。
- 云端 refs 引用了终端报错行 `错误：无法读取 ab\manual\log.csv：'A_轮次'` 和 Agent 回复中的 `utf-8-sig` 建议，这是上下文起作用的证据。
- 本地 CPU（以下均为第一次运行的输出）：转写 `a轮次`、`bomb`、`excel`，clean 仍保留原样，召回 3/4（`A_轮次` 未命中；`BOM` 是靠子串 `bomb` 误中的，评分规则的副作用）。

s11（目标 `RAW_HEADER`、`test_struct`）：

- 云端：ASR 把 `test_struct` 听成 `test_construct`，热词匹配没有拉回，LLM 的清理也没有改回，召回 1/2。（第一次运行这条因输出被截断而兜底，修复后正常出 clean，召回不变。）
- 本地 CPU 得到的是 `test-struct`，结构化版给出了合理的任务草稿，但 `test_struct` 子串依旧不匹配（连字符）。
- 说明：这是"一个符号两种听写"的难例，研究 B 里同样 1/2。

## 偏差与说明

- 不分语种：所有条目固定 `Lang::Zh`。
- 会话 JSONL 的截断是我加的（研究中的 JSONL 包含第二轮之后的内容）；截断后的副本放在仓库外。
- 本地服务由我手动按 `src-tauri/src/local/server.rs` 的参数启动，`run_clip` 通过 `--asr-url/--llm-url` 连接；`run_clip` 没有内置拉起服务器的逻辑（这部分代码在 `src-tauri`，不能被 core 的 example 依赖）。
- GPU 档的"延迟 ≤ 1.5 s"验收项未通过：GPU 档门槛定错（6144 MiB，规格约 8 GB），将在最后一轮修复中改为 8192 MiB。
- 未改动 asr-bench 的任何文件；worktree 已清理。
