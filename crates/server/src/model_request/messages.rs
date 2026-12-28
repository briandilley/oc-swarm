//! Requests in the form of Anthropic's Messages, as OpenCode and Claude Code send them.

use serde_json::value::RawValue;

use super::{
    Checked, Kinds, NOT_INSIDE, Refusal, TOOLS, UNKNOWN, base64, each, fields, is_media_type,
    one_of, request, string, text_or_each,
};

const REQUEST: &[&str] = &[
    "model",
    "messages",
    "system",
    "tools",
    "tool_choice",
    "stream",
    "max_tokens",
    "temperature",
    "top_p",
    "top_k",
    "stop_sequences",
    "thinking",
    "output_config",
    "cache_control",
    "context_management",
    "metadata",
    "service_tier",
];
const TOOL_FIELDS: &[&str] = &[
    "type",
    "name",
    "description",
    "input_schema",
    "input_examples",
    "strict",
    "eager_input_streaming",
    "cache_control",
];
/// All others, such as `web_search_20250305`, run at the model server or mean something there.
const TOOL: &Kinds = &[("", TOOL_FIELDS), ("custom", TOOL_FIELDS)];
const TEXT: (&str, &[&str]) = ("text", &["type", "text", "citations", "cache_control"]);
const IMAGE: (&str, &[&str]) = ("image", &["type", "source", "cache_control"]);
const VIDEO: (&str, &[&str]) = ("video", &["type", "source", "cache_control"]);
const DOCUMENT: (&str, &[&str]) = (
    "document",
    &[
        "type",
        "source",
        "title",
        "context",
        "citations",
        "cache_control",
    ],
);
const IN_A_RESULT: &Kinds = &[TEXT, IMAGE, VIDEO, DOCUMENT];
const IN_A_MESSAGE: &Kinds = &[
    TEXT,
    IMAGE,
    VIDEO,
    DOCUMENT,
    ("thinking", &["type", "thinking", "signature"]),
    ("redacted_thinking", &["type", "data"]),
    (
        "tool_use",
        &["type", "id", "name", "input", "cache_control"],
    ),
    (
        "tool_result",
        &[
            "type",
            "tool_use_id",
            "content",
            "is_error",
            "cache_control",
        ],
    ),
];
/// Parts of tools that an AI service ran itself. OpenCode sends them along when someone chooses
/// another model in the middle of a session.
const RAN_ELSEWHERE: &str = "another AI service ran that tool itself, earlier in this session. \
    Start a new session to use this model.";
const SOURCE: &Kinds = &[
    ("base64", &["type", "media_type", "data"]),
    ("text", &["type", "media_type", "data"]),
];

pub fn check(text: &str) -> Result<Checked, Refusal> {
    let request = request(text, REQUEST)?;
    if let Some(system) = request.get("system") {
        blocks(system, "system", &[TEXT])?;
    }
    if let Some(tools) = request.get("tools") {
        each(tools, "tools", |tool, at| {
            one_of(tool, at, TOOL, |_| TOOLS).map(|_| ())
        })?;
    }
    if let Some(management) = request.get("context_management") {
        fields(management, "context_management", &["edits"])?;
    }
    let messages = request.get("messages").ok_or_else(Refusal::unreadable)?;
    each(messages, "messages", |message, at| {
        let message = fields(message, at, &["role", "content"])?;
        let content = message.get("content");
        content.map_or(Ok(()), |content| {
            blocks(content, &format!("{at}.content"), IN_A_MESSAGE)
        })
    })?;
    Checked::new(text, &request)
}

