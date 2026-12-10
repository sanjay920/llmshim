//! The transforms take their ids and their time from a source the caller supplies, so the same input gives the same
//! request bytes and the same response values on every run.
use chrono::{DateTime, TimeZone, Utc};
use llmshim::ids::{IdSource, SharedIds};
use llmshim::provider::Provider;
use llmshim::providers::{gemini::Gemini, openrouter::OpenRouter};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use uuid::Uuid;

/// Ids count up from one and the clock never moves.
#[derive(Debug, Default)]
struct Counting(AtomicU64);

impl IdSource for Counting {
    fn next_uuid(&self) -> Uuid {
        Uuid::from_u128(u128::from(self.0.fetch_add(1, Ordering::SeqCst)) + 1)
    }
    fn now(&self) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap()
    }
}

fn counting() -> SharedIds {
    Arc::new(Counting::default())
}

fn gemini(ids: SharedIds) -> Gemini {
    Gemini::new("test-key".into()).with_ids(ids)
}

fn openrouter(ids: SharedIds) -> OpenRouter {
    OpenRouter::new("test-key".into()).with_ids(ids)
}

fn tool_history() -> Value {
    json!({
        "model": "x",
        "messages": [
            {"role": "user", "content": "weather?"},
            {"role": "assistant", "content": "", "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": {"name": "get_weather", "arguments": "{\"city\":\"Paris\"}"}
            }]},
            {"role": "tool", "tool_call_id": "call_1", "content": "{\"temp\": 22}"},
        ],
    })
}

fn gemini_answer() -> Value {
    json!({
        "candidates": [{"content": {"parts": [
            {"functionCall": {"name": "get_weather", "args": {"city": "Paris"}}}
        ], "role": "model"}, "finishReason": "STOP"}],
        "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 5, "totalTokenCount": 15},
    })
}

fn chat_answer() -> Value {
    json!({
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": null, "reasoning": "thinking", "tool_calls": [{
                "id": "call_9", "type": "function",
                "function": {"name": "search", "arguments": "{\"q\":\"x\"}"}
            }]},
            "finish_reason": "tool_calls"
        }]
    })
}

#[test]
fn transforms_use_the_supplied_id_source() {
    // A Gemini request mints an id for each call in the history, and takes it from the source.
    let source = Arc::new(Counting::default());
    let first = gemini(source.clone())
        .transform_request("gemini-2.5-flash", &tool_history())
        .unwrap();
    // One draw for the request scope and one for the id minted for the call in the history.
    assert_eq!(
        source.0.load(Ordering::SeqCst),
        2,
        "the request transform must take every id from the supplied source"
    );
    let second = gemini(counting())
        .transform_request("gemini-2.5-flash", &tool_history())
        .unwrap();
    assert_eq!(first.body.to_string(), second.body.to_string());

    // The responses carry the response scope and the receipt time.
    let first = gemini(counting())
        .transform_response("gemini-2.5-flash", gemini_answer())
        .unwrap();
    let second = gemini(counting())
        .transform_response("gemini-2.5-flash", gemini_answer())
        .unwrap();
    assert_eq!(first, second);
    assert_ne!(
        first["choices"][0]["message"]["tool_calls"][0]["id"],
        json!(null)
    );

    // An OpenAI chat wire: request bytes and response values.
    let source = Arc::new(Counting::default());
    let first = openrouter(source.clone())
        .transform_request("x/y", &tool_history())
        .unwrap();
    // One draw for the request scope and one for the id minted for the call in the history.
    assert_eq!(source.0.load(Ordering::SeqCst), 2);
    let second = openrouter(counting())
        .transform_request("x/y", &tool_history())
        .unwrap();
    assert_eq!(first.body.to_string(), second.body.to_string());
    let first = openrouter(counting())
        .transform_response("x/y", chat_answer())
        .unwrap();
    let second = openrouter(counting())
        .transform_response("x/y", chat_answer())
        .unwrap();
    assert_eq!(first, second);
    assert!(
        first.to_string().contains("2026-01-02T03:04:05"),
        "the reasoning block must carry the supplied time: {first}"
    );
}

#[cfg(feature = "transport")]
#[test]
fn the_default_source_is_random() {
    let default_first = Gemini::new("test-key".into())
        .transform_response("gemini-2.5-flash", gemini_answer())
        .unwrap();
    let default_second = Gemini::new("test-key".into())
        .transform_response("gemini-2.5-flash", gemini_answer())
        .unwrap();
    assert_ne!(
        default_first, default_second,
        "the default source keeps minting random ids"
    );
}

#[test]
fn a_stream_takes_its_scope_from_the_supplied_source() {
    let run = || {
        let mut normalizer = openrouter(counting()).stream_normalizer("x/y");
        let chunk = json!({"choices": [{"index": 0, "delta": {"tool_calls": [{
            "index": 0, "id": "call_9", "type": "function",
            "function": {"name": "search", "arguments": "{\"q\":\"x\"}"}
        }]}, "finish_reason": null}]})
        .to_string();
        let done = json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]})
            .to_string();
        let mut out = Vec::new();
        for data in [chunk, done] {
            out.push(normalizer.push(&data).unwrap());
        }
        out.push(normalizer.finish().unwrap());
        out
    };
    assert_eq!(run(), run());
}

#[test]
fn a_streamed_thought_takes_its_time_from_the_supplied_source() {
    let stamp = "2026-01-02T03:04:05";
    // OpenAI chat wire: reasoning text in the delta.
    let mut chat = openrouter(counting()).stream_normalizer("x/y");
    let mut out = String::new();
    for data in [
        json!({"choices": [{"index": 0, "delta": {"reasoning": "hmm"}, "finish_reason": null}]}),
        json!({"choices": [{"index": 0, "delta": {"content": "hi"}, "finish_reason": "stop"}]}),
    ] {
        out.push_str(&chat.push(&data.to_string()).unwrap().unwrap_or_default());
    }
    out.push_str(&chat.finish().unwrap().unwrap_or_default());
    assert!(
        out.contains(stamp),
        "chat stream lost the supplied time: {out}"
    );

    // Gemini wire: a thought part with its signature.
    let mut gem = gemini(counting()).stream_normalizer("gemini-2.5-flash");
    let mut out = String::new();
    for data in [
        json!({"candidates": [{"content": {"role": "model", "parts": [
            {"text": "hmm", "thought": true, "thoughtSignature": "c2ln"}
        ]}}]}),
        json!({"candidates": [{"content": {"role": "model", "parts": [{"text": "hi"}]},
            "finishReason": "STOP"}]}),
    ] {
        out.push_str(&gem.push(&data.to_string()).unwrap().unwrap_or_default());
    }
    out.push_str(&gem.finish().unwrap().unwrap_or_default());
    assert!(
        out.contains(stamp),
        "gemini stream lost the supplied time: {out}"
    );
}
