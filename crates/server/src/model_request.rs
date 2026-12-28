//! What a request to a shared model may contain. Model servers can do more than run models: they
//! fetch pictures from addresses, run tools of their own, or use another model than the one that
//! someone may use. So only what is known to be harmless passes, and in the exact spelling,
//! because some model servers ignore case. Nothing here changes a request, except for the name of
//! its model.

use std::{borrow::Cow, fmt, ops::Range};

use serde::{
    Deserialize, Deserializer,
    de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Value, json, value::RawValue};

use crate::model_server::Protocol;

/// Why someone gets no answer from a model, in words to show them.
#[derive(Debug, PartialEq)]
pub struct Refusal {
    pub status: u16,
    pub text: String,
    /// The part of the request that is wrong, if it's about one.
    part: Option<String>,
}

impl Refusal {
    pub fn new(status: u16, text: impl Into<String>) -> Self {
        Self {
            status,
            text: text.into(),
            part: None,
        }
    }

    /// The same for one that doesn't exist and one that the person may not use.
    pub fn unknown_model() -> Self {
        let text = "This shared model doesn't exist, or you can't use it. Choose another model.";
        Self::new(404, text)
    }

    fn part(part: String, why: &str) -> Self {
        Self {
            status: 400,
            text: format!("OpenCode Swarm doesn't pass on {part}, because {why}"),
            part: Some(part),
        }
    }

    fn unreadable() -> Self {
        Self::new(400, "This request isn't in the form that this model needs.")
    }

    /// As programs expect it that speak this protocol.
    pub fn body(&self, protocol: Protocol) -> Value {
        let kind = match self.status {
            404 => "not_found_error",
            429 => "rate_limit_error",
            400..500 => "invalid_request_error",
            _ => "server_error",
        };
        match protocol {
            Protocol::ChatCompletions | Protocol::Responses => json!({ "error": {
                "message": self.text, "type": kind, "param": self.part, "code": null,
            }}),
            Protocol::Messages => json!({
                "type": "error", "error": { "type": kind, "message": self.text },
            }),
            Protocol::Ollama => json!({ "error": self.text }),
        }
    }
}

/// A request without anything that has to be refused.
#[derive(Debug, PartialEq)]
pub struct Checked {
    /// The model that it asks for.
    pub model: String,
    /// Where that is in the text.
    at: Range<usize>,
}

impl Checked {
    /// The same request for what the model server calls this model.
    pub fn with_model(&self, text: &str, model: &str) -> String {
        let model = Value::from(model).to_string();
        let mut new = String::with_capacity(text.len() + model.len());
        new.push_str(&text[..self.at.start]);
        new.push_str(&model);
        new.push_str(&text[self.at.end..]);
        new
    }
}

const FETCHES: &str = "the model server would fetch it from its own network. Send the picture \
    itself as a data: address.";
const UNKNOWN: &str = "it isn't known to be harmless on every model server. Leave it out.";
const TWICE: &str = "it is there more than once.";
const FORM: &str = "it isn't in the form that this model needs.";
const ONE_ANSWER: &str = "each request gets one answer. Send another request for the next one.";
const TOOLS: &str = "only tools that your own program runs can be used.";

pub fn check(protocol: Protocol, text: &str) -> Result<Checked, Refusal> {
    match protocol {
        Protocol::ChatCompletions => chat_completions(text),
        // Nothing takes requests in these yet.
        Protocol::Messages | Protocol::Responses | Protocol::Ollama => Err(Refusal::unreadable()),
    }
}

