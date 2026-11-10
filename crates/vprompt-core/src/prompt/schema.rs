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

/// Flat object of required string fields; `strict` adds additionalProperties false.
fn string_fields(fields: &[&str], strict: bool) -> Value {
    let mut props = serde_json::Map::new();
    for f in fields {
        props.insert((*f).to_string(), json!({"type": "string"}));
    }
    let mut root = json!({"type": "object", "properties": props, "required": fields});
    if strict {
        root["additionalProperties"] = Value::Bool(false);
    }
    root
}

/// Non-agent templates: `{clean, output}` (no refs).
pub fn template_schema(strict: bool) -> Value {
    string_fields(&["clean", "output"], strict)
}

/// Plain: `{clean}` only.
pub fn clean_schema(strict: bool) -> Value {
    string_fields(&["clean"], strict)
}

/// Template / language switch: `{output}` only.
pub fn output_schema(strict: bool) -> Value {
    string_fields(&["output"], strict)
}
