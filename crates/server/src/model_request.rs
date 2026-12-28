//! What a request to a shared model may contain. Model servers can do more than run models: they
//! fetch pictures from addresses, run tools of their own, or use another model than the one that
//! someone may use. So only what is known to be harmless passes, and in the exact spelling,
//! because some model servers ignore case. Nothing here changes a request, except for the name of
//! its model.

mod messages;
mod ollama;
mod responses;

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

    fn kind(&self, protocol: Protocol) -> &'static str {
        match self.status {
            404 => "not_found_error",
            429 => "rate_limit_error",
            400..500 => "invalid_request_error",
            _ if protocol == Protocol::Messages => "api_error",
            _ => "server_error",
        }
    }

    /// As programs expect it that speak this protocol.
    pub fn body(&self, protocol: Protocol) -> Value {
        let kind = self.kind(protocol);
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

    /// The same in the middle of an answer that comes in parts. Begins with the end of a part,
    /// because the last one may be incomplete.
    pub fn in_the_middle(&self, protocol: Protocol) -> String {
        let body = self.body(protocol);
        match protocol {
            Protocol::ChatCompletions => format!("\n\ndata: {body}\n\n"),
            Protocol::Messages => format!("\n\nevent: error\ndata: {body}\n\n"),
            Protocol::Responses => {
                let body = json!({
                    "type": "error", "code": self.kind(protocol), "message": self.text, "param": null,
                });
                format!("\n\nevent: error\ndata: {body}\n\n")
            }
            Protocol::Ollama => format!("\n{body}\n"),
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
    /// How many tokens of context it asks for. Only Ollama's own API can say that.
    context: Option<u64>,
}

impl Checked {
    /// `text` is the whole request that has these fields.
    fn new(text: &str, request: &Fields) -> Result<Self, Refusal> {
        let model = request.get("model").ok_or_else(Refusal::unreadable)?;
        let name = string(model, "model")?;
        // Both are in the same text.
        let start = model.get().as_ptr() as usize - text.as_ptr() as usize;
        Ok(Self {
            model: name.into_owned(),
            at: start..start + model.get().len(),
            context: None,
        })
    }

    /// Ollama loads a model again for another context, which everyone would wait for. Without one,
    /// it takes its own.
    pub fn fits(&self, protocol: Protocol, context: u64) -> Result<(), Refusal> {
        if protocol != Protocol::Ollama || self.context == Some(context) {
            return Ok(());
        }
        let text = format!(
            "Requests to this model need {CONTEXT} {context}. With another number, the model would \
             load again for everyone."
        );
        Err(Refusal {
            part: Some(CONTEXT.into()),
            ..Refusal::new(400, text)
        })
    }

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

const CONTEXT: &str = "options.num_ctx";
const FETCHES: &str = "the model server would fetch it from its own network. Send the file \
    itself as a data: address.";
const NOT_INSIDE: &str = "the model server would get it from somewhere else. Send the file itself \
    as base64.";
const UNKNOWN: &str = "it isn't known to be harmless on every model server. Leave it out.";
const TWICE: &str = "it is there more than once.";
const FORM: &str = "it isn't in the form that this model needs.";
const ONE_ANSWER: &str = "each request gets one answer. Send another request for the next one.";
const TOOLS: &str = "only tools that your own program runs can be used.";

pub fn check(protocol: Protocol, text: &str) -> Result<Checked, Refusal> {
    match protocol {
        Protocol::ChatCompletions => chat_completions(text),
        Protocol::Messages => messages::check(text),
        Protocol::Responses => responses::check(text),
        Protocol::Ollama => ollama::check(text),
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
        "prompt_cache_options",
        "prompt_cache_retention",
        "metadata",
        "safety_identifier",
        "service_tier",
        "store",
        "tool_stream",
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
    // Whoever sent the request runs both kinds.
    const TOOL: &Kinds = &[
        ("function", &["type", "function", "cache_control"]),
        ("custom", &["type", "custom", "cache_control"]),
    ];
    let request = request(text, REQUEST)?;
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
            one_of(tool, at, TOOL, |_| TOOLS).map(|_| ())
        })?;
    }
    let messages = request.get("messages").ok_or_else(Refusal::unreadable)?;
    each(messages, "messages", chat_message)?;
    Checked::new(text, &request)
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
        "reasoning_opaque",
    ];
    let message = fields(message, at, MESSAGE)?;
    let Some(content) = message.get("content") else {
        return Ok(());
    };
    text_or_each(content, &format!("{at}.content"), chat_part)
}