/// Reads a request in the form of OpenAI's Chat Completions.
fn chat_completions(text: &str) -> Result<Checked, Refusal> {
    const REQUEST: &[&str] = &[
        "model",
        "messages",
        "tools",
        "tool_choice",
        "parallel_tool_calls",
        "stream",
        "stream_options",
        "max_tokens",
        "max_completion_tokens",
        "temperature",
        "top_p",
        "top_k",
        "min_p",
        "presence_penalty",
        "frequency_penalty",
        "repetition_penalty",
        "repeat_penalty",
        "seed",
        "stop",
        "n",
        "logprobs",
        "top_logprobs",
        "logit_bias",
        "response_format",
        "reasoning_effort",
        "chat_template_kwargs",
        "prompt_cache_key",
        "metadata",
        "service_tier",
        "store",
        "user",
        "verbosity",
    ];
    // vLLM once let these replace the whole template, which could keep it busy for good.
    const TEMPLATE: &[&str] = &[
        "clear_thinking",
        "enable_thinking",
        "preserve_thinking",
        "reasoning_effort",
        "thinking",
        "thinking_budget",
    ];
    let request: &RawValue = serde_json::from_str(text).map_err(|_| Refusal::unreadable())?;
    let request = fields(request, "", REQUEST)?;
    let model = request.get("model").ok_or_else(Refusal::unreadable)?;
    let name = string(model, "model")?;
    if let Some(count) = request.get("n")
        && count.get() != "1"
    {
        return Err(Refusal::part("n".into(), ONE_ANSWER));
    }
    if let Some(template) = request.get("chat_template_kwargs") {
        fields(template, "chat_template_kwargs", TEMPLATE)?;
    }
    if let Some(tools) = request.get("tools") {
        each(tools, "tools", |tool, at| {
            let tool = fields(tool, at, &["type", "function", "cache_control"])?;
            match tool.get("type").map(|kind| string(kind, at)).transpose()? {
                Some(kind) if kind == "function" => Ok(()),
                _ => Err(Refusal::part(at.into(), TOOLS)),
            }
        })?;
    }
    let messages = request.get("messages").ok_or_else(Refusal::unreadable)?;
    each(messages, "messages", chat_message)?;
    // Both are in the same text.
    let start = model.get().as_ptr() as usize - text.as_ptr() as usize;
    Ok(Checked {
        model: name.into_owned(),
        at: start..start + model.get().len(),
    })
}

fn chat_message(message: &RawValue, at: &str) -> Result<(), Refusal> {
    const MESSAGE: &[&str] = &[
        "role",
        "content",
        "name",
        "tool_calls",
        "tool_call_id",
        "refusal",
        "reasoning",
        "reasoning_content",
        "reasoning_text",
        "reasoning_details",
    ];
    let message = fields(message, at, MESSAGE)?;
    let Some(content) = message.get("content") else {
        return Ok(());
    };
    let at = format!("{at}.content");
    if content.get().starts_with('"') {
        return Ok(());
    }
    each(content, &at, chat_part)
}

/// Model servers go by the names of the fields when `type` is missing or wrong, so both count.
fn chat_part(part: &RawValue, at: &str) -> Result<(), Refusal> {
    const PART: &[&str] = &[
        "type",
        "text",
        "refusal",
        "image_url",
        "input_audio",
        "cache_control",
    ];
    let part = fields(part, at, PART)?;
    let kind = part.get("type").map(|kind| string(kind, at)).transpose()?;
    let kind = kind.unwrap_or_default();
    let only = |name: &str| {
        let fits = |one: &str| ["type", "cache_control", name].contains(&one);
        kind == name && part.0.iter().all(|(one, _)| fits(one))
    };
    if only("text") || only("refusal") {
        return Ok(());
    }
    if only("image_url") {
        let at = format!("{at}.image_url");
        let picture = part.get("image_url");
        let picture = picture.ok_or_else(|| Refusal::part(at.clone(), FORM))?;
        let picture = fields(picture, &at, &["url", "detail"])?;
        let url = picture.get("url").map(|url| string(url, &at)).transpose()?;
        return match url {
            Some(url) if is_picture(&url) => Ok(()),
            _ => Err(Refusal::part(at, FETCHES)),
        };
    }
    if only("input_audio") {
        let at = format!("{at}.input_audio");
        let audio = part.get("input_audio");
        let audio = audio.ok_or_else(|| Refusal::part(at.clone(), FORM))?;
        let audio = fields(audio, &at, &["data", "format"])?;
        let data = audio
            .get("data")
            .map(|data| string(data, &at))
            .transpose()?;
        return match data {
            Some(data) if is_base64(&data) => Ok(()),
            _ => Err(Refusal::part(at, FORM)),
        };
    }
    Err(Refusal::part(at.into(), FORM))
}

