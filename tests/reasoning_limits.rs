//! The library default for the reasoning bound, and a bound the caller sets.
//! One test function: the bound is process-wide, and tests in a file run in parallel.

use llmshim::error::ShimError;
use llmshim::provider::Provider;
use llmshim::providers::openai::OpenAi;
use llmshim::reasoning::{
    clear_limits, filter_reasoning_for_target, limits, set_limits, ReasoningLimits,
};
use serde_json::{json, Value};

const LIMIT_ERROR: &str = "request reasoning metadata exceeds derived size limit";

/// An assistant turn with one reasoning text of `bytes` bytes. The filter charges about four copies of it.
fn turn(bytes: usize) -> Value {
    json!({
        "role": "assistant",
        "content": "answer",
        "reasoning_content": "x".repeat(bytes),
        "reasoning_origin": {
            "provider": "openai",
            "model": "gpt-5.6-luna",
            "family": "gpt",
            "wire": "openai-chat",
            "received_at": "2026-09-22T00:00:00Z"
        }
    })
}

fn filter(message: &mut Value) -> llmshim::error::Result<()> {
    let target = OpenAi::new("key".into()).replay_target("gpt-5.6-luna");
    filter_reasoning_for_target(message, &target)
}

fn assert_limit(result: llmshim::error::Result<()>) {
    match result {
        Err(ShimError::ProviderError {
            status: 400, body, ..
        }) => assert_eq!(body, LIMIT_ERROR),
        other => panic!("expected the size limit error, got {other:?}"),
    }
}

#[test]
fn library_default_is_high_and_the_caller_can_set_it() {
    assert_eq!(limits(), ReasoningLimits::LIBRARY);

    // About 24 MiB charged: the old fixed 16 MiB refused this, the library default accepts it.
    let mut long_run = turn(6 * 1024 * 1024);
    filter(&mut long_run).expect("a long local run is under the library bound");

    // A caller bound below the request is honoured, with the same error as before.
    set_limits(ReasoningLimits::new(1024 * 1024, 1_000));
    assert_eq!(limits(), ReasoningLimits::new(1024 * 1024, 1_000));
    let mut over = turn(2 * 1024 * 1024);
    let original = over.clone();
    assert_limit(filter(&mut over));
    assert_eq!(over, original, "a refused message is not changed");

    // The record bound is honoured on its own.
    set_limits(ReasoningLimits::new(usize::MAX, 0));
    assert_limit(filter(&mut turn(16)));

    // A caller bound above the request lets it through.
    set_limits(ReasoningLimits::new(512 * 1024 * 1024, 1_000));
    filter(&mut turn(6 * 1024 * 1024)).expect("a raised bound accepts it");

    // Clearing goes back to the library default.
    clear_limits();
    assert_eq!(limits(), ReasoningLimits::LIBRARY);
    filter(&mut turn(6 * 1024 * 1024)).unwrap();
}
