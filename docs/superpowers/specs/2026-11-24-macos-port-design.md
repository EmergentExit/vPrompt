# vPrompt macOS 版移植设计

日期：2026-11-24。和用户在对话里确定。基于 `2026-11-07-desktop-mvp-design.md`、`2026-11-10-templates-design.md`、`2026-11-11-reply-assistant-design.md`、`2026-11-16-pick-then-speak-design.md`。

## 这是什么、为什么做

vPrompt 已在 Windows 上跑通：选模板、按住空格说话、清洗版/模板版、确认后自动粘贴到原窗口光标处，以及 Teams 回复助手。大部分目标用户用的是 Mac（多数是 M 芯片），所以要出 Mac 版，功能和 Windows 版一致。

测试路径（用户的决定）：用户先在开发机上测，测完把安装包交给有 Mac 的人测。用户没有 Apple Silicon 的 Mac，也没有 Apple 开发者账号，原则是**尽量不花钱**。

## 目标

1. Mac 上的完整功能和 Windows 一致：模板选择 → 空格录音 → 两个版本 → Cmd+V 粘贴回原窗口；回复助手（Ctrl+Option+R）；云端和本地两种模式；Claude Code hook。
2. 平台层每个 trait 都有 macOS 实现，`default_platform()` 在 Mac 上返回它。
3. 开发期间重新编译不用重新授权辅助功能/麦克风；测试者装新版本也不用重新授权。
4. 在这台 Intel 机器上编出 universal（x86_64 + aarch64）的 `.app` / `.dmg`。

## 不做

- Apple 开发者账号、公证（notarization）、Mac App Store。留好替换证书 + 公证的位置，以后再做。
- 自动更新。
- 随 App 打包 llama-server（M 芯片用户用 `brew install llama.cpp`，见下文）。
- Teams 在 Mac 上的 AX 聊天读取的**完整**实现：没人陪测，先保证“选中文字”兜底可用；AX 读取只做只读探针和骨架（见 ChatReader）。
- 付费 CI、租云 Mac。

## 反目标（技术上能用也算失败）

- **弄坏 Windows 版。** Mac 代码全部在 `#[cfg(target_os = "macos")]` 后面；共享代码的改动必须让 Windows 行为字节级不变。Windows 版是否完好由用户回 Windows 机器跑 `cargo test --workspace` 和冒烟测试确认（这台机器上 `cargo check --target x86_64-pc-windows-msvc` 跑不了：`ring` 的构建脚本需要 MSVC C 编译器和 Windows SDK）。
- **往不该打字的地方发按键。** `paste_into` 只在目标确实在前台、修饰键已松开、不在安全输入状态时发 Cmd+V，否则只复制并提示。
- **每次重编都要重新授权**，或者授权丢了也不告诉用户（热键按了没反应）。
- **API Key 落盘或进日志**：Mac 上 Key 只放钥匙串。
- 窗口标题、消息正文、剪贴板内容进日志（与 Windows 相同的隐私规则）。

## 约束和机器事实

- 开发机是 **VMware 虚拟机里的 macOS 15.8.3**（Intel i7-12700H 宿主，6 核，8 GB，VMware SVGA 显卡，**没有 Metal**，1024×768）。用户叫它“黑苹果”。
  - 能测：AX、CGEvent、NSPasteboard、NSWorkspace、权限流程、签名、浮窗焦点、CPU 档 llama-server、录音（取决于 VMware 是否把宿主麦克风传进来，要实测）。
  - 测不了：Metal 档位、Apple Silicon 真机行为、真实 GPU 显存判断。
- Homebrew 不再支持 Intel Mac；工具链用官方预编译包装在 `~/.local` 和 `~/.cargo`。
- 用户界面文字一律中英两份；代码注释英文。

## 方案（已选 A）

考虑过三种在 Rust 里调 macOS 接口的方式：

| 方案 | 做法 | 取舍 |
|---|---|---|
| **A（选定）** | 纯 Rust，`objc2` 系列 crate：`objc2-app-kit`、`objc2-foundation`、`objc2-core-graphics`、`objc2-application-services`（AX）、`objc2-metal` 等 | 和 Windows 用 `windows` crate 同一写法；进程内调用，毫秒级；Tauri 本来就依赖 objc2；交叉编译 aarch64 只换 target。代价是 `unsafe` 和 Obj-C 接口写起来啰嗦。 |
| B | Swift 写辅助库，Rust 走 C ABI | Swift 里 AX/AppKit 最顺手；但构建要加 swiftc，Intel 上交叉编 arm64 Swift 更麻烦，fake 测试跨两种语言，破坏“全 Rust + React”。 |
| C | 主要靠 osascript/AppleScript | 代码最少；每次 100–300 ms（每次热键都要读前台窗口），每个目标 App 要额外“自动化”权限，脆弱。只适合当终端读取的兜底。 |

