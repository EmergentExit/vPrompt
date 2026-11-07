## Task
Find out why the config field `hasUnreadMessage` is always `true`.

## Context
The config file is parsed with `serde_json` in Rust; after parsing, `hasUnreadMessage` is always `true`.

## Requirements
- Check whether the field's default value is wrong