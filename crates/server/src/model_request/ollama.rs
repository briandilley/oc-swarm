//! Requests in Ollama's own form. Only there can someone say how large the context is, and that
//! nothing may be cut silently.

use super::{CONTEXT, Checked, FORM, Kinds, Refusal, TOOLS, base64, each, fields, one_of, request};

const REQUEST: &[&str] = &[
    "model",
    "messages",
    "tools",
    "stream",
    "format",
    "think",
    "truncate",
    "shift",
    "logprobs",
    "top_logprobs",
    "options",
];
/// Not those that decide how the model is loaded, such as `num_gpu`.
const OPTIONS: &[&str] = &[
    "num_ctx",
    "num_predict",
    "temperature",
    "top_k",
    "top_p",
    "min_p",
    "typical_p",
    "repeat_last_n",
    "repeat_penalty",
    "presence_penalty",
    "frequency_penalty",
    "seed",
    "stop",
];
const MESSAGE: &[&str] = &[
    "role",
    "content",
    "thinking",
    "images",
    "tool_calls",
    "tool_name",
    "tool_call_id",
];
const TOOL: &Kinds = &[("function", &["type", "function"])];

pub fn check(text: &str) -> Result<Checked, Refusal> {
    let request = request(text, REQUEST)?;
    let mut checked = Checked::new(text, &request)?;
    if let Some(options) = request.get("options") {
        let options = fields(options, "options", OPTIONS)?;
        let context = options.get("num_ctx");
        let context = context.map(|context| serde_json::from_str(context.get()));
        let context = context.transpose();
        checked.context = context.map_err(|_| Refusal::part(CONTEXT.into(), FORM))?;
    }
    if let Some(tools) = request.get("tools") {
        each(tools, "tools", |tool, at| {
            one_of(tool, at, TOOL, |_| TOOLS).map(|_| ())
        })?;
    }
    let messages = request.get("messages").ok_or_else(Refusal::unreadable)?;
    each(messages, "messages", |message, at| {
        let message = fields(message, at, MESSAGE)?;
        message.get("images").map_or(Ok(()), |images| {
            each(images, &format!("{at}.images"), |image, at| {
                base64(Some(image), at)
            })
        })
    })?;
    Ok(checked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_server::Protocol;

    #[test]
    fn a_whole_conversation_passes() {
        let text = r#"{"model":"Coder","messages":[
            {"role":"user","content":"Look","images":["/9j/4AAQSkZJRg=="]},
            {"role":"assistant","content":"","thinking":"Hm","tool_calls":[
                {"id":"1","function":{"name":"read","arguments":{"url":"http://a"}}}]},
            {"role":"tool","content":"hi","tool_name":"read","tool_call_id":"1"}],
            "tools":[{"type":"function","function":{"name":"read","parameters":{}}}],
            "stream":true,"think":true,"truncate":false,"shift":false,
            "options":{"num_ctx":16384,"num_predict":8192,"temperature":0.1}}"#;
        let checked = check(text).unwrap();
        assert!(checked.fits(Protocol::Ollama, 16384).is_ok());
        let expected = text.replace("Coder", "qwen3:1.7b");
        assert_eq!(checked.with_model(text, "qwen3:1.7b"), expected);
    }

    #[test]
    fn nobody_makes_the_model_load_again() {
        for more in [
            r#""options":{"num_ctx":4096}"#,
            r#""options":{"num_ctx":null}"#,
            r#""options":{}"#,
            r#""stream":true"#,
        ] {
            let text = format!(r#"{{"model":"Coder","messages":[],{more}}}"#);
            let refusal = check(&text).unwrap().fits(Protocol::Ollama, 16384);
            let refusal = refusal.expect_err(more);
            assert_eq!(refusal.status, 400);
            assert!(refusal.text.contains("need options.num_ctx 16384."));
        }
        let chat = super::super::check(
            Protocol::ChatCompletions,
            r#"{"model":"Coder","messages":[]}"#,
        );
        assert!(chat.unwrap().fits(Protocol::ChatCompletions, 1).is_ok());
    }

    #[test]
    fn nothing_makes_the_model_server_do_more() {
        for (more, part) in [
            (r#""keep_alive":-1"#, "keep_alive"),
            (r#""options":{"num_gpu":0}"#, "options.num_gpu"),
            (r#""options":{"num_ctx":"9"}"#, "options.num_ctx"),
            (r#""options":{"num_ctx":1,"num_ctx":2}"#, "options.num_ctx"),
            (r#""Options":{"num_ctx":9}"#, "Options"),
            (r#""Model":"b""#, "Model"),
            (r#""tools":[{"type":"web_search"}]"#, "tools[0]"),
        ] {
            let text = format!(r#"{{"model":"Coder","messages":[],{more}}}"#);
            assert_eq!(check(&text).expect_err(more).part.unwrap(), part);
        }
        let text = r#"{"model":"Coder","messages":[{"images":["http://a"]}]}"#;
        let part = check(text).unwrap_err().part.unwrap();
        assert_eq!(part, "messages[0].images[0]");
    }
}