用户选了 A。终端读取以 AX 为主、AppleScript 兜底。

## 代码结构

- `src-tauri/src/platform/macos/`，模块和 `windows/` 一一对应：`mod.rs`（`default_platform()`）、`focus.rs`、`keys.rs`、`clipboard_store.rs`、`clipboard.rs`、`credentials.rs`、`terminal_ax.rs`、`chat_ax.rs`、`autostart.rs`、`dialog.rs`、`watchdog.rs`（子进程跟随退出）、`ui_lang.rs`、`permissions.rs`（辅助功能/麦克风状态与引导）、`ax.rs`（AX 公共小工具）。
- `platform/mod.rs`：`#[cfg(target_os = "macos")] pub mod macos; pub use macos::default_platform;`，`ui_langid` / `tie_child_to_app` / `child_tied_to_app` 增加 macOS 分支。
- **调用方里直接写了 `platform::windows::…` 的 5 处**改成走平台无关的入口：
  - `app.rs:250` 自启读取 → `platform::autostart::entry()`（两平台各自实现）；
  - `app.rs:1077` 录音器 → `CpalRecorder` 本身跨平台（cpal 在 Mac 用 CoreAudio），把 `audio.rs` 挪到 `platform/` 公共位置或由 `platform::recorder_factory()` 返回；
  - `app.rs:1120` `WinFocus` → `default_platform()` 多给一个 `Focus` 实例（或 `Platform` 提供 `focus_factory`）；
  - `app.rs:1019` 关窗对话框 → `platform::dialog::ask_close()`；
  - `app.rs:72` `w.hwnd()` → `owns_window` 改为比较平台句柄（Mac：本进程 pid，见下文 WindowHandle）。
  - `migrate.rs` 的 vText → vPrompt 迁移只在 Windows 有意义（Mac 上没有旧版），Mac 上整个迁移为空操作。
- **Cargo.toml**：`windows` 依赖挪进 `[target.'cfg(windows)'.dependencies]`；`keyring` 拆成两个 target 段（Windows `windows-native`，Mac `apple-native`）；objc2 系列放进 `[target.'cfg(target_os = "macos")'.dependencies]`。Windows 段依赖集合不变。

## 路径（`paths` 模块，core 和 app 共用）

现状：设置、日志、模型、hook、事件文件的位置都从 `APPDATA` / `LOCALAPPDATA` 环境变量拼，Mac 上没有这两个变量，`lib.rs:30` 会直接 panic。

- 在 `vprompt-core` 里加 `paths`：`config_dir()`、`data_dir()`、`logs_dir()`。
  - Windows：`%APPDATA%\vPrompt`、`%LOCALAPPDATA%\vPrompt`、`%LOCALAPPDATA%\vPrompt\logs`——**和现在完全相同**。
  - macOS：三者都在 `~/Library/Application Support/vPrompt`（日志在其下 `logs/`）。这是用户指定的位置；不用 `~/Library/Logs` 是为了只有一个文件夹。（我的决定）
- 现有的 `*_from(env…)` 纯函数保留（测试在用），只把“取环境变量”那一层换成 `paths`。`VPROMPT_SETTINGS`、`VPROMPT_EVENTS`、`CLAUDE_CONFIG_DIR`、`CODEX_HOME` 覆盖规则不变。
- 主目录：`USERPROFILE` 之外再看 `HOME`（`capture.rs:151`、`app.rs:522` 目前只看 `USERPROFILE`）。
- 事件文件 `agent-events.jsonl`：hook（写）和 App（读）都用 `paths::data_dir()`，Mac 上是 `~/Library/Application Support/vPrompt/agent-events.jsonl`。

## Claude Code hook 在 .app 里的路径

