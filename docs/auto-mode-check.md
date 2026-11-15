# auto 模式检查（2026-11-15）

范围：vPrompt 里所有"自动决定"的地方。方法：逐段读代码找问题；在这台机器上只读地实测（打开的窗口都已关掉）；对读代码发现的问题先写一个会失败的测试，修好后再让它通过。每个修复单独提交，分支 `feat/desktop-mvp`，没有 push。

结果：发现并修好 7 个 bug（复审后又补了 3 处：设置恢复、目录遍历上限、站点名优先级），见下文各节的「Bug」。另外有几处是规格本身的边界或风险较低，只记下来没改，见「没改的」和最后的「没能验证」。

---

## 1. 模板自动识别（前台窗口 → agent / email / piazza / teams / linkedin / plain）

**检查了什么**
- 代码：`template/detect.rs`、`title.rs`，以及 `flow.rs` 里按下热键时的流程（先读窗口信息、再识别、再抓上下文）。
- 实测：新加了 `#[ignore]` 探针 `platform::windows::smoke::template_probe_all_windows`，用 EnumWindows 遍历所有可见窗口，打印进程名、标题、识别结果和标题语言。用到的窗口：
  - VS Code → agent；Windows Terminal（包括 `start cmd` 打开的窗口，Win11 默认用 WT 承载）→ agent；Claude 桌面版 → agent。
  - 新版 Teams（`ms-teams.exe`，标题「聊天 | Yang Hongsheng(你) | Microsoft Teams」）→ teams。
  - 记事本 → plain；微信、Chrome 普通网页 → plain。
  - Edge 里打开本地 HTML 页面，`<title>` 仿照真实网站：Gmail、Piazza、LinkedIn、Teams 网页版、Outlook 网页版，识别都对；Edge 多标签页标题（中文界面是「… 和另外 2 个页面 - 个人 - Microsoft​ Edge」）也对。
- 用例构造：零宽字符、10 万字符的超长标题（3 ms）、InPrivate、Firefox 隐私窗口、PWA（没有浏览器后缀）、标题里提到别的应用名、NBSP 分隔符、Chrome 带配置文件后缀、Vivaldi/QQ 浏览器、空标题、读不到窗口（返回默认值，走 plain）。

**没问题的**：进程优先于标题；用户模板最先匹配；少于 3 个字的标题关键词会被忽略；Edge 的配置文件名、「和另外 N 个页面」和零宽字符都能去掉；没有前台窗口或进程名读不到时走 plain，不会崩。

**Bug：中文网页邮箱和 "Yahoo Mail" 这类邮箱识别成 plain**（提交 `95aa6e6`）
- 用户看到的：在「收件箱 - 网易邮箱」、「QQ邮箱 - 收件箱」、「网易邮箱6.0版」、Yahoo Mail、Proton Mail、iCloud Mail 里说话，右栏不是邮件格式，只有清洗版。实测 Edge 里的三个中文邮箱页面都是 plain。
- 原因：规格写的是"标题包含 Gmail、Outlook 或 邮件/Mail"。代码为了避免把 "Mail merge 教程" 误判成邮件，只认整段等于 mail/邮件 的标题段，结果"<品牌> Mail"和"<品牌>邮箱"全都漏掉了。
- 修复：增加一份已知邮箱品牌的名单。标题段是「yahoo/proton/icloud/zoho/aol/gmx/yandex/fastmail + Mail」，或「qq/网易/163/126/新浪/搜狐/阿里/企业…+ 邮箱（可以带版本号，比如 6.0版）」时，判为 email。只是顺带提到"邮箱"的文章标题（比如「怎么修改绑定的邮箱 - 知乎」）仍然是 plain。
- 测试：`template::detect::tests::named_webmail_sites_are_email`。
- 复审后补充（提交 `2646f79`）：标题里同时有明确站点名和邮箱品牌时，原来是邮箱优先，「Yahoo Mail | LinkedIn Help」会被判成 email。现在按这个顺序判断：明确的站点段 → 最后一段是邮箱品牌 → 标题任意位置出现 Piazza/LinkedIn/Teams → 其他段是邮箱品牌。测试补了 QQ音乐、Yahoo Finance 两个反例。

**没改的（规格本身就是这样，或者影响很小）**
- 标题里任何位置出现 Piazza / LinkedIn / Microsoft Teams 就会命中，所以「Microsoft Teams tutorial - YouTube」会识别成 teams，在 Google 搜「linkedin」或「gmail」时，结果页也会被识别成 linkedin 或 email。规格就是"标题包含即可"，代码没有违背。如果要收紧，需要改规格。
- 浏览器名单只有 Chrome、Edge、Firefox、Brave、Arc、Opera（和规格一致）。Vivaldi、360、QQ 浏览器、搜狗里的 Gmail 都会走 plain。
- 设置窗口在前台时按热键：如果之前在别的窗口用过，会沿用那个旧窗口来识别模板，复制后焦点也会回到那个旧窗口。代码注释明确说这是有意的（"overlay or settings"），所以记为设计问题，没有改。

