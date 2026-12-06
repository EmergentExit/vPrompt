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

/// At most this many refs, each at most this many characters (llama-server only).
pub const REFS_MAX_ITEMS: u64 = 3;
pub const REF_TEXT_MAX_CHARS: u64 = 160;

/// `schema` with its refs bounded, for llama-server, whose grammar enforces the
/// limits (OpenAI strict structured outputs reject them). The local models copy
/// whole context blocks into refs otherwise: seconds of extra output after the
/// text is done, or a runaway up to the token cap. A schema without refs comes
/// back unchanged.
pub fn bound_refs(schema: &Value) -> Value {
    let mut s = schema.clone();
    if let Some(refs) = s.pointer_mut("/properties/refs").and_then(Value::as_object_mut) {
        refs.insert("maxItems".into(), json!(REFS_MAX_ITEMS));
        if let Some(text) = refs.get_mut("items").and_then(|i| i.pointer_mut("/properties/text")).and_then(Value::as_object_mut) {
            text.insert("maxLength".into(), json!(REF_TEXT_MAX_CHARS));
        }
    }
    s
}

#[cfg(test)]
mod bound_tests {
    use super::*;

    #[test]
    fn a_schema_without_refs_is_left_alone() {
        for s in [template_schema(false), clean_schema(false), output_schema(false)] {
            assert_eq!(bound_refs(&s), s);
        }
    }
}