- Tauri `externalBin` 会把 sidecar 放到 `vPrompt.app/Contents/MacOS/vprompt-claude-hook`（去掉 triple 后缀）。
- 和 Windows 一样，启动时复制到稳定位置再注册：`~/Library/Application Support/vPrompt/bin/vprompt-hook`。路径里有空格，`hook_install::command_for` 已经用双引号包住，Claude Code 在 Mac 上用 shell 执行，没问题；要加测试覆盖带空格的路径。
- `hookbin.rs`：
  - 文件名按平台：Windows 保持 `.exe`，Mac 无后缀。
  - `is_exe` 目前检查 `MZ` 头；Mac 改为检查 Mach-O 魔数（`feedfacf` / `cffaedfe` / universal 的 `cafebabe`）并且可执行位为真。
  - 复制后保留可执行权限（`0o755`）。复制不破坏签名（签名在文件内）。
- `tools/build-hook.mjs`：Mac 无扩展名（已处理）；**universal 构建**时 Tauri 期望 `vprompt-claude-hook-universal-apple-darwin`，脚本要分别编 x86_64 和 aarch64 再用 `lipo` 合并。
- 已知测试问题：`hook_install::tests::reregister_moves_hooks_to_the_new_folder` 断言 `!raw.contains("old")`，而 Mac 临时目录 `/var/folders/…` 里正好有 “old”。改成比较完整的旧路径字符串，测试意图不变。

## 平台层：每个 trait 的 macOS 实现

### WindowHandle 在 Mac 上的含义

Mac 没有全局 HWND。`WindowHandle(isize)` 在 Mac 上编码为**前台 App 的 pid**（低 32 位）加该 App 当时焦点窗口的 `CGWindowID`（高 32 位，读不到为 0）。恢复焦点和粘贴只需要 pid；`CGWindowID` 用来判断“回来的是不是同一个窗口”和按窗口读终端。`owns_window(h)` = pid 等于本进程 pid。

### Focus

- `foreground()`：`NSWorkspace.sharedWorkspace.frontmostApplication` 取 pid；`AXUIElementCreateApplication(pid)` 的 `kAXFocusedWindowAttribute` 再用 `_AXUIElementGetWindow` 取 `CGWindowID`（私有但稳定、广泛使用；拿不到就 0）。
- `window_info(h)`：
  - `process`：`NSRunningApplication.executableURL` 的文件名（不随系统语言变化，例如 `Terminal`、`iTerm2`、`Google Chrome`、`Microsoft Teams`）。
  - `title`：AX `kAXFocusedWindow` 的 `kAXTitleAttribute`。**需要辅助功能权限**；没有权限时标题为空，模板识别按进程名走，浏览器网页类模板会退回 plain，并在设置页显示“需要辅助功能权限”。不用 `CGWindowListCopyWindowInfo` 读标题，因为那要“屏幕录制”权限。
- `restore(h)`：`NSRunningApplication(processIdentifier:).activate(options: [])`（macOS 14+ 的协作式激活：我们自己是当前活动 App 时把激活让给对方，会被允许）；再用 AX 把 `CGWindowID` 对应窗口 `kAXRaiseAction`，并设为 `kAXMain`。最小化的窗口先 `kAXMinimized = false`。尽力而为，失败忽略。
- `paste_into(h)`：
  1. 最多等 300 ms，直到前台 App 的 pid 等于 h 的 pid；否则 `NotForeground`。
  2. `IsSecureEventInputEnabled()` 为真 → **`SecureInput`**（新的 `PasteOutcome`，见下文）。这对应 Windows 的“管理员窗口”：密码框、开了“安全键盘输入”的终端，系统会吞掉合成按键。
  3. 最多等 500 ms，直到 `CGEventSourceFlagsState(kCGEventSourceStateHIDSystemState)` 里 Cmd/Ctrl/Option/Shift 都松开；还按着 → `KeysHeld`。
  4. 再确认一次前台 pid；用 `CGEventCreateKeyboardEvent`（`kVK_ANSI_V` = 9，flags = `kCGEventFlagMaskCommand`）发 Cmd 按下、V 按下、V 抬起、Cmd 抬起，`CGEventPost(kCGHIDEventTap)`。
  5. 没有辅助功能权限时 `CGEventPost` 静默失败，所以先用 `AXIsProcessTrusted()` 检查，没有权限 → **`NoPermission`**（新的 `PasteOutcome`）。
  6. 成功 → `Pasted`。

### PasteOutcome 调整

