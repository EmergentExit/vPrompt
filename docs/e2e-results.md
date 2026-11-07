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
- 计时：以 WAV 读入后管线开始为"松键"，到 `CleanDone`、到 `Done`。

## 结果汇总

| 模式 | 转写（热词修正后） | clean | 研究 A | 研究 B | clean 延迟 p50 / p90 | 完成延迟 p50 / p90 |
|---|---|---|---|---|---|---|
| 云端 | 24/30 (0.80) | **27/30 (0.90)** | 16/30 | 28/30 | 2.82 s / 4.17 s | 4.16 s / 5.54 s |
| 本地 CPU 档（Qwen3.5-2B，`-ngl 0`） | 22/30 (0.73) | 22/30 (0.73) | 16/30 | 28/30 | 7.87 s / 8.70 s（11 条有值） | 14.63 s / 17.58 s |
| 本地 GPU 档（Gemma-4-E4B + R2T2，均 `-ngl 99`） | 22/30（ASR 部分，LLM 崩溃后全部兜底） | 同左（兜底=转写） | 16/30 | 28/30 | 无法测量（见下） | 无法测量 |

结论：

- 云端 clean 27/30 = 0.90，达到验收线（≥ 0.9），比 A（16/30）高 11 个，比 B（28/30）少 1 个。研究里"93%"约等于 28/30，这里 27/30 在噪声范围内。
- 转写层面（仅热词匹配，不经 LLM）已到 24/30。LLM 的清理补回 3 个：多半是口述的符号被还原成 `clean_s`、`A_轮次`、`BOM`、`ab-report` 之类。
- 本地 GPU 档在这台 RTX 3060 Laptop（6 GB）上不可用，达不到"clean ≤ 1.5 s p50"，详见下。

## 本地 GPU 档：6 GB 放不下两个模型

- 显存：ASR 加载后 2846 MiB，再加载 Gemma-4-E4B 后 5893 MiB（共 6144 MiB），第一次请求后 5981 MiB。
- 第一条（s01）能跑完，但 clean 8.9 s、完成 14.3 s（显存几乎满，推理明显变慢）。
- 第二条请求起 LLM 进程以 `bad allocation` 崩溃（重复两次，现象一致；日志在第一次运行的 `llm.log`）。之后 `LlamaChat` 连不上，管线走兜底：12 条的 `Done` 都带 `BadJson` 兜底（含 s01，它的 LLM 输出未通过校验），clean = 转写，structured 为空模板。这是兜底路径正常工作，不是 bug。
- 第一轮（s01、s03）单条 LLM 成功时 clean 也要 5.7–9.7 s。
- 顺带：Gemma 的提示约 2100–2900 token，在 `-c 4096` 下偶尔接近上限（一次 `n_tokens = 4093`）。
- 建议：
  - GPU 档门槛（现在是单卡 ≥ 6144 MiB）不够，6 GB 卡会掉进这个坑。选择 GPU 档至少需要约 8 GB，或改成"ASR 放 GPU、LLM 用更小的模型（如 Gemma-4-E2B / Qwen3.5-4B）"。
  - 另一个办法是降低 `-c`/改用更小的量化。
  - 这些都需要重新实测，我没有在本任务内改动 Task 12 的档位逻辑。

## 本地 CPU 档

- 12 条全部走完，无崩溃；仅 s07、s09 两条 LLM 输出 JSON 无效，走 `BadJson` 兜底（clean=转写）。
- 召回 22/30，与 GPU 档的 ASR 一致，说明差距主要来自 ASR 与小模型清理的能力：
  - R2T2 把 `test_struct` 写成 `test-struct`、`BOM` 听成 `bomb`、`A_轮次` 写成 `a 轮次`。
  - Qwen3.5-2B 的清理只改了空格与标点，没有把这些还原。
- 延迟：ASR 约 3.8 s（中位），clean p50 7.9 s，完成 p50 14.6 s。CPU 档只能当作"能用但慢"的兜底。

## 云端失败 / 兜底

- s04、s11 两条 `Done` 为 `BadJson` 兜底（LLM 返回的结构化 JSON 校验不过），clean 取转写。召回不受影响（s04 的名字已在转写里；s11 缺的 `test_struct` 本来就被 ASR 听成 `test_construct`）。
- 其余 10 条全部正常出 clean / structured / refs。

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
- 本地 CPU：转写 `a轮次`、`bomb`、`excel`，clean 仍保留原样，召回 3/4（`A_轮次` 未命中；`BOM` 是靠子串 `bomb` 误中的，评分规则的副作用）。

s11（目标 `RAW_HEADER`、`test_struct`）：

- 云端：ASR 把 `test_struct` 听成 `test_construct`，热词匹配没有拉回，LLM 输出校验失败走兜底，所以 clean = 转写，召回 1/2。
- 本地 CPU 得到的是 `test-struct`，结构化版给出了合理的任务草稿，但 `test_struct` 子串依旧不匹配（连字符）。
- 说明：这是"一个符号两种听写"的难例，研究 B 里同样 1/2。

## 偏差与说明

- 不分语种：所有条目固定 `Lang::Zh`。
- 会话 JSONL 的截断是我加的（研究中的 JSONL 包含第二轮之后的内容）；截断后的副本放在仓库外。
- 本地服务由我手动按 `src-tauri/src/local/server.rs` 的参数启动，`run_clip` 通过 `--asr-url/--llm-url` 连接；`run_clip` 没有内置拉起服务器的逻辑（这部分代码在 `src-tauri`，不能被 core 的 example 依赖）。
- GPU 档的"延迟 ≤ 1.5 s"验收项未通过，原因是显存不足而非代码问题。
- 未改动 asr-bench 的任何文件；worktree 已清理。