## 2. 非 agent 模板的页面语言，以及 中/EN 切换

**检查了什么**：代码 `page_lang.rs`，以及 flow 里的 press、switch_template、pick_session；实测时把每个窗口的 `title_lang` 都打了出来；另写了 flow 集成测试。

**没问题的**：判断阈值（中文字符 ≥30% 判为 zh；≥3 个英文词且中文 <10% 判为 en）、浏览器后缀、品牌名、邮箱地址都会排除；切换模板时 中/EN 的选择会保留；每次新按热键都会重置。

**Bug：在 agent 栏点了 中/EN 之后，再手动换会话，重跑的结果变回设置里的语言**（提交 `e234da1`）
- 用户看到的：结构化版切到 EN 后，在浮层里换一个会话，新结果又变成中文，但按钮和日志里还写着 en，「上下文」小节的标题也还是英文。
- 原因：`pick_session` 重跑时用的是 `st.lang`（设置里的语言），没有用切换后的语言。
- 修复：如果当前是 agent 模板、并且用户切换过语言，重跑就用切换后的语言。
- 测试：`flow::tests::session_pick_keeps_the_toggled_agent_language`（修之前的失败输出里，system prompt 是「用中文写」）。

**没改的**
- 非浏览器应用的标题里带着应用名，比如「README.txt - Notepad」会被判成 en。对 plain 来说，这只影响本地模式下"假开头"规则用中文还是英文的示例，影响很小。
- Outlook 网页版「Mail - Jane Doe - Outlook」会被判成 en，因为界面词 "Mail" 和用户姓名都被算进去了。这符合"跟随页面"的规则。

## 3. 本地档位 auto（显存检测）

**检查了什么**
- 代码：`local/hardware.rs`，app.rs 里的启动线程，save_settings，TierPicker.tsx。
- 实测：本机的 nvidia-smi 首次运行 577 ms、之后约 80 ms，报告 RTX 3060 Laptop 6144 MiB，auto 选 GpuSmall；手动选 gpu 时退回 GpuSmall 并记录 fell_back，cpu 档照常使用。`#[ignore] local::hardware::tests::real_nvidia_smi`。
- 用 `.cmd` 脚本冒充 nvidia-smi（`run_smi` 改成可以传入程序路径和超时）：8188 判 Gpu、6144 判 GpuSmall、双卡 2048+8192 判 Gpu；`[N/A]`、"No devices were found"、带单位的 "8188 MiB"、空输出、非零退出码、程序不存在，都判 Cpu、不会崩；卡住的程序在超时后被杀掉（500 ms 超时，实测不到 3 s 就返回）。
- 边界：4095/4096/7679/7680 这几个值都已有测试，判断正确。

**Bug：保存设置时，会把"现在跑不了"的档位选择改成 auto**（提交 `492af93`）
- 用户看到的：本来选的是"小显存 GPU"。某次启动时 nvidia-smi 失败（驱动正在更新、外接显卡没插、开机时太慢），这次运行用 CPU，这是对的；但这时只要在设置里改了别的东西（比如热键）再保存，档位选择就被永久改成 auto，GPU 恢复后也回不到用户原来的选择。
- 原因：`save_settings` 发现回退时执行了 `new.local_tier_pref = Auto`，并写进了文件。
- 修复：回退只对这次运行生效，存下来的仍是用户的选择。界面本来就会显示可用的最好档位，所以不受影响。
- 测试：`local::hardware::tests::saving_settings_keeps_an_unrunnable_choice`。

**没改的风险**
- 显存只检测一次，结果缓存到退出（OnceLock）。如果开机自启时 nvidia-smi 恰好超时（5 s），这次运行全程都用 CPU 档，要重启 vPrompt 才会恢复。本机跑得很快，没能复现。
- 启动线程在开头就读取了档位选择，nvidia-smi 返回后才调用 set_tier。如果用户在这几百毫秒内保存了新的档位，旧值会把新值覆盖掉，直到下次启动。窗口极短，没有修。
- 多显卡时只看显存最大的那张，而 llama-server 默认会把模型分到所有卡上。没有多卡机器，没能验证。

## 4. 输出语言 auto（"跟随系统"）

**检查了什么**：`prompt/lang.rs`、`ui_lang.rs`、浮层/设置读 `resolved_lang` 的方式。实测本机 `GetUserDefaultUILanguage` 返回 2052（zh-CN），所以判为 zh。

**没问题的**：en-US、en-GB 等所有英文变体都判为 en；读不到时判为 zh；设置里写了无效值时按 auto 处理；每次都实时读取，改了设置马上生效，浮层每次按热键都会刷新。

