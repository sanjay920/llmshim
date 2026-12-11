//! The bound on reasoning metadata that one request may carry.
//!
//! Replaying reasoning builds derived copies of every block (a normalized block, its
//! provenance and its payload), so a request is charged a multiple of its raw
//! size. The bound keeps that memory finite. Who may set it depends on who sends the request.
//!
//! * A library caller sends its own requests, so the default is high: [`ReasoningLimits::LIBRARY`].
//! * The proxy and the gateway take requests from clients that may not be trusted, so building
//!   either HTTP application makes [`ReasoningLimits::GATEWAY`] the default
//!   (see [`use_gateway_limits`]). A process that serves HTTP and also wants a higher bound
//!   sets it with [`set_limits`] or the environment.
//!
//! The order of precedence is: [`set_limits`], then the environment
//! (`LLMSHIM_REASONING_MAX_BYTES` and `LLMSHIM_REASONING_MAX_RECORDS`, each read once), then the
//! default for the mode. A request that goes over the bound still fails with
//! "request reasoning metadata exceeds derived size limit". The provider's own body limit stays
//! the real ceiling for what a provider accepts.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, RwLock};

/// A bound on the derived memory of the reasoning metadata in one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReasoningLimits {
    /// Derived bytes, counted with the copy factors of the replay filter.
    pub max_bytes: usize,
    /// Reasoning records: blocks and tool-call signatures.
    pub max_records: usize,
}

impl ReasoningLimits {
    /// Default for a library caller that sends its own requests: 256 MiB and 262,144 records.
    /// A request that is about 64 MiB of real reasoning fits. This is above every provider's
    /// body limit, so the provider is the ceiling and this is only the memory guard.
    pub const LIBRARY: Self = Self::new(256 * 1024 * 1024, 262_144);
    /// Default for a process that serves HTTP (the proxy and the gateway): 16 MiB and 16,384 records.
    pub const GATEWAY: Self = Self::new(16 * 1024 * 1024, 16_384);

    pub const fn new(max_bytes: usize, max_records: usize) -> Self {
        Self {
            max_bytes,
            max_records,
        }
    }
}

impl Default for ReasoningLimits {
    fn default() -> Self {
        Self::LIBRARY
    }
}

static EXPLICIT: RwLock<Option<ReasoningLimits>> = RwLock::new(None);
static GATEWAY_MODE: AtomicBool = AtomicBool::new(false);
static ENVIRONMENT: OnceLock<(Option<usize>, Option<usize>)> = OnceLock::new();

/// Set the bound for this process. It takes precedence over the environment and the default,
/// and applies to the next request. [`clear_limits`] removes it.
pub fn set_limits(limits: ReasoningLimits) {
    *EXPLICIT.write().unwrap_or_else(|e| e.into_inner()) = Some(limits);
}

/// Remove a bound set with [`set_limits`].
pub fn clear_limits() {
    *EXPLICIT.write().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Use [`ReasoningLimits::GATEWAY`] as the default, for a process that serves clients that may
/// not be trusted. Building the proxy or gateway application calls it. The environment and
/// [`set_limits`] still take precedence.
pub fn use_gateway_limits() {
    GATEWAY_MODE.store(true, Ordering::Relaxed);
}

/// The bound that applies now.
pub fn limits() -> ReasoningLimits {
    if let Some(limits) = *EXPLICIT.read().unwrap_or_else(|e| e.into_inner()) {
        return limits;
    }
    let base = if GATEWAY_MODE.load(Ordering::Relaxed) {
        ReasoningLimits::GATEWAY
    } else {
        ReasoningLimits::LIBRARY
    };
    let (bytes, records) = *ENVIRONMENT.get_or_init(|| {
        (
            parse(std::env::var("LLMSHIM_REASONING_MAX_BYTES").ok()),
            parse(std::env::var("LLMSHIM_REASONING_MAX_RECORDS").ok()),
        )
    });
    ReasoningLimits::new(
        bytes.unwrap_or(base.max_bytes),
        records.unwrap_or(base.max_records),
    )
}

/// A value that is not a whole number is ignored, and the default stays.
fn parse(value: Option<String>) -> Option<usize> {
    let parsed = value.as_ref()?.trim().replace('_', "").parse().ok();
    if parsed.is_none() {
        eprintln!("llmshim: ignoring a reasoning limit that is not a whole number");
    }
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;

    // The library bound must stay far above the gateway bound.
    const _: () = {
        assert!(ReasoningLimits::LIBRARY.max_bytes >= 16 * ReasoningLimits::GATEWAY.max_bytes);
        assert!(ReasoningLimits::LIBRARY.max_records >= 16 * ReasoningLimits::GATEWAY.max_records);
    };

    #[test]
    fn the_default_is_the_library_bound() {
        assert_eq!(ReasoningLimits::default(), ReasoningLimits::LIBRARY);
    }

    #[test]
    fn environment_values_parse_and_a_bad_value_is_ignored() {
        assert_eq!(parse(Some("1048576".into())), Some(1_048_576));
        assert_eq!(parse(Some(" 4_096 ".into())), Some(4_096));
        assert_eq!(parse(Some("lots".into())), None);
        assert_eq!(parse(Some("-1".into())), None);
        assert_eq!(parse(None), None);
    }
}
