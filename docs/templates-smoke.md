# 模板冒烟测试（真实模型，2026-11-10）

目的：per-app 模板的提示词此前只有单元测试，这里用真实模型跑一遍。绕过 ASR，直接给转写文本（`run_clip --text … --template … --lang …`），走真实的 `pipeline::run`；「切换输出语言」（中/EN 按钮）走 `generate_output`（`--switch-lang`）。
- 云端：gpt-6-luna（reasoning none），OpenAI。
- 本地：GpuSmall 档的 LLM，Gemma-4-E2B-it Q4_K_M，llama-server b12129，参数 `-ngl 99 -c 8192 --jinja --no-webui -np 1 --cache-ram 0`（同 App）。
- 工具：`tools/template_smoke.py`（跑）、`tools/template_smoke_report.py`（自动检查）、`crates/vprompt-core/examples/run_clip.rs`（新增 `--text/--template/--lang/--switch-lang`）。原始结果在 `target/templates-smoke/*.json`（未入库）。

## 用例

10 条口述，每个模板 2 条；除 agent 外每条再跑一次相反输出语言（`-sw→xx` 行，即中/EN 切换路径）。共 18 行 x 2 个后端。口述文本没有标点（模拟最差的 ASR 输出）。

| id | 模板 | 口述 |
|---|---|---|
| email-1 | email 中文 | 老师您好我是选您数据结构课的学生我想问一下这周五交的作业能不能延期到下周一因为我这周发烧了在医院挂了两天水落了一些进度 |
| email-2 | email 英文 | hi um I wanted to reply to the recruiter about the backend role uh I'm interested and I'm free for a call on Thursday afternoon or anytime Friday could you send me the job description before that |
| piazza-1 | piazza 英文 | so I'm working on homework three question two and my recursive function keeps returning none instead of the list I checked the base case and I added print statements but it only prints once why does it return none |
| piazza-2 | piazza 中文 | 我想问一下今天课上讲的那个快速排序的最坏情况，为什么已经排好序的数组会是最坏情况，是因为 pivot 总是选第一个吗，如果随机选 pivot 还会这样吗 |
| teams-1 | teams 中文 | 嗯跟 Mike 说一下我今天早上会晚十分钟到站会前面的你们先开始 |
| teams-2 | teams 英文 | hey Sarah could you take a look at my pull request when you get a chance it's the one that fixes the login timeout thanks |
| linkedin-1 | linkedin 英文（帖子） | I'm excited to share that I just finished my capstone project a voice to text desktop app built in Rust … I'm grateful to my teammates |
| linkedin-2 | linkedin 中文（私信） | 给 David Chen 发个私信我看到他在做推理引擎的优化我也对这方面很感兴趣想跟他联系一下交流交流 |
| agent-1 / agent-2 | agent（对照） | 帮我看一下 tools 里的 e2e 脚本，改完跑一下测试，有挂的告诉我 / look at the pipeline module and add a retry when the stream fails … |

## 检查项（自动 + 人工）

JSON：管线没有兜底、output 非空（`{clean, output}` 解析成功）。shape：email 有主题行+称呼+正文+落款，piazza 有标题+背景/问题（且没有空小标题），teams 不超过 4 行且无主题/落款，linkedin 非空，agent 有 `##` 结构。lang：输出语言符合要求（CJK 占比）。no-invent：输出里的数字、大写名字在口述里都有（启发式，有误报）。clean：clean 与口述字符重合度 > 0.8。secs：松键到完成的秒数（切换行是单次切换调用的耗时）。本地延迟是服务已预热后的数；冷启动首次请求约 6–7 s。

自动检查有误报，已人工核对：`teams-1-sw→en` 的 "10" 是「十分钟」的翻译，不算编造。

## 最终提示词的结果

### 云端（gpt-6-luna）