**规格边界（没改）**：日文、韩文、德文等系统会输出中文（规格写的是"英文系统输出英文，其他输出中文"）。繁体中文系统输出的是简体提示词。

## 5. 项目目录 auto（"自动（跟随会话）"）和当前会话选择

**检查了什么**：`capture.rs`（热词来源的顺序是：设置里的目录 → 会话的 cwd → 上一个项目；按 cwd 缓存 5 分钟，过期先返回旧值、后台刷新）；`current.rs`（取最近一次用户自己的动作；手动选择 10 分钟内优先）；hook 只记录 startup/resume/clear 的 SessionStart 和 UserPromptSubmit，自动 compact 不算用户动作，这一点是对的。

**Bug：项目目录设成用户主目录或盘符根目录时，会遍历整棵目录树**（提交 `34c4b10`）
- 用户看到的：项目目录选成 `C:\Users\xxx` 或 `E:\` 后，第一次按热键和之后每 5 分钟，后台都会把整个盘扫一遍（文件数没有上限），热词也来自一堆无关文件。
- 原因：会话 cwd 有 `is_project_dir` 检查，会排除主目录和盘符根目录，但设置里的目录绕过了这个检查。
- 修复：设置里的目录也要通过同样的检查；不通过时改用会话 cwd。
- 测试：`capture::tests::a_home_or_drive_root_project_setting_is_not_walked`。

**复审后补充：宽泛目录仍然会被无上限地遍历；主目录的判断只比较字面写法**（提交 `d392821`）
- 用户看到的：会话 cwd 或项目目录是 `C:\Users`、`E:\项目`、`C:\Windows` 这类不是主目录也不是盘符根、但很大的目录时，仍然会整个扫一遍。另外 `C:/Users/u/`、`c:\users\U\.`、`\\?\C:\Users\u`、8.3 短路径（本机 TEMP 就是 `C:\Users\ADAPTA~1\...`）都不会被认成主目录。
- 修复：遍历超过 5000 个文件或 2 秒就停下，保留已经找到的名字，并在 app 里记一条日志（2 秒从 git log 之后开始算）；跳过 AppData、Program Files、ProgramData、`$` 开头的目录、系统 Windows 目录（以里面有 System32 为准，项目自己的 `windows` 模块不受影响）、site-packages、bower_components、Pods。比较前先规范化路径：canonicalize 还原长路径名，统一用反斜杠，去掉 `\\?\` 前缀和结尾的 `\`、`\.`，转小写；主目录的上一级（`C:\Users`）也不算项目。
- 实测（使用默认上限）：`E:\项目` 和 `C:\Users` 在 2.0 s 时触发上限停下，`C:\Windows` 0.9 s 停下，本仓库 0.34 s 走完、没有触发上限。
- 测试：`context::project_vocab::tests::a_broad_folder_walk_stops_at_the_file_cap`、`heavy_system_and_package_folders_are_skipped`、`capture::tests::home_is_recognised_in_any_spelling`；实测用 `#[ignore] live_walk_with_the_default_cap`（通过 `VPROMPT_WALK_DIR` 指定目录）。

**没改的**：会话 cwd 本身没有热词时，会用上一个项目的热词，这是有意的设计。

## 6. 开机自启、单实例、隐藏启动、Claude hook 自动安装

**检查了什么**：lib.rs（单实例插件放在第一个）、`ensure_autostart`、auto-launch 0.6 源码里的 `is_enabled`、`show_settings` 的判断、`auto_install_hooks` / `ensure_installed` / `stage`。实测读取注册表：本机没有 vPrompt 的 Run 项（debug 版不允许写自启），在 HKCU 下建了一个临时测试键来验证读取逻辑，用完已删除。

**Bug：用户在任务管理器里关掉自启，每次启动 vPrompt 又会被打开；exe 换了位置后，自启项一直指向旧路径**（提交 `e9e043b`）
- 用户看到的：①在任务管理器的「启动应用」里禁用 vPrompt，下次打开 vPrompt 又被启用；②重装到别的目录或挪动 exe 之后，开机不再自启，也没有任何提示。
- 原因：插件的 `is_enabled()` 对"任务管理器里已禁用"返回 false，于是启动检查又调用了 `enable()`，而 `enable()` 会把任务管理器的状态改回启用；同时 `is_enabled()` 不检查路径，所以指向旧路径的项被当成"已启用"，不会重写。
- 修复：启动时自己读取 Run 值和 StartupApproved。任务管理器里禁用的保持禁用，只记日志；路径不对就重写；没有这一项就注册（和原来一样）。debug 版不会改正式版的自启项。
- 测试：`settings::tests::autostart_entry_is_repaired_but_a_task_manager_disable_is_respected`；读注册表的实测在 `#[ignore] platform::windows::autostart::tests::reads_run_value_and_task_manager_state`（用临时键，已清理）。

