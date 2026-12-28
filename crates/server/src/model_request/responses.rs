//! Requests in the form of OpenAI's Responses. Each has to bring its whole conversation, because
//! what a model server keeps may be someone else's.

use serde_json::value::RawValue;

use super::{
    Checked, Kinds, Refusal, TOOLS, UNKNOWN, each, embedded, one_of, request, text_or_each,
};

const REQUEST: &[&str] = &[
    "model",
    "input",
    "instructions",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "max_tool_calls",
    "stream",
    "stream_options",
    "store",
    "include",
    "max_output_tokens",
    "temperature",
    "top_p",
    "top_logprobs",
    "presence_penalty",
    "frequency_penalty",
    "reasoning",
    "text",
    "truncation",
    "metadata",
    "prompt_cache_key",
    "prompt_cache_options",
    "prompt_cache_retention",
    "safety_identifier",
    "service_tier",
    "user",
];
const TOOL: &Kinds = &[
    (
        "function",
        &["type", "name", "description", "parameters", "strict"],
    ),
    ("custom", &["type", "name", "description", "format"]),
];
const MESSAGE: &[&str] = &["type", "id", "role", "content", "status", "phase"];
const ITEM: &Kinds = &[
    ("", MESSAGE),
    ("message", MESSAGE),
    (
        "reasoning",
        &[
            "type",
            "id",
            "summary",
            "content",
            "encrypted_content",
            "status",
        ],
    ),
    (
        "function_call",
        &[
            "type",
            "id",
            "call_id",
            "name",
            "namespace",
            "arguments",
            "status",
        ],
    ),
    (
        "custom_tool_call",
        &["type", "id", "call_id", "name", "input", "status"],
    ),
    ("function_call_output", OUTPUT),
    ("custom_tool_call_output", OUTPUT),
];
const OUTPUT: &[&str] = &["type", "id", "call_id", "output", "status"];
const PART: &Kinds = &[
    ("input_text", &["type", "text"]),
    ("output_text", &["type", "text", "annotations", "logprobs"]),
    ("refusal", &["type", "refusal"]),
    ("input_image", &["type", "image_url", "detail"]),
    ("input_video", &["type", "video_url"]),
    ("input_file", &["type", "filename", "file_data", "detail"]),
];

pub fn check(text: &str) -> Result<Checked, Refusal> {
    let request = request(text, REQUEST)?;
    if let Some(tools) = request.get("tools") {
        each(tools, "tools", |tool, at| {
            one_of(tool, at, TOOL, |_| TOOLS).map(|_| ())
        })?;
    }
    let input = request.get("input").ok_or_else(Refusal::unreadable)?;
    text_or_each(input, "input", |item, at| {
        let (kind, item) = one_of(item, at, ITEM, |_| UNKNOWN)?;
        let name = match kind {
            "" | "message" => "content",
            "function_call_output" | "custom_tool_call_output" => "output",
            _ => return Ok(()),
        };
        item.get(name).map_or(Ok(()), |parts| {
            text_or_each(parts, &format!("{at}.{name}"), part)
        })
    })?;
    Checked::new(text, &request)
}

fn part(part: &RawValue, at: &str) -> Result<(), Refusal> {
    let (kind, part) = one_of(part, at, PART, |_| UNKNOWN)?;
    let (name, media) = match kind {
        "input_image" => ("image_url", "image/"),
        "input_video" => ("video_url", "video/"),
        "input_file" => ("file_data", ""),
        _ => return Ok(()),
    };
    embedded(part.get(name), &format!("{at}.{name}"), media)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(text: &str) -> String {
        check(text).expect_err(text).part.unwrap()
    }

    #[test]
    fn opencode_can_use_it() {
        let text = r#"{"model":"Coder","input":[
            {"type":"message","role":"developer","content":"Be brief."},
            {"type":"message","role":"user","content":[
                {"type":"input_text","text":"Look"},
                {"type":"input_image","image_url":"data:image/jpeg;base64,/9j/4AAQSkZJRg==","detail":"auto"},
                {"type":"input_file","filename":"a.pdf","file_data":"data:application/pdf;base64,JVBERi0x"}]},
            {"type":"reasoning","id":"rs_1","summary":[{"type":"summary_text","text":"Hm"}],"encrypted_content":null},
            {"type":"function_call","id":"fc_1","call_id":"call_1","name":"read","arguments":"{}","status":"completed"},
            {"type":"function_call_output","call_id":"call_1","output":[
                {"type":"input_text","text":"http://a"},
                {"type":"input_image","image_url":"data:image/png;base64,iVBORw0KGgo=","detail":"auto"}]},
            {"type":"function_call_output","call_id":"call_2","output":"hi\n"},
            {"type":"message","role":"assistant","id":"msg_1","status":"completed",
                "content":[{"type":"output_text","text":"Done"}]}],
            "stream":true,"max_output_tokens":32000,"store":false,"prompt_cache_key":"ses_1",
            "include":["reasoning.encrypted_content"],
            "tools":[{"type":"function","name":"read","description":"Reads","parameters":{},"strict":false}]}"#;
        let checked = check(text).unwrap();
        let expected = text.replace("Coder", "org/a");
        assert_eq!(checked.with_model(text, "org/a"), expected);
        assert!(check(r#"{"model":"Coder","input":"Hi"}"#).is_ok());

        // After a search that another AI service did itself, before someone chose this model.
        let switched = r#"{"model":"coder","input":[
            {"type":"message","role":"user","content":[{"type":"input_text","text":"What is new?"}]},
            {"type":"message","role":"user","content":[{"type":"input_text","text":"[{\"type\":\"web_search_result\",\"url\":\"https://a.test\"}]"}]},
            {"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Nothing."}]}],
            "stream":true,"store":false,"include":["reasoning.encrypted_content"]}"#;
        assert!(check(switched).is_ok());
    }

    #[test]
    fn nothing_makes_the_model_server_do_more() {
        for (more, part) in [
            (r#""previous_response_id":"resp_1""#, "previous_response_id"),
            (r#""conversation":"a""#, "conversation"),
            (r#""background":true"#, "background"),
            (r#""prompt":{"id":"a"}"#, "prompt"),
            (r#""model":"b""#, "model"),
            (r#""tools":[{"type":"web_search"}]"#, "tools[0]"),
            (
                r#""tools":[{"type":"mcp","server_url":"http://a"}]"#,
                "tools[0]",
            ),
        ] {
            let text = format!(r#"{{"model":"Coder","input":[],{more}}}"#);
            assert_eq!(refused(&text), part);
        }
    }

    #[test]
    fn nothing_makes_the_model_server_fetch_something() {
        for (item, at) in [
            (r#"{"type":"item_reference","id":"msg_1"}"#, ""),
            (r#"{"type":"mcp_call","id":"1"}"#, ""),
            (
                r#"{"role":"user","content":[{"type":"input_image","image_url":"http://a"}]}"#,
                ".content[0].image_url",
            ),
            (
                r#"{"role":"user","content":[{"type":"input_image","file_id":"1"}]}"#,
                ".content[0].file_id",
            ),
            (
                r#"{"role":"user","content":[{"type":"input_file","file_url":"http://a"}]}"#,
                ".content[0].file_url",
            ),
            (
                r#"{"type":"function_call_output","output":[{"type":"input_video","video_url":"http://a"}]}"#,
                ".output[0].video_url",
            ),
        ] {
            let text = format!(r#"{{"model":"Coder","input":[{item}]}}"#);
            assert_eq!(refused(&text), format!("input[0]{at}"));
        }
    }
}