- 现有：`Pasted`、`NotForeground`、`Elevated`、`KeysHeld`。新增 **`SecureInput`** 和 **`NoPermission`**，只有 Mac 会返回；Windows 代码路径不变。
- UI 状态文字（中 / 英）：
  - `SecureInput` → `已复制；目标窗口开着安全输入（密码框或终端的“安全键盘输入”），请自己按 ⌘V` / `Copied; that window has Secure Input on (a password field or the terminal's Secure Keyboard Entry), press ⌘V yourself`
  - `NoPermission` → `已复制；vPrompt 没有辅助功能权限，请自己按 ⌘V（设置里可以打开权限）` / `Copied; vPrompt lacks Accessibility permission, press ⌘V yourself (grant it in Settings)`
  - Mac 上已有文案里的 “Ctrl+V” 显示为 “⌘V”（按平台选文案）。
- 序列化名：`secure_input`、`no_permission`。

### Keys

- `release_modifiers(max)`：等 `CGEventSourceFlagsState` 里四个修饰键都松开，最多 `max`；超时后对仍按着的修饰键各发一个合成抬起事件（与 Windows 语义相同）。
- `send_copy()`：Cmd+C，同样的 CGEvent 序列（`kVK_ANSI_C` = 8）。同样要求辅助功能权限。

### Clipboard 与 ClipboardStore

- `Clipboard::set_text`：继续用 `arboard`（跨平台，Mac 用 NSPasteboard）。
- `ClipboardStore`：
  - `sequence()` → `NSPasteboard.generalPasteboard.changeCount`。
  - `snapshot()`：遍历 `pasteboardItems`，每个 item 的每个 type 读 `dataForType:`，保存为 (item 序号, type 字符串, 字节)。超过总大小上限（和 Windows 同一个常量）就返回 `Err`，不覆盖剪贴板。
  - `restore()`：`clearContents`，按 item 重建 `NSPasteboardItem` 并 `setData:forType:`，再 `writeObjects:`。
  - `text()` → `stringForType: NSPasteboardTypeString`。
  - 需要把 `ClipboardSnapshot` 从 `Vec<(u32, Vec<u8>)>` 改成能装字符串类型和多 item 的形状。做法：`ClipboardSnapshot { formats: Vec<(ClipFormat, Vec<u8>)> }`，`ClipFormat` 在 Windows 上就是现在的 `u32`，在 Mac 上是 `(u32 item 序号, String uti)`——用 `#[cfg]` 定义的类型别名，Windows 的代码和 `selection.rs` 测试不变。（我的决定；实现时如果别名让测试代码难写，可以改成 enum，但 Windows 行为必须不变）
  - 隐私：剪贴板内容不进日志（同 Windows）。

### Credentials

`keyring` 3 的 `apple-native` 特性，service 名和 Windows 相同（`vPrompt`）。Mac 上没有 vText 旧条目，不做迁移。测试用 service `vPrompt-test`（`#[ignore]` 实测，和 Windows 的 `credentials_roundtrip_test_service` 对应）。

### TerminalReader（Terminal.app、iTerm2）

- 识别：前台 App 的 bundle id 是 `com.apple.Terminal` 或 `com.googlecode.iterm2`。
- 主路径 AX：焦点窗口里找 role 为 `AXTextArea` 的元素，读 `kAXValueAttribute`，取最后 `max_lines` 行（复用 `last_lines`）。Terminal.app 的 AX 文本区就是当前标签页的缓冲区；iTerm2 也暴露 `AXTextArea`。
- `terminal_text_of(h)`：按 h 的 pid + `CGWindowID` 找到那个窗口（浮窗在前台时用）。
- 兜底 AppleScript（只在 AX 读不到时）：Terminal `contents of selected tab of front window`，iTerm2 `contents of current session of current window`。会触发一次“自动化”权限弹窗，用户拒绝就返回 None。整个读取有 1 s 超时。
- 其他终端（Warp、WezTerm、Alacritty、Ghostty、VS Code 内置终端）：读不到就跳过，不报错（与 Windows 对非 WT 终端的处理相同）。

### ChatReader（Teams）

- 新版 Teams 在 Mac 上是 `com.microsoft.teams2`（进程 `MSTeams` / 显示名 Microsoft Teams）。
- 这一版：`read_chat` 先尝试 AX 读消息列表（Teams 是 Electron/WebView2→WKWebView，AX 树里有 `AXWebArea`），**只有在能可靠认出消息列表时才返回**，否则 None，流程走选中文字兜底（Cmd+C → 读剪贴板 → 恢复）。
- 解析复用 core 里现有的 `ChatSnapshot` 结构：把 AX 节点映射成和 UIA 节点同样的 (depth, role, name, class, id) 序列。
- 加一个 `#[ignore]` 只读探针 `teams_ax_probe`：打印 Teams 窗口的 AX 树结构（节点数、角色），**不打印消息正文**，**绝不向 Teams 发任何按键或输入**。用户有空时可以自己开着 Teams 跑一次把结果给我们，再决定要不要把 AX 读取做完整。
- 回复助手热键的提示文案在 Mac 上显示 `⌃⌥R`。

### 开机自启

- 继续用 `tauri-plugin-autostart`，`lib.rs` 已经配置为 `MacosLauncher::LaunchAgent`：写 `~/Library/LaunchAgents/vPrompt.plist`。不用 `SMAppService`：它对没公证、不在 `/Applications` 的 App 不可靠，且需要更高的系统版本。（我的决定）
- `autostart::entry()` 的 Mac 实现：读 plist 的 `ProgramArguments[0]`，路径不对就重写（与 Windows “路径不对就重写”一致）。
- “用户在系统设置 → 登录项里关掉了后台项目”在 Mac 上没有公开接口可读，所以 `disabled` 恒为 false；文档里记下这个差异：用户在系统设置里关掉的话，系统本身会阻止它运行，我们重写 plist 不会把它重新打开。
- debug 版不写自启（沿用 `autostart_supported(cfg!(debug_assertions))`）。

### 界面语言

`ui_lang::ui_langid()` 的 Mac 实现：`NSLocale.preferredLanguages` 第一项，`zh*` → `0x04`（LANG_CHINESE），`en*` → `0x09`（LANG_ENGLISH），其他按主语言代码映射到对应 LANGID 主值；读不到 → None（与 Windows 读不到时相同，按 zh 处理）。保持“英文系统输出英文，其他输出中文”的规则不变。

### 子进程跟随 App 退出（替代 Job Object）

Mac 没有 kill-on-close 的 Job Object。做法（我的决定）：
- **看门狗模式**：`tie_child_to_app(child)` 启动一个极小的看门狗进程——就是 vPrompt 自己的可执行文件加参数 `--watchdog <app_pid> <child_pid>`（在 `main.rs` 最开头判断，不初始化 Tauri）。看门狗用 `kqueue` 的 `EVFILT_PROC` + `NOTE_EXIT` 同时监视 App 和子进程：App 先退出（包括崩溃、被 kill -9）→ 看门狗 `SIGTERM` 子进程，2 s 后还在就 `SIGKILL`，然后自己退出；子进程先退出 → 看门狗直接退出。
- 另加一层保险：子进程 pid 写进 `data_dir()/llama-server.pids`；启动时清理文件里仍在运行、且可执行文件路径确实是 llama-server 的进程（先核对路径，防止 pid 复用误杀）。
- `child_tied_to_app` 在 Mac 上 = 看门狗进程仍在运行且监视着这个 pid。
- 关闭 App 时的正常路径（`Drop` 杀子进程）保持不变。

### 本地模型档位（Metal + 统一内存）

- `hardware.rs` 的 Mac 实现不调 nvidia-smi，而是：
  - `MTLCreateSystemDefaultDevice()`；拿不到（如这台虚拟机）→ `Cpu`。
  - Apple Silicon（`hasUnifiedMemory == true`）：用 `recommendedMaxWorkingSetSize` 当“显存”，套用现有阈值（≥ 7680 MiB → `Gpu`，≥ 4096 MiB → `GpuSmall`，否则 `Cpu`）。8 GB 内存的 M1 一般给 ~5.3 GB → `GpuSmall`；16 GB → `Gpu`。
  - Intel Mac：一律 `Cpu`（Intel/AMD 显卡上 llama.cpp 的 Metal 后端不可靠）。
  - 检测是进程内调用、很快，但仍沿用现有的缓存和“回退只对本次运行生效”的规则。
- 为了能测，判断逻辑写成纯函数 `tier_from_metal(Option<MetalInfo>)`，用假的 `MetalInfo` 做单元测试（和 Windows 用假 nvidia-smi 的思路相同）。

### llama-server 从哪来

- 和 Windows 一样：设置里的 `server_dir` 优先。
- 新增：`server_dir` 为空时，依次查找 `/opt/homebrew/bin/llama-server`（M 芯片 Homebrew）、`/usr/local/bin/llama-server`、`~/.local/bin/llama-server`、`PATH`。找到就用，并在设置页显示实际路径。
- 设置页/引导的说明文字（Mac）：`本地模式需要 llama.cpp：在终端运行 brew install llama.cpp` / `Local mode needs llama.cpp: run brew install llama.cpp in Terminal`。
- 启动时不弹 Dock 图标、不弹终端窗口（Mac 上 `Command` 默认就不会开窗口，不需要 Windows 的 `CREATE_NO_WINDOW`）。

## macOS 特有的事情

### App 形态

- 托盘 App，不在 Dock 显示：`Info.plist` 设 `LSUIElement = true`（Tauri：`ActivationPolicy::Accessory`）。设置窗口和引导窗口照样能打开、能输入。
- 菜单栏托盘图标用模板图（单色，自动适配深浅色）。

### 权限引导

- **麦克风**：`Info.plist` 加 `NSMicrophoneUsageDescription`（中英：`vPrompt 需要麦克风来把你说的话转成文字。` / `vPrompt uses the microphone to turn your speech into text.`）。第一次录音（或引导页试录）时系统弹窗。用 `AVCaptureDevice.authorizationStatus(for: .audio)` 检测状态；被拒绝时在浮窗和设置里显示“去系统设置打开麦克风”并提供按钮，打开 `x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone`。
- **辅助功能**：读标题、读终端、粘贴、Cmd+C 都要。
  - 引导页新增一步“允许辅助功能”：说明为什么要、按钮调用 `AXIsProcessTrustedWithOptions({kAXTrustedCheckOptionPrompt: true})`（系统会把 vPrompt 加进列表并弹提示）并打开 `x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility`；页面每秒轮询 `AXIsProcessTrusted()`，打开后自动进入下一步。
  - 允许跳过：不给权限也能用，只是不自动粘贴（`NoPermission`）、浏览器网页模板识别不了、读不到终端。
  - 运行中权限被收回：每次热键时检查，设置页顶部显示提示。
- **自动化（AppleScript）**：只在终端读取兜底时才会弹，不在引导里主动要。
- Windows 上没有这些步骤，引导页按平台显示。

### 签名：固定的自签名证书

问题：ad-hoc 签名的 App 每次重编，`cdhash` 都变，系统（TCC）把它当成新 App，辅助功能权限要重新给。

- 用一个**自签名的代码签名证书** “vPrompt Dev”（RSA 2048，扩展用途 codeSigning，有效期 10 年），放在开发机的登录钥匙串里，并设为“代码签名始终信任”。TCC 对非 Apple 根证书的签名，按“bundle id + 证书叶子哈希”生成指定要求（designated requirement），只要证书不换，重编后权限仍然有效。
- 仓库里加脚本 `tools/macos/create-dev-cert.sh`：用系统自带的 `openssl` 生成证书和私钥 → 打包 p12 → `security import` 进登录钥匙串（`-T /usr/bin/codesign`）→ `security add-trusted-cert -p codeSign`。导入/信任这两步会弹系统密码框，由用户自己输入。脚本幂等：证书已存在就退出。**私钥和 p12 不进仓库**；脚本把 p12 备份到 `~/Documents/vPrompt-signing/`（权限 600），并提醒用户自己另存一份——证书丢了，测试者就得重新授权。
- `tauri.conf.json` 的 `bundle.macOS.signingIdentity = "vPrompt Dev"`；同时设 `hardenedRuntime: false`（不公证就不需要；开着反而要额外 entitlements）。
- 开发时也要用打成 `.app` 的版本测权限相关功能（`npm run tauri build -- --debug --bundles app`），因为直接 `cargo run` 的裸二进制没有 bundle id，权限会算到启动它的终端头上。
- 测试者那边：同一张证书签的新版本，权限也会保留。第一次打开会被 Gatekeeper 拦（没公证），安装说明里写清楚：“系统设置 → 隐私与安全性 → 仍要打开”。macOS 15 起右键“打开”已经绕不过去了，只能走这一步。
- 以后有了开发者账号：把 `signingIdentity` 换成 Developer ID，打开 hardened runtime，加公证，其他不用改。

### 默认热键

- 在开发机上读了系统快捷键（`com.apple.symbolichotkeys`）：用空格的只有 Ctrl+Space（切换输入法）、Ctrl+Option+Space、Cmd+Space（Spotlight）、Cmd+Option+Space（访达搜索）。**Ctrl+Shift+Space 没有系统冲突**，保持为默认值。
- 已知应用级冲突：JetBrains IDE 的 Mac 键位里 Ctrl+Shift+Space 是“智能补全”——Windows 键位里也是同一个，所以行为和 Windows 一致，不另做处理。
- 回复助手 Ctrl+Option+R 没有系统冲突。
- 热键注册用 `tauri-plugin-global-shortcut`（Mac 上是 Carbon `RegisterEventHotKey`），**不需要辅助功能权限**，支持按下/松开事件。设置页热键显示改成 Mac 符号（⌃⇧Space、⌃⌥R）。