**Bug：引导没做完时，开机自启会把 vPrompt 隐藏启动，热键没有反应，也没有任何窗口说明原因**（提交 `ec32284`）
- 原因：自启项在第一次启动时就注册了，而 `--autostart` 启动时一律不显示窗口；引导没完成时热键本来就不响应。
- 修复：没完成引导时，自启启动也会打开引导窗口；已完成引导的自启启动仍然留在托盘。
- 测试：`settings::tests::unfinished_onboarding_opens_even_on_an_autostart_launch`。

**Bug（设置文件迁移和损坏的字段）：只要有一个字段读不出来，所有设置都会被重置**（提交 `011c2fc`）
- 用户看到的：settings.json 里只要有一个值读不懂（手动改错了、降级后遇到新版本的枚举值、某个字段是 null），启动后就会从头走引导，热键和自定义模板全部丢失，下次保存时原文件还会被覆盖。
- 原因：`load_from` 解析失败时直接返回整份默认值。
- 修复：先严格解析；失败时逐个字段合并，只有读不出来的那个字段用默认值，并记一条日志。
- 测试：`settings::tests::one_bad_field_does_not_reset_the_other_settings`。
- 复审后补充（提交 `0361033`）：
  - `templates` 里只要有一个元素坏了（比如 `"processes":"slack"`），整个数组都会被丢掉；`model_urls`、`license` 里有一个字段坏了，整个对象也会被丢掉。之后启动迁移或任何一次保存，都会把它们从磁盘上抹掉。现在 templates 逐个元素读取，坏的跳过，并在日志里写明序号；嵌套对象逐个字段读取，只有坏的字段用默认值。`LicenseAcceptance` 加了字段默认值，哈希为空时不算已同意。
  - 原来不备份就覆盖：整份文件读不出来（被截断、根不是对象）或者丢掉了字段时，原文件都会被下一次保存覆盖。现在丢弃任何内容之前，先把原文件复制一份为 `settings.json.bad-<毫秒>`，最多保留 3 份；能接受 UTF-8 BOM（记事本保存的文件）；文件被其他程序短暂锁住时会重试读取（约 0.5 s）。
  - 测试：`one_bad_template_drops_only_that_template`（3 个模板坏 1 个，剩 2 个，写回磁盘后仍是 2 个，原文件有备份）、`a_bad_nested_field_defaults_only_that_field`、`unreadable_files_are_kept_before_defaults_are_used`（截断、根是数组、最多 3 份、正常文件不备份）、`a_notepad_bom_is_not_an_error`、`a_briefly_locked_file_is_read_again`。

**没问题的**：hook 安装是幂等的，坏掉的副本会修复，正在被 Claude Code 使用的 exe 不会被替换，Claude 的 settings 是坏 JSON 时只记日志、不覆盖；遵守 `CLAUDE_CONFIG_DIR`；单实例：第二次启动会唤出设置窗口。

**没改的**：第二个实例在单实例插件把它退出之前，已经跑过了 migrate、build_state，还多调用了一次 nvidia-smi，副作用很小。没装 Claude Code 的机器上也会创建 `~/.claude/settings.json`。设置里的"开机自启"开关在用户用任务管理器关掉之后仍显示为开。

---

## 没能验证的
- 以管理员身份运行的窗口能不能读到进程名（需要 UAC，没有测）。按 API 看 `PROCESS_QUERY_LIMITED_INFORMATION` 应该可以；读不到时会走 plain，不会崩。
- Firefox（本机没装）、Chrome 多配置文件时的标题格式（本机只有一个配置文件，标题里没有配置文件名）、旧版 Teams、新版 Outlook（olk）。这些只用构造的标题做了测试。
- Codex 会话：本机 `~/.codex/sessions` 是空的。`codex exec` 这类非交互运行也会写 rollout，可能被当成"用户最近的动作"，没能验证。
- 无头的 `claude -p` 或 Agent SDK 会话如果加载了用户的 hook，也会触发 SessionStart/UserPromptSubmit，从而抢走"当前会话"。按要求没有读真实的 events 文件，所以没有验证。
- 开机时 nvidia-smi 超时、多显卡、没有 NVIDIA 显卡的真机：只用伪造的 nvidia-smi 测过。
- 修好的自启逻辑只在 release 版生效（debug 版不写自启），真实的自启流程没有跑过。

## 测试
- `cargo test --workspace -j2`：全部通过（复审修复后：vprompt 192 个通过、18 个 ignore；vprompt-core 122 个通过、1 个 ignore；其余集成测试都通过）。
- `npm run build` 通过；`npm run tauri build -- --debug --no-bundle` 已重新生成 `target\debug\vprompt.exe`。检查开始时 vPrompt 没有在运行，所以没有结束进程，也没有替你重新启动。