/// Whether this address has the picture itself in it.
fn is_picture(url: &str) -> bool {
    let kind = url.strip_prefix("data:image/");
    let parts = kind.and_then(|rest| rest.split_once(";base64,"));
    parts.is_some_and(|(kind, data)| {
        let is_plain = |one: u8| one.is_ascii_alphanumeric() || b"+-.".contains(&one);
        kind.len() < 50 && kind.bytes().all(is_plain) && is_base64(data)
    })
}

/// Can't be an address or a path, because those have other characters or are far shorter than any
/// file.
fn is_base64(data: &str) -> bool {
    let data = data.trim_end_matches('=');
    let is_part = |one: u8| one.is_ascii_alphanumeric() || b"+/\r\n".contains(&one);
    !data.starts_with('/') && data.bytes().all(is_part)
}

/// Decoded, but only copied if that changes it.
fn string<'a>(value: &'a RawValue, at: &str) -> Result<Cow<'a, str>, Refusal> {
    #[derive(Deserialize)]
    struct Text<'a>(#[serde(borrow)] Cow<'a, str>);
    let text: Result<Text, _> = serde_json::from_str(value.get());
    let text = text.map_err(|_| Refusal::part(at.into(), FORM))?;
    Ok(text.0)
}

/// Only ones that were expected, and each once.
struct Fields<'a>(Vec<(&'static str, &'a RawValue)>);

impl<'a> Fields<'a> {
    /// Nothing if it is `null`, which means the same.
    fn get(&self, name: &str) -> Option<&'a RawValue> {
        let found = self.0.iter().find(|(one, _)| *one == name)?.1;
        (found.get() != "null").then_some(found)
    }
}

/// Reads an object without decoding what is in it. So a large request never takes much more
/// memory than its text.
fn fields<'a>(
    object: &'a RawValue,
    at: &str,
    known: &'static [&'static str],
) -> Result<Fields<'a>, Refusal> {
    let path = |name: &str| {
        let name: String = name.chars().filter(|one| !one.is_control()).collect();
        let name: String = name.chars().take(60).collect();
        if at.is_empty() {
            name
        } else {
            format!("{at}.{name}")
        }
    };
    let found = Known(known).deserialize(&mut serde_json::Deserializer::from_str(object.get()));
    match found.map_err(|_| match at {
        "" => Refusal::unreadable(),
        at => Refusal::part(at.into(), FORM),
    })? {
        Read::Fields(fields) => Ok(Fields(fields)),
        Read::Unknown(name) => Err(Refusal::part(path(&name), UNKNOWN)),
        Read::Twice(name) => Err(Refusal::part(path(name), TWICE)),
    }
}

struct Known(&'static [&'static str]);

enum Read<'a> {
    Fields(Vec<(&'static str, &'a RawValue)>),
    Unknown(String),
    Twice(&'static str),
}

