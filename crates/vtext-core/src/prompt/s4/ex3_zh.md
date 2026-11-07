## 任务
排查配置字段 `hasUnreadMessage` 一直为 `true` 的问题。

## 背景
在 Rust 里用 `serde_json` 解析配置文件后，`hasUnreadMessage` 一直是 `true`。

## 具体要求
- 检查这个字段的默认值是否写错