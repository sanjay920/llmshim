//! The environment sets the reasoning bound (for the proxy), and `set_limits` still wins.
//! One test function, and the variables are set before the first read: the bound reads them once.

use llmshim::reasoning::{clear_limits, limits, set_limits, use_gateway_limits, ReasoningLimits};

#[test]
fn environment_sets_each_value_and_an_explicit_bound_wins() {
    std::env::set_var("LLMSHIM_REASONING_MAX_BYTES", "4096");
    std::env::set_var("LLMSHIM_REASONING_MAX_RECORDS", "not a number");

    // Bytes come from the environment. A bad records value is ignored: the default stays.
    assert_eq!(
        limits(),
        ReasoningLimits::new(4096, ReasoningLimits::LIBRARY.max_records)
    );
    use_gateway_limits();
    assert_eq!(
        limits(),
        ReasoningLimits::new(4096, ReasoningLimits::GATEWAY.max_records)
    );

    set_limits(ReasoningLimits::new(7, 3));
    assert_eq!(limits(), ReasoningLimits::new(7, 3));
    clear_limits();
    assert_eq!(limits().max_bytes, 4096);
}
