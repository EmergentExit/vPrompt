//! JSON schema of the structured-prompt model output.

use serde_json::{Value, json};

pub const TEMPLATES: [&str; 7] = ["bug", "feature", "refactor", "review", "docs", "other", "none"];
pub const REF_SOURCES: [&str; 3] = ["agent", "terminal", "git"];

/// Output schema `{clean, structured, template, refs}`. `strict = true` is valid for OpenAI strict
/// structured outputs (all properties required, additionalProperties false at every object level);
/// `strict = false` is the json_object schema for llama-server.
pub fn struct_schema(strict: bool) -> Value {
    let mut ref_item = json!({
        "type": "object",
        "properties": {
            "source": {"type": "string", "enum": REF_SOURCES},
            "text": {"type": "string"},
        },
        "required": ["source", "text"],
    });
    let mut root = json!({
        "type": "object",
        "properties": {
            "clean": {"type": "string"},
            "structured": {"type": "string"},
            "template": {"type": "string", "enum": TEMPLATES},
            "refs": {"type": "array", "items": null},
        },
        "required": ["clean", "structured", "template", "refs"],
    });
    if !strict {
        // refs stays optional for llama-server (the parser tolerates a missing refs).
        root["required"] = json!(["clean", "structured", "template"]);
    }
    if strict {
        ref_item["additionalProperties"] = Value::Bool(false);
        root["additionalProperties"] = Value::Bool(false);
    }
    root["properties"]["refs"]["items"] = ref_item;
    root
}