### 模板识别加 Mac 进程名

`window_info` 在 Mac 上给出可执行文件名。`detect.rs` 的名单增加（小写比较，和 Windows 名单放在一起，因为名字不会冲突）：
- agent：`terminal`、`iterm2`、`code`、`electron`（旧版 VS Code 的可执行文件名，实测确认后再决定要不要留）、`code - insiders`、`cursor`、`windsurf`、`zed`、`warp`、`wezterm-gui`、`alacritty`、`ghostty`、`kitty`、`tabby`、`hyper`、`sublime_text`、`xcode`、`claude`、`codex`，JetBrains 的 Mac 可执行文件名（`idea`、`pycharm`、`webstorm`、`clion`、`goland`、`rider`、`rustrover`、`phpstorm`、`rubymine`、`datagrip`、`fleet`，大多已在名单里）。
- email：`microsoft outlook`；teams：`msteams`、`microsoft teams`。
- 浏览器：`google chrome`、`microsoft edge`、`firefox`、`brave browser`、`arc`、`opera`、`safari`（新增）。Mac 上 AX 读到的浏览器窗口标题**不带**“ - Google Chrome”后缀，现有 `page_segments` 处理没有后缀的标题没有问题，加测试覆盖。
- 实际的可执行文件名要在开发机上用探针核对一遍（`#[ignore] template_probe_all_windows` 的 Mac 版：遍历 `NSWorkspace.runningApplications`，打印可执行文件名、bundle id、识别结果，不打印标题正文）。装不了的 App（Teams、Outlook、Cursor 等）用名单 + 构造用例测试。

### 浮窗：置顶、抢焦点、还焦点

- `alwaysOnTop` 在 Mac 上用 `NSFloatingWindowLevel`；为了在全屏 App 上也能显示，浮窗设置 `collectionBehavior` 包含 `canJoinAllSpaces | fullScreenAuxiliary`。
- 抢焦点：`picking` 阶段浮窗必须收到空格。Accessory App 的 `set_focus()` 之前先 `NSApp.activate()`（macOS 14+ 的 `activate` 在用户刚按了我们的全局热键时会被允许）。实测验证；如果 macOS 15 拒绝激活，退路是把浮窗改成 `NSPanel` + `nonactivatingPanel`（不激活 App 也能成为 key window，原 App 保持活动，还焦点更自然），这需要在运行时替换窗口类，作为实现时的备选。（我的决定：先试简单的 activate）
- 还焦点：`restore(h)` → `paste_into(h)` → 隐藏浮窗，顺序和 Windows 一样。我们是活动 App 时把激活让给原 App 会被允许。
- 浮窗隐藏后要 `NSApp.hide` 或 `deactivate`，避免 vPrompt 留着成为活动 App 却没有可见窗口。

### 关窗对话框

Windows 用原生对话框（带“记住选择”复选框）。Mac 用 `NSAlert` 加 `showsSuppressionButton`（就是“记住选择”），按钮：隐藏到菜单栏 / 退出 / 取消。在主线程运行，作为窗口的 sheet。

### 不能弄坏 Windows 版

- 所有 Mac 代码在 `#[cfg(target_os = "macos")]` 后面；共享代码改动（`paths`、`PasteOutcome`、`ClipboardSnapshot` 类型别名、hookbin 文件名、detect 名单、调用方的 5 处）都要有 Windows 下行为不变的测试。
- 这台机器上：`cargo check --target x86_64-pc-windows-msvc` 跑不了（`ring` 需要 MSVC C 编译器）。不装 `cargo-xwin`（要下载微软 SDK，算第三方代码，而且只能 check 不能跑测试）。
- 做法：每完成一个阶段，推送 `feat/macos`，用户在 Windows 机器上 `git pull` 后跑 `cargo test --workspace -j2`、`npm run build`、`npm run tauri build -- --debug --no-bundle` 和一次冒烟测试，把结果告诉我。
- 可选（免费额度内）：GitHub Actions 加一个手动触发的 `windows-latest` job 只跑 `cargo test --workspace`。Windows runner 按 2 倍计费，约 $0.016/分钟。（默认不加，用户要再加）

### 芯片：编出 aarch64 和 universal

