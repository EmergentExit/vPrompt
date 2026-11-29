# vPrompt macOS 测试指南

按热键打开窗口，选好模板，按住空格说话，得到给编程 Agent 用的提示词。这是测试版，下面是安装和要测的内容。

## 安装

1. 下载 `vPrompt_*_universal.dmg`（Intel 和 Apple 芯片都能用）。
2. 双击打开 dmg，把 vPrompt 拖进「应用程序」。
3. 第一次打开会被系统拦下（测试版没有苹果公证）。点「完成」，然后打开 系统设置 → 隐私与安全性，下拉到底，点 vPrompt 旁的「仍要打开」，再确认一次（系统会要求输入登录密码或使用触控 ID）。
4. 按提示授予两个权限：麦克风、辅助功能（系统设置 → 隐私与安全性 → 辅助功能，打开 vPrompt）。授权后如果没有生效，退出 vPrompt 再打开。

关于签名：测试版用自签名证书 “vPrompt Dev” 签名。以后的更新用同一个证书签名，所以升级后不需要重新授权。

## 测试清单

- [ ] 热键：在「文本编辑」（TextEdit）里按 `⌃⇧Space`，弹出窗口后用 ↑↓ 或数字选模板，按住空格说话，松开空格结束；按 `Enter` 后提示词被粘贴进文档。
- [ ] 每个模板各试一次，确认输出符合模板的样子。
- [ ] `⌘V` 粘贴：听写结束后，在别处按 `⌘V`，确认剪贴板里原来的内容没有被弄坏。
- [ ] 安全输入：在密码框里按热键。预期不会往密码框里粘贴，并给出提示。
- [ ] 回复助手：在聊天窗口里选中一条消息，按 `⌃⌥R`，确认生成了回复草稿。
- [ ] 本地模式：首次引导默认就是本地模式，最后一步点「同意并下载」（模型和运行组件，不用另装任何东西）；下载完会自动启动。记下设置里显示的档位，并试一次听写。

## 反馈

请把 `~/Library/Application Support/vPrompt/logs/app.log` 发给我们。日志里没有正文、窗口标题、剪贴板内容或密钥。同时请写明：Mac 型号（Intel / Apple 芯片）、系统版本，以及哪一项没通过。

## 可选：Teams 探针（只读）

回复助手只有在明确找到 Teams 的消息列表（`chat-pane-list`）时，才通过辅助功能接口读取当前打开的 Teams 聊天；否则改用你选中的文字。这一点还没有人在真实的 Teams 上验证过。如果你装了 Microsoft Teams（`com.microsoft.teams2`）：

1. 打开 Teams 并进入一个聊天。给「终端」授予辅助功能权限（系统设置 → 隐私与安全性 → 辅助功能）。
2. 在仓库根目录运行：
   `cargo test -p vprompt --lib teams_ax_probe -- --ignored --nocapture`
3. 把输出发给我们。
4. 测完后，回到 系统设置 → 隐私与安全性 → 辅助功能，把「终端」关掉或移除（之后不再需要这个权限）。

探针只输出节点数量、是否存在 `chat-pane-list`，以及每种 AX 角色和 DOM class 名的计数。它不输出任何名字、内容、描述或标题，不会切换到 Teams，也不会发送任何输入。Teams 没有运行时，它输出 "Teams not running"。

---

# vPrompt macOS tester guide

Press a hotkey, pick a template, hold Space and speak, get a prompt for coding agents. This is a test build; below is how to install it and what to test.

## Install

1. Download `vPrompt_*_universal.dmg` (works on Intel and Apple silicon).
2. Open the dmg and drag vPrompt into Applications.
3. The first launch is blocked by macOS (the test build is not notarized). Click Done, then open System Settings → Privacy & Security, scroll to the bottom, click "Open Anyway" next to vPrompt, and confirm once more (macOS asks for your login password or Touch ID).
4. Grant the two permissions when asked: Microphone and Accessibility (System Settings → Privacy & Security → Accessibility, switch vPrompt on). If a grant does not seem to take effect, quit vPrompt and open it again.

About signing: the test build is signed with a self-signed certificate called "vPrompt Dev". Updates are signed with the same certificate, so they keep the permissions you granted.

## Test checklist

- [ ] Hotkey: in TextEdit, press `⌃⇧Space`; in the window that opens pick a template with ↑↓ or a digit, hold Space and speak, release Space; press `Enter` and the prompt is pasted into the document.
- [ ] Try each template once and check the output matches the template.
- [ ] `⌘V` paste: after a dictation, press `⌘V` elsewhere and check that your previous clipboard content was not damaged.
- [ ] Secure Input: press the hotkey in a password field. Expected: nothing is pasted into it, and you see a notice.
- [ ] Reply assistant: select a message in a chat window, press `⌃⌥R`, and check that a reply draft appears.
- [ ] Local mode: onboarding picks local mode by default; click "Accept and download" on the last step (models and the runtime, nothing else to install); it starts by itself when done. Note the tier shown in Settings and try one dictation.

## Feedback

Please send `~/Library/Application Support/vPrompt/logs/app.log`. It contains no message text, window titles, clipboard content or keys. Also tell us your Mac (Intel / Apple silicon), the macOS version, and which item failed.

## Optional: Teams AX probe (read-only)

The reply assistant reads the open Teams chat through the Accessibility API
only when it clearly finds Teams' message list (`chat-pane-list`); otherwise it
falls back to the selected text. Nobody has verified this against a real Teams
yet. If you have Microsoft Teams (`com.microsoft.teams2`) installed:

1. Start Teams and open a chat. Grant Terminal Accessibility permission
   (System Settings → Privacy & Security → Accessibility).
2. From the repo root run:
   `cargo test -p vprompt --lib teams_ax_probe -- --ignored --nocapture`
3. Send us the output.
4. Afterwards, go back to System Settings → Privacy & Security → Accessibility
   and switch Terminal off or remove it (it no longer needs the permission).

The probe prints only the node count, whether `chat-pane-list` exists, and
counts per AX role and DOM class name. It prints no names, values, descriptions
or titles, never focuses Teams and never sends any input. Without Teams running
it prints "Teams not running".