| case | JSON | shape | lang | no-invent | clean | secs | flagged |
|---|---|---|---|---|---|---|---|
| email-1 | ok | ok | ok | ok | ok | 1.4 |  |
| email-1-sw→en | ok | ok | ok | ok | ok | 1.5 |  |
| email-2 | ok | ok | ok | ok | ok | 1.2 |  |
| email-2-sw→zh | ok | ok | ok | ok | ok | 1.2 |  |
| piazza-1 | ok | ok | ok | ok | ok | 1.5 |  |
| piazza-1-sw→zh | ok | ok | ok | ok | ok | 1.5 |  |
| piazza-2 | ok | ok | ok | ok | ok | 1.4 |  |
| piazza-2-sw→en | ok | FAIL | ok | ok | ok | 1.3 |  |
| teams-1 | ok | ok | ok | ok | ok | 1.3 |  |
| teams-1-sw→en | ok | ok | ok | FAIL | ok | 0.9 | 10 |
| teams-2 | ok | ok | ok | ok | ok | 0.9 |  |
| teams-2-sw→zh | ok | ok | ok | ok | ok | 0.9 |  |
| linkedin-1 | ok | ok | ok | ok | ok | 1.5 |  |
| linkedin-1-sw→zh | ok | ok | ok | ok | ok | 1.1 |  |
| linkedin-2 | ok | ok | ok | ok | ok | 1.3 |  |
| linkedin-2-sw→en | ok | ok | ok | ok | ok | 0.9 |  |
| agent-1 | ok | ok | ok | ok | ok | 1.2 |  |
| agent-2 | ok | ok | ok | ok | ok | 0.9 |  |

pass all checks: 16/18


### 本地（Gemma-4-E2B，GpuSmall）

| case | JSON | shape | lang | no-invent | clean | secs | flagged |
|---|---|---|---|---|---|---|---|
| email-1 | ok | ok | ok | ok | ok | 1.5 |  |
| email-1-sw→en | ok | ok | ok | ok | ok | 0.9 |  |
| email-2 | ok | ok | ok | ok | ok | 1.1 |  |
| email-2-sw→zh | ok | ok | ok | ok | ok | 0.7 |  |
| piazza-1 | ok | ok | ok | ok | ok | 1.1 |  |
| piazza-1-sw→zh | ok | ok | ok | ok | ok | 0.8 |  |
| piazza-2 | ok | ok | ok | ok | ok | 1.3 |  |
| piazza-2-sw→en | ok | FAIL | ok | ok | ok | 0.8 |  |
| teams-1 | ok | ok | ok | ok | ok | 0.6 |  |
| teams-1-sw→en | ok | ok | ok | ok | ok | 0.4 |  |
| teams-2 | ok | ok | ok | ok | ok | 0.8 |  |
| teams-2-sw→zh | ok | ok | ok | ok | ok | 0.3 |  |
| linkedin-1 | ok | ok | ok | ok | ok | 1.1 |  |
| linkedin-1-sw→zh | ok | ok | ok | ok | ok | 0.6 |  |
| linkedin-2 | ok | ok | ok | ok | ok | 0.9 |  |
| linkedin-2-sw→en | ok | ok | ok | ok | ok | 0.6 |  |
| agent-1 | ok | ok | ok | ok | ok | 1.4 |  |
| agent-2 | ok | ok | ok | ok | ok | 1.6 |  |

pass all checks: 17/18


通过率（自动检查全过 / 18 行）：云端 16/18（人工核对误报后 17/18），本地 17/18。改前：云端 13/18，本地 17/18，但本地改前的问题（格式说明被抄进输出、指令原样保留、「我尝试过的：无」）当时的自动检查看不出来，是人工读输出发现的。

## 示例输出（原样）

云端 email-1（中文）：

```
主题：申请延期提交数据结构课作业

老师，您好：

我是选您数据结构课的学生。我想问一下，这周五交的作业能不能延期到下周一？我这周发烧了，在医院挂了两天水，落了一些进度。

感谢您的理解。

[你的名字]
```

云端 piazza-1（英文）：

```
Why does my recursive function return None instead of the list?

Background
I'm working on Homework 3, Question 2.

What I tried
I checked the base case and added print statements, but it only prints once.

Question
Why does it return None?
```

本地 teams-1（中文；改前是 `跟 Mike 说一下，我今天早上会晚十分钟到站，会前面的你们先开始。`）：

```
Mike，我今天早上会晚十分钟到。站会前面的你们先开始。
```

本地 linkedin-2（中文私信；改前只是把原话改成一段话，没有称呼和落款）：

```
David 你好，

我看到你在做推理引擎的优化，我对这方面很感兴趣，希望能有机会和你交流一下。

期待你的回复。

[你的名字]
```

云端 linkedin-2 切换成英文：

```
Hi David Chen,

I saw that you’re working on inference engine optimization. I’m also very interested in this area and would love to connect and exchange ideas.

Best,
[Your name]
```

