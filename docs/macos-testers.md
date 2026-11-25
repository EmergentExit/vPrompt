# vPrompt macOS 测试指南

按住热键说话，得到给编程 Agent 用的提示词。这是测试版，下面是安装和要测的内容。

## 安装

1. 下载 `vPrompt_*_universal.dmg`（Intel 和 Apple 芯片都能用）。
2. 双击打开 dmg，把 vPrompt 拖进「应用程序」。
3. 第一次打开会被系统拦下（测试版没有苹果公证）。点「完成」，然后打开 系统设置 → 隐私与安全性，下拉到底，点 vPrompt 旁的「仍要打开」，再确认一次。
4. 按提示授予两个权限：麦克风、辅助功能（系统设置 → 隐私与安全性 → 辅助功能，打开 vPrompt）。授权后如果没有生效，退出 vPrompt 再打开。

关于签名：测试版用自签名证书 “vPrompt Dev” 签名。以后的更新用同一个证书签名，所以升级后不需要重新授权。

## 测试清单

- [ ] 热键：在「文本编辑」（TextEdit）里按住 `⌃⇧Space` 说话，松开后提示词被粘贴进文档。
- [ ] 每个模板各试一次，确认输出符合模板的样子。
- [ ] `⌘V` 粘贴：听写结束后，在别处按 `⌘V`，确认剪贴板里原来的内容没有被弄坏。
- [ ] 安全输入：在密码框里按热键。预期不会往密码框里粘贴，并给出提示。
- [ ] 回复助手：在聊天窗口里选中一条消息，按 `⌃⌥R`，确认生成了回复草稿。
- [ ] 本地模式：先在终端运行 `brew install llama.cpp`，然后在设置里切到本地模式，记下设置里显示的档位，并试一次听写。

## 反馈

请把 `~/Library/Application Support/vPrompt/logs/app.log` 发给我们。日志里没有正文、窗口标题、剪贴板内容或密钥。同时请写明：Mac 型号（Intel / Apple 芯片）、系统版本，以及哪一项没通过。

## 可选：Teams 探针（只读）


The reply assistant reads the open Teams chat through the Accessibility API
only when it clearly finds Teams' message list (`chat-pane-list`); otherwise it
falls back to the selected text. Nobody has verified this against a real Teams
yet. If you have Microsoft Teams (`com.microsoft.teams2`) installed:

1. Start Teams and open a chat. Grant the terminal Accessibility permission.
2. From the repo root run:
   `cargo test -p vprompt --lib teams_ax_probe -- --ignored --nocapture`
3. Send us the output.

The probe prints only the node count, whether `chat-pane-list` exists, and
counts per AX role and DOM class name. It prints no names, values, descriptions
or titles, never focuses Teams and never sends any input. Without Teams running
it prints "Teams not running".

---

# vPrompt macOS tester guide

Hold a hotkey, speak, get a prompt for coding agents. This is a test build; below is how to install it and what to test.

## Install

1. Download `vPrompt_*_universal.dmg` (works on Intel and Apple silicon).
2. Open the dmg and drag vPrompt into Applications.
3. The first launch is blocked by macOS (the test build is not notarized). Click Done, then open System Settings → Privacy & Security, scroll to the bottom, click "Open Anyway" next to vPrompt, and confirm once more.
4. Grant the two permissions when asked: Microphone and Accessibility (System Settings → Privacy & Security → Accessibility, switch vPrompt on). If a grant does not seem to take effect, quit vPrompt and open it again.

About signing: the test build is signed with a self-signed certificate called "vPrompt Dev". Updates are signed with the same certificate, so they keep the permissions you granted.

## Test checklist

- [ ] Hotkey: in TextEdit, hold `⌃⇧Space`, speak, release; the prompt is pasted into the document.
- [ ] Try each template once and check the output matches the template.
- [ ] `⌘V` paste: after a dictation, press `⌘V` elsewhere and check that your previous clipboard content was not damaged.
- [ ] Secure Input: press the hotkey in a password field. Expected: nothing is pasted into it, and you see a notice.
- [ ] Reply assistant: select a message in a chat window, press `⌃⌥R`, and check that a reply draft appears.
- [ ] Local mode: run `brew install llama.cpp` in a terminal, switch to local mode in Settings, note the tier shown in Settings, and try one dictation.

## Feedback

Please send `~/Library/Application Support/vPrompt/logs/app.log`. It contains no message text, window titles, clipboard content or keys. Also tell us your Mac (Intel / Apple silicon), the macOS version, and which item failed.

## Optional: Teams AX probe (read-only)


The reply assistant reads the open Teams chat through the Accessibility API
only when it clearly finds Teams' message list (`chat-pane-list`); otherwise it
falls back to the selected text. Nobody has verified this against a real Teams
yet. If you have Microsoft Teams (`com.microsoft.teams2`) installed:

1. Start Teams and open a chat. Grant the terminal Accessibility permission.
2. From the repo root run:
   `cargo test -p vprompt --lib teams_ax_probe -- --ignored --nocapture`
3. Send us the output.

The probe prints only the node count, whether `chat-pane-list` exists, and
counts per AX role and DOM class name. It prints no names, values, descriptions
or titles, never focuses Teams and never sends any input. Without Teams running
it prints "Teams not running".
