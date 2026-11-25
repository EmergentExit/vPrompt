# macOS tester notes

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