fn chat_part(part: &RawValue, at: &str) -> Result<(), Refusal> {
    const PART: &Kinds = &[
        ("text", &["type", "text", "cache_control"]),
        ("refusal", &["type", "refusal", "cache_control"]),
        ("image_url", &["type", "image_url", "cache_control"]),
        ("video_url", &["type", "video_url", "cache_control"]),
        ("input_audio", &["type", "input_audio", "cache_control"]),
        ("file", &["type", "file", "cache_control"]),
    ];
    let (kind, part) = one_of(part, at, PART, |_| UNKNOWN)?;
    let at = format!("{at}.{kind}");
    let inner = |known: &'static [&'static str]| {
        let inner = part.get(kind);
        let inner = inner.ok_or_else(|| Refusal::part(at.clone(), FORM))?;
        fields(inner, &at, known)
    };
    match kind {
        "image_url" => embedded(inner(&["url", "detail"])?.get("url"), &at, "image/"),
        "video_url" => embedded(inner(&["url"])?.get("url"), &at, "video/"),
        "file" => {
            let file = inner(&["filename", "file_data"])?;
            embedded(file.get("file_data"), &at, "")
        }
        "input_audio" => base64(inner(&["data", "format"])?.get("data"), &at),
        _ => Ok(()),
    }
}

/// An address that has to have the file itself in it, of a type that begins like this.
fn embedded(address: Option<&RawValue>, at: &str, kind: &str) -> Result<(), Refusal> {
    let address = address.map(|address| string(address, at)).transpose()?;
    let parts = address.as_ref().and_then(|address| {
        let rest = address.strip_prefix("data:")?;
        rest.split_once(";base64,")
    });
    match parts {
        Some((found, data)) if is_media_type(found, kind) && is_base64(data) => Ok(()),
        _ => Err(Refusal::part(at.into(), FETCHES)),
    }
}

/// A file without its type. Model servers only decode it, so it can't be an address or a path.
fn base64(data: Option<&RawValue>, at: &str) -> Result<(), Refusal> {
    let data = data.map(|data| string(data, at)).transpose()?;
    match data {
        Some(data) if is_base64(&data) => Ok(()),
        _ => Err(Refusal::part(at.into(), FORM)),
    }
}

fn is_media_type(text: &str, start: &str) -> bool {
    let is_plain = |one: u8| one.is_ascii_alphanumeric() || b"+-./".contains(&one);
    text.len() < 100 && text.starts_with(start) && text.bytes().all(is_plain)
}

fn is_base64(data: &str) -> bool {
    let is_part = |one: u8| one.is_ascii_alphanumeric() || b"+/\r\n".contains(&one);
    data.trim_end_matches('=').bytes().all(is_part)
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

/// The fields of a whole request.
fn request<'a>(text: &'a str, known: &'static [&'static str]) -> Result<Fields<'a>, Refusal> {
    let request: &RawValue = serde_json::from_str(text).map_err(|_| Refusal::unreadable())?;
    fields(request, "", known)
}

/// What an object may have, for each `type`. It's empty for those without one.
type Kinds = [(&'static str, &'static [&'static str])];

/// Reads an object whose `type` says what it may have. Model servers that don't look at the type
/// go by the names of the fields, so both have to fit. `otherwise` says why any other type is refused.
fn one_of<'a>(
    object: &'a RawValue,
    at: &str,
    kinds: &Kinds,
    otherwise: impl Fn(&str) -> &'static str,
) -> Result<(&'static str, Fields<'a>), Refusal> {
    #[derive(Deserialize)]
    struct Kind {
        r#type: Option<String>,
    }
    let kind: Result<Kind, _> = serde_json::from_str(object.get());
    let kind = kind.map_err(|_| Refusal::part(at.into(), FORM))?;
    let kind = kind.r#type.unwrap_or_default();
    let found = kinds.iter().find(|(one, _)| *one == kind);
    let (kind, known) = found.ok_or_else(|| Refusal::part(at.into(), otherwise(&kind)))?;
    Ok((kind, fields(object, at, known)?))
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

/// The same for something that can also be a text, which is always harmless.
fn text_or_each(
    value: &RawValue,
    at: &str,
    check: impl Fn(&RawValue, &str) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    if value.get().starts_with('"') {
        return Ok(());
    }
    each(value, at, check)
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
                {"type":"image_url","image_url":{"url":"data:image\/png;base64,iVBORw0KGgo="}},
                {"type":"image_url","image_url":{"url":"data:image/jpeg;base64,/9j/4AAQSkZJRg=="}},
                {"type":"video_url","video_url":{"url":"data:video/mp4;base64,AAAAIGZ0eXA="}},
                {"type":"input_audio","input_audio":{"data":"//uQxAAA","format":"mp3"}},
                {"type":"file","file":{"filename":"a.pdf",
                    "file_data":"data:application/pdf;base64,JVBERi0xLjQK"}}]},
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
                "tools[0]",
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
                ".image_url",
            ),
            (
                r#"{"type":"video_url","video_url":{"url":"http://a"}}"#,
                ".video_url",
            ),
            (
                r#"{"type":"text","audio_url":{"url":"http://a"}}"#,
                ".audio_url",
            ),
            (r#"{"type":"file","file":{"file_id":"1"}}"#, ".file.file_id"),
            (
                r#"{"type":"file","file":{"file_data":"https://a"}}"#,
                ".file",
            ),
            (
                r#"{"type":"input_audio","input_audio":{"data":"http://a","format":"wav"}}"#,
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