impl<'de> DeserializeSeed<'de> for Known {
    type Value = Read<'de>;

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<Read<'de>, D::Error> {
        from.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Known {
    type Value = Read<'de>;

    fn expecting(&self, to: &mut fmt::Formatter) -> fmt::Result {
        to.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Read<'de>, A::Error> {
        let mut found = Vec::new();
        while let Some(name) = map.next_key::<String>()? {
            let known = self.0.iter().find(|known| **known == name);
            let wrong = match known {
                None => Read::Unknown(name),
                Some(known) if found.iter().any(|(one, _)| one == known) => Read::Twice(known),
                Some(known) => {
                    found.push((*known, map.next_value()?));
                    continue;
                }
            };
            map.next_value::<IgnoredAny>()?;
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            return Ok(wrong);
        }
        Ok(Read::Fields(found))
    }
}

/// Checks the items of a list one after the other, up to the first that is refused.
fn each(
    list: &RawValue,
    at: &str,
    check: impl Fn(&RawValue, &str) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    let all = Each { at, check };
    let done = all.deserialize(&mut serde_json::Deserializer::from_str(list.get()));
    done.unwrap_or_else(|_| Err(Refusal::part(at.into(), FORM)))
}

struct Each<'a, C> {
    at: &'a str,
    check: C,
}

impl<'de, C: Fn(&RawValue, &str) -> Result<(), Refusal>> DeserializeSeed<'de> for Each<'_, C> {
    type Value = Result<(), Refusal>;

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<Self::Value, D::Error> {
        from.deserialize_seq(self)
    }
}