fn blocks(content: &RawValue, at: &str, kinds: &Kinds) -> Result<(), Refusal> {
    text_or_each(content, at, |block, at| {
        let (kind, block) = one_of(block, at, kinds, |kind| {
            let ran = kind == "server_tool_use" || kind.ends_with("_tool_result");
            if ran { RAN_ELSEWHERE } else { UNKNOWN }
        })?;
        let media = match kind {
            "image" => "image/",
            "video" => "video/",
            "document" => "application/pdf",
            "tool_result" => {
                return block.get("content").map_or(Ok(()), |content| {
                    blocks(content, &format!("{at}.content"), IN_A_RESULT)
                });
            }
            _ => return Ok(()),
        };
        let at = format!("{at}.source");
        let source = block.get("source");
        let source = source.ok_or_else(|| Refusal::part(at.clone(), NOT_INSIDE))?;
        let (form, source) = one_of(source, &at, SOURCE, |_| NOT_INSIDE)?;
        if form == "text" && kind == "document" {
            return Ok(());
        }
        let found = source.get("media_type");
        let found = found.map(|found| string(found, &at)).transpose()?;
        if form != "base64" || !found.is_some_and(|found| is_media_type(&found, media)) {
            return Err(Refusal::part(at, NOT_INSIDE));
        }
        base64(source.get("data"), &at)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(more: &str) -> String {
        let text = format!(r#"{{"model":"Coder","messages":[],{more}}}"#);
        check(&text).expect_err(more).part.unwrap()
    }

    fn in_a_message(block: &str) -> String {
        let text =
            format!(r#"{{"model":"Coder","messages":[{{"role":"user","content":[{block}]}}]}}"#);
        let part = check(&text).expect_err(block).part.unwrap();
        part.strip_prefix("messages[0].content[0]").unwrap().into()
    }

    #[test]
    fn claude_code_and_opencode_can_use_it() {
        let claude_code = r#"{"model":"Coder","messages":[
            {"role":"user","content":[{"type":"text","text":"Look","cache_control":{"type":"ephemeral"}}]},
            {"role":"system","content":"<total_tokens>1</total_tokens>"},
            {"role":"assistant","content":[
                {"type":"thinking","thinking":"Hm","signature":"c2ln"},
                {"type":"tool_use","id":"toolu_1","name":"Read","input":{"url":"http://a","type":"url"}}]},
            {"role":"user","content":[
                {"tool_use_id":"toolu_1","type":"tool_result","content":[
                    {"type":"image","source":{"type":"base64","data":"/9j/4AAQSkZJRg==","media_type":"image/jpeg"}},
                    {"type":"document","source":{"type":"base64","media_type":"application/pdf","data":"JVBERi0x"}}]},
                {"type":"tool_result","content":"No suitable shell found.","is_error":true,"tool_use_id":"toolu_2"}]}],
            "system":[{"type":"text","text":"You are an agent","cache_control":{"type":"ephemeral"}}],
            "tools":[{"name":"Read","description":"Reads","input_schema":{"type":"object"}}],
            "metadata":{"user_id":"{}"},"max_tokens":32000,
            "thinking":{"type":"adaptive","display":"omitted"},
            "context_management":{"edits":[{"type":"clear_thinking_20251015","keep":"all"}]},
            "output_config":{"effort":"high"},"stream":true}"#;
        assert_eq!(check(claude_code).unwrap().model, "Coder");
        let opencode = r#"{"model":"Coder","system":[{"type":"text","text":"Be brief."}],"messages":[
            {"role":"user","content":[
                {"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo="}},
                {"type":"document","source":{"type":"base64","media_type":"application/pdf","data":"JVBERi0x"},"title":"a.pdf"},
                {"type":"document","source":{"type":"text","media_type":"text/plain","data":"http://a"}}]}],
            "tools":[{"name":"read","input_schema":{},"cache_control":{"type":"ephemeral"}}],
            "tool_choice":{"type":"auto"},"stream":true,"max_tokens":8192}"#;
        let checked = check(opencode).unwrap();
        let expected = opencode.replace("Coder", "org/a");
        assert_eq!(checked.with_model(opencode, "org/a"), expected);
    }

    /// As OpenCode sends it after a search at Anthropic, and after one at OpenAI.
    #[test]
    fn tools_that_another_service_ran_need_a_new_session() {
        for result in [
            r#"[{"type":"web_search_result","url":"https://a.test","title":"A","encrypted_content":"eA=="}]"#,
            r#"{"type":"web_search_call","id":"ws_1","status":"completed","action":{"type":"search","query":"news"}}"#,
        ] {
            let call = r#"{"type":"server_tool_use","id":"ws_1","name":"web_search","input":{"query":"news"}}"#;
            let result = format!(
                r#"{{"type":"web_search_tool_result","tool_use_id":"ws_1","content":{result}}}"#
            );
            for parts in [format!("{call},{result}"), result] {
                let text = format!(
                    r#"{{"model":"Coder","messages":[
                        {{"role":"user","content":[{{"type":"text","text":"What is new?"}}]}},
                        {{"role":"assistant","content":[{parts},{{"type":"text","text":"Nothing."}}]}}],
                        "stream":true,"max_tokens":32000}}"#
                );
                let refusal = check(&text).unwrap_err();
                assert_eq!(refusal.part.unwrap(), "messages[1].content[0]");
                assert!(refusal.text.contains("Start a new session"));
            }
        }
    }

    #[test]
    fn nothing_makes_the_model_server_do_more() {
        for (more, part) in [
            (r#""Model":"b""#, "Model"),
            (r#""mcp_servers":[]"#, "mcp_servers"),
            (r#""container":"a""#, "container"),
            (
                r#""tools":[{"type":"web_search_20250305","name":"web_search","max_uses":8}]"#,
                "tools[0]",
            ),
            (r#""system":[{"type":"image","source":{}}]"#, "system[0]"),
            (
                r#""context_management":{"url":"a"}"#,
                "context_management.url",
            ),
        ] {
            assert_eq!(refused(more), part);
        }
    }

    #[test]
    fn nothing_makes_the_model_server_fetch_something() {
        let nested = r#"{"type":"tool_result","tool_use_id":"1","content":[{"type":"image","source":{"type":"url","url":"http://a"}}]}"#;
        for (block, at) in [
            (
                r#"{"type":"image","source":{"type":"url","url":"http://a"}}"#,
                ".source",
            ),
            (
                r#"{"type":"document","source":{"type":"file","file_id":"1"}}"#,
                ".source",
            ),
            (
                r#"{"type":"image","source":{"type":"base64","url":"http://a","media_type":"image/png","data":""}}"#,
                ".source.url",
            ),
            (
                r#"{"type":"image","source":{"type":"base64","media_type":"image/png","data":"http://a"}}"#,
                ".source",
            ),
            (
                r#"{"type":"image","source":{"type":"text","media_type":"image/png","data":"http://a"}}"#,
                ".source",
            ),
            (
                r#"{"type":"image","source":{"type":"base64","media_type":"http://a","data":"aaaa"}}"#,
                ".source",
            ),
            (r#"{"type":"image"}"#, ".source"),
            (r#"{"source":{"type":"url","url":"http://a"}}"#, ""),
            (nested, ".content[0].source"),
            (
                r#"{"type":"tool_result","content":[{"type":"tool_result"}]}"#,
                ".content[0]",
            ),
        ] {
            assert_eq!(in_a_message(block), at, "{block}");
        }
    }
}