- 这台 Intel 机器已装 `aarch64-apple-darwin` target；CLT 自带的 macOS SDK 包含 arm64，可以直接交叉编译和链接。
- 打包：`npm run tauri build -- --target universal-apple-darwin`，产出 universal `.app` 和 `.dmg`。`build-hook.mjs` 要支持 universal（见上文）。
- 验证 arm64 产物：`lipo -info`、`file` 确认两种架构都在；`codesign -dv --verbose=4` 确认签名身份是 vPrompt Dev。
- **真机测试计划**（没有 M 芯片 Mac）：
  1. 在开发机上用 x86_64 切片做全部交互测试（AX、粘贴、剪贴板、焦点、权限、签名、录音、CPU 档本地模型）。这些接口在两种芯片上行为相同。
  2. GitHub Actions `macos-latest`（M 芯片）手动触发：`cargo test --workspace`，加一个不需要权限的启动冒烟测试（以 `--smoke-exit` 参数启动 App，初始化到托盘就退出，检查日志里没有 panic）。设 `timeout-minutes: 20`，开 cargo 缓存。只在发测试版前跑。私有仓库约 $0.062/分钟，每月免费额度约 190 分钟 macOS，按每次 5–12 分钟算，每月几次都在免费额度内。
  3. 交给有 Mac 的测试者：附一页中英安装和测试清单（Gatekeeper 放行、两个权限、热键、粘贴到 TextEdit、本地模式 `brew install llama.cpp` 后的 Metal 档位、回复助手），让他们把 `~/Library/Application Support/vPrompt/logs/app.log` 发回来（日志里没有正文和标题）。

## 测试

- **单元测试（fake）**：每个平台模块的纯逻辑部分写成可注入的函数，用 fake 测：
  - `paste_into` 的判断顺序（前台 pid、安全输入、修饰键、权限）——把系统调用包在一个小 trait 里，测试用 fake。
  - WindowHandle 编码/解码、`owns_window`。
  - ClipboardSnapshot 的大小上限、多 item 往返（fake 剪贴板）。
  - `tier_from_metal` 的各种输入。
  - LaunchAgent plist 路径修复（临时目录）。
  - `paths` 在两平台的结果（Windows 分支用 `*_from` 纯函数测）。
  - hookbin：Mach-O 魔数、带空格路径、复制后可执行位。
  - detect：Mac 进程名、不带浏览器后缀的标题。
  - 看门狗：用测试二进制自己当“App”和“子进程”，杀掉“App”后子进程在 3 s 内退出。
  - `ui_langid` 的语言代码映射（纯函数）。
- **测试隔离**：不碰真实的 `~/.claude/settings.json`，用临时目录或 `VPROMPT_SETTINGS`；钥匙串测试用 `vPrompt-test` service。
- **真机实测（`#[ignore]`，在开发机上手动跑）**：前台窗口信息、焦点往返、剪贴板快照往返、钥匙串往返、终端读取、模板探针、粘贴探针。
- **冒烟测试**（每完成一块就做）：编出签名的 `.app` → 启动 → 看日志 → 实际操作。规矩：模拟按键只打到**我自己打开的 TextEdit 窗口**，每次按键前确认它在最前面；**不往 Teams 输入或发送任何东西**。

## 交付顺序（大致，具体在计划里拆）

1. 编译通过：Cargo 依赖分平台、`paths`、调用方 5 处、`default_platform()` 的 Mac 骨架（全部方法先返回安全的默认值），App 能在 Mac 上启动到托盘。
2. 签名证书脚本 + `.app` 打包 + Info.plist（麦克风说明、LSUIElement）。
3. Focus / Keys / 粘贴 / 权限引导。
4. ClipboardStore + 选中文字兜底（回复助手可用）。
5. Credentials、界面语言、自启、关窗对话框、看门狗。
6. 终端读取、模板名单、本地档位、llama-server 查找。
7. Teams AX 探针（只读）。
8. universal 打包、CI 工作流、测试者安装说明。

## 留给实现时决定

- objc2 系列 crate 的具体版本（选和 Tauri 当前依赖兼容的版本，避免一个依赖树里出现两套 objc2）。
- `ClipFormat` 用类型别名还是 enum（前提：Windows 行为不变）。
- 浮窗抢焦点如果 `activate` 不够用，是否换成 NSPanel。
- 终端 AppleScript 兜底的超时值。
- `electron` 是否保留在 agent 名单里（取决于实测的 VS Code 可执行文件名）。
- 探针和冒烟测试的具体脚本形式。