## 发现的问题与改动（只改提示词文件和一处解析）

改动文件：`crates/vprompt-core/src/prompt/tpl/{output_zh,output_en,email,piazza,teams,linkedin}.md`、`check/output.rs`。agent 提示词（s4）和 golden 未动，`cargo test --workspace -j2` 全绿（golden_prompt / golden_output 不变）。

| # | 问题（改前） | 后端 | 改动 | 改后 |
|---|---|---|---|---|
| 1 | 中/EN 切换到中文时，英文 clean 仍然输出英文（email-2、teams-2、linkedin-1 三条） | 云端 | `output_zh.md` 写明「**用中文写**，clean 是英文时翻译成中文，意思不增不减」（与 en 版对称） | 3 条都变成中文 |
| 2 | 切换调用偶发双层 JSON：`output` 字段本身是字符串 `{"output":"…"}`，界面会显示成 JSON（同一条连跑 6 次出现 3 次） | 云端 | `check/output.rs`：`unwrap_nested_output`，`parse_output` 和 `postprocess_template` 都会拆一层；加单元测试 | 不再出现 |
| 3 | 格式说明被抄进输出：「一封邮件：」「一篇 Piazza 课程论坛提问：」出现在 output 第一行；email 切换出现主题行中英双写 | 本地 | email/piazza/linkedin 改成带 `<说明>` 占位符的「填空式」格式；`output_*.md` 加规则「不要抄格式说明」「整段都用目标语言」 | 不再抄 |
| 4 | 口述里的指令被当成内容：「跟 Mike 说一下，…」「给 David Chen 发个私信。…」原样保留，没有称呼/落款 | 本地 | `output_*.md` 加规则 4（指令性说法不写进 output，对对方用「你」）；teams 加一个例子；linkedin 私信写明称呼/正文/结尾/落款 | teams-1、linkedin-2 变成直接对人说的话，私信有称呼和落款 |
| 5 | piazza 没有「我尝试过的」时写「我尝试过的：无」；标题被写成「Question」 | 本地 | piazza 写明标题那一行必须有且要具体，缺的段整段省略不写「无」 | 标题正常，不再写「无」 |
| 6 | 第一版填空式 email 让云端把 output 写成 JSON 对象（键为 主题/称呼/正文…） | 云端 | `output_*.md` 加规则 7：output 是纯文本字符串，不嵌套 JSON/字段名 | email 连跑 8 次全部正常 |

没有采用的尝试：在 piazza 里把省略规则写得更具体（「有时也没有背景」），反而让本地模型在主流程里留下空小标题，已撤回。

## 剩余问题

1. （已用代码修复）本地模型的 piazza 中→英切换留下空的 `Background` / `What I tried` 小标题。现在 `check/output.rs::tidy_output` 会确定性地删掉内容为空或只有占位符（`[...]`、`N/A`、`无`、`-`）的小标题（支持 `#`、`**x**`、`x:`、裸小标题，中英文；标题行永不删除；少于两个小标题时不动），在主流程和切换调用里都会执行。复测 piazza-2-sw→en：只剩标题和 Question。自动检查器仍把它标 FAIL，因为它要求出现 Background，口述里确实没有背景，可以接受。
2. （已用代码修复）本地 email 切换成中文时称呼保留 `Hi,`。同一个 `tidy_output` 会把中文输出里开头的纯英文称呼改成中文（Hi/Hello → 你好，名字保留如 `David 你好，`；Dear X → 尊敬的X：），英文输出里的 你好/您好/尊敬的 改成 Hi/Dear。复测 email-2-sw→zh：称呼变成 `你好，`。
3. 已知问题（本次不处理，属 clean 步骤）：本地 clean 对无标点口述的断句不稳（「到站，会前面」「挂了两天，水落了」）。真实 ASR 输出有标点，影响会小。
4. 最终提示词下，云端和本地的输出都能解析成合法 JSON，没有兜底。没有编造事实：占位符 `[你的名字]` / `[Your name]` 正常使用，没有凭空出现的名字、日期或数字。

## 延迟

云端：主流程 0.8–1.8 s，切换 0.8–1.3 s。本地（GPU 小模型，预热后）：主流程 0.6–1.8 s，切换 0.3–0.9 s；冷启动第一条 6–7 s。