impl<'de, C: Fn(&RawValue, &str) -> Result<(), Refusal>> Visitor<'de> for Each<'_, C> {
    type Value = Result<(), Refusal>;

    fn expecting(&self, to: &mut fmt::Formatter) -> fmt::Result {
        to.write_str("a list")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Self::Value, A::Error> {
        let mut index = 0;
        while let Some(item) = items.next_element::<&RawValue>()? {
            if let Err(refusal) = (self.check)(item, &format!("{}[{index}]", self.at)) {
                while items.next_element::<IgnoredAny>()?.is_some() {}
                return Ok(Err(refusal));
            }
            index += 1;
        }
        Ok(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The part that is refused in a request with these additional fields.
    fn refused(more: &str) -> String {
        let text = format!(r#"{{"model":"Coder","messages":[],{more}}}"#);
        let refusal = chat_completions(&text).expect_err(more);
        assert_eq!(refusal.status, 400);
        refusal.part.unwrap_or(refusal.text)
    }

    fn in_a_message(part: &str) -> String {
        let text = format!(
            r#"{{"model":"Coder","messages":[{{"role":"user","content":[{{"type":"text","text":"a"}},{part}]}}]}}"#
        );
        let refusal = chat_completions(&text).expect_err(part);
        refusal.part.unwrap_or(refusal.text)
    }

    #[test]
    fn ordinary_requests_only_get_another_model_name() {
        // As OpenCode sends them.
        let text = r#"{ "messages":[{"role":"system","content":"Be \u0062rief."},
            {"role":"user","content":[{"type":"text","text":"What is this?"},
                {"type":"image_url","image_url":{"url":"data:image\/png;base64,iVBORw0KGgo="}}]},
            {"role":"assistant","content":null,"reasoning_content":"Hm","tool_calls":[
                {"id":"1","type":"function","function":{"name":"shell","arguments":"{\"model\":1}"}}]},
            {"role":"tool","tool_call_id":"1","content":"http://192.168.1.1/"}],
            "model" : "C\u006fder" ,"stream":true,"stream_options":{"include_usage":true},
            "tools":[{"type":"function","function":{"name":"shell","parameters":{"model":{},"Model":{}}}}],
            "max_tokens":8192,"temperature":0.1,"n":null}"#;
        let checked = chat_completions(text).unwrap();
        assert_eq!(checked.model, "Coder");
        let expected = text.replace(r#""C\u006fder""#, r#""org/a \"b\"""#);
        assert_eq!(checked.with_model(text, r#"org/a "b""#), expected);
    }

    #[test]
    fn nobody_can_name_a_second_model() {
        for (more, part) in [
            (r#""model":"b""#, "model"),
            (r#""\u006dodel":"b""#, "model"),
            (r#""Model":"b""#, "Model"),
            (r#""models":["b"]"#, "models"),
            (r#""messages":[]"#, "messages"),
        ] {
            assert_eq!(refused(more), part);
        }
    }

    #[test]
    fn nothing_makes_the_model_server_do_more() {
        for (more, part) in [
            (r#""tools":[{"type":"web_search"}]"#, "tools[0]"),
            (r#""tools":[{"function":{}}]"#, "tools[0]"),
            (
                r#""tools":[{"type":"mcp","server_url":"http://10.0.0.1"}]"#,
                "tools[0].server_url",
            ),
            (r#""web_search_options":{}"#, "web_search_options"),
            (r#""mcp_servers":[]"#, "mcp_servers"),
            (r#""keep_alive":-1"#, "keep_alive"),
            // Go ignores case, also for this sign for Kelvin.
            ("\"\u{212a}eep_alive\":-1", "\u{212a}eep_alive"),
            (r#""options":{"num_ctx":9}"#, "options"),
            (r#""n":100"#, "n"),
            (r#""chat_template":"x""#, "chat_template"),
            (
                r#""chat_template_kwargs":{"chat_template":"x"}"#,
                "chat_template_kwargs.chat_template",
            ),
            (r#""prompt_embeds":"x""#, "prompt_embeds"),
        ] {
            assert_eq!(refused(more), part);
        }
    }

    #[test]
    fn nothing_makes_the_model_server_fetch_something() {
        for (part, at) in [
            (
                r#"{"type":"image_url","image_url":{"url":"http://192.168.1.1/a.png"}}"#,
                ".image_url",
            ),
            (
                r#"{"type":"image_url","image_url":{"url":"\u0068ttp://a"}}"#,
                ".image_url",
            ),
            (
                r#"{"type":"image_url","image_url":{"url":"file:///etc/passwd"}}"#,
                ".image_url",
            ),
            (
                r#"{"type":"image_url","image_url":{"url":"data:text/html;base64,aaaa"}}"#,
                ".image_url",
            ),
            (
                r#"{"type":"image_url","image_url":"http://a"}"#,
                ".image_url",
            ),
            (
                r#"{"type":"image_url","image_url":{"url":"data:image/png;base64,aa","url":"http://a"}}"#,
                ".image_url.url",
            ),
            (
                r#"{"type":"image_url","image_url":{"Url":"http://a"}}"#,
                ".image_url.Url",
            ),
            (r#"{"image_url":{"url":"http://a"}}"#, ""),
            (
                r#"{"type":"text","text":"a","image_url":{"url":"http://a"}}"#,
                "",
            ),
            (
                r#"{"type":"video_url","video_url":{"url":"http://a"}}"#,
                ".video_url",
            ),
            (
                r#"{"type":"text","audio_url":{"url":"http://a"}}"#,
                ".audio_url",
            ),
            (r#"{"type":"file","file":{"file_id":"1"}}"#, ".file"),
            (
                r#"{"type":"input_audio","input_audio":{"data":"http://a","format":"wav"}}"#,
                ".input_audio",
            ),
            (
                r#"{"type":"input_audio","input_audio":{"data":"/etc/passwd","format":"wav"}}"#,
                ".input_audio",
            ),
            (r#""http://a""#, ""),
        ] {
            assert_eq!(in_a_message(part), format!("messages[0].content[1]{at}"));
        }
    }

    #[test]
    fn a_refusal_says_what_to_do() {
        let text = r#"{"model":"Coder","messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"http://a"}}]}]}"#;
        let refusal = chat_completions(text).unwrap_err();
        let body = refusal.body(Protocol::ChatCompletions);
        assert_eq!(body["error"]["param"], "messages[0].content[0].image_url");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(message.contains("fetch it from its own network. Send"));
        assert_eq!(refusal.body(Protocol::Ollama)["error"], message);

        let deep = "[".repeat(100_000);
        for text in ["", "[]", "{}", r#"{"model":1,"messages":[]}"#, &deep] {
            assert_eq!(
                chat_completions(text).unwrap_err().status,
                400,
                "{text:.40}"
            );
        }
    }
}
