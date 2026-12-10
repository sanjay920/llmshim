//! The pure half of the ChatGPT stream: classify one event and turn it into a chat chunk. Nothing here reads the
//! network, the clock or a file, so it builds without the `transport` feature.
use super::{transform_response, translator};
use crate::{
    error::{Result, ShimError},
    provider::Provider,
};
use serde_json::{json, Value};

pub(super) fn auth_error(status: u16, message: &str) -> ShimError {
    ShimError::ProviderError {
        status,
        body: format!("ChatGPT: {message}"),
        retry_after: None,
    }
}

pub(super) fn stream_error(message: &str) -> ShimError {
    ShimError::Stream(format!("ChatGPT: {message}"))
}

pub(super) fn terminal(event: &Value) -> Result<bool> {
    let kind = event["type"].as_str().unwrap_or("");
    match kind {
        "error" | "response.failed" => Err(auth_error(502, "upstream response failed")),
        "response.completed" | "response.incomplete" => {
            let expected = if kind == "response.completed" {
                "completed"
            } else {
                "incomplete"
            };
            if event["response"]["status"] != expected || !event["response"]["error"].is_null() {
                return Err(stream_error("invalid terminal response"));
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

pub(crate) fn transform_chunk(
    model: &str,
    chunk: &str,
    ids: crate::ids::SharedIds,
) -> Result<Option<String>> {
    if chunk.trim().is_empty() || chunk.trim() == "[DONE]" {
        return Ok(None);
    }
    let event: Value = match crate::json_bounds::parse_str(chunk, crate::json_bounds::Limits::SSE) {
        Ok(value) => value,
        Err(crate::json_bounds::ParseError::Malformed(_)) => {
            return Err(stream_error("invalid SSE JSON"))
        }
        Err(crate::json_bounds::ParseError::Complexity) => {
            return Err(stream_error("upstream JSON exceeds complexity limit"))
        }
    };
    if terminal(&event)? {
        let mut response = event["response"].clone();
        if !response["output"].is_array() {
            response["output"] = json!([]);
        }
        let completion = transform_response(model, response, ids.clone())?;
        return Ok(Some(json!({
            "id": completion["id"], "object": "chat.completion.chunk", "model": completion["model"],
            "choices": [{"index": 0, "delta": {}, "finish_reason": completion["choices"][0]["finish_reason"]}],
            "usage": completion["usage"]
        }).to_string()));
    }
    translator(ids).transform_stream_chunk(&format!("chatgpt/{model}"), chunk)
}
