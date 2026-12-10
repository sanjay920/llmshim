//! Where the pure transforms get their ids and their time.
//!
//! The request and response transforms mint tool-call scopes and stamp the time a reasoning block was received.
//! A host with no random-number generator or clock (a WebAssembly module, a test that replays recorded traffic)
//! supplies an [`IdSource`], and then one source gives the same request bytes and the same response values on every
//! run. The source travels with the value that already carries the target of a call (`ReplayTarget`) and with each
//! provider, so no global state is involved.
//!
//! With the `transport` feature (the default) a provider starts with [`SystemIds`], which is the random uuid and the
//! wall clock that the transforms always used. Without it there is no default: a build must call `with_ids` on each
//! provider it builds, and the first mint through a provider that was not given a source stops with a message that
//! names `with_ids`.
use chrono::{DateTime, Utc};
use std::{fmt::Debug, sync::Arc};
use uuid::Uuid;

/// A source of unique ids and of the current time.
pub trait IdSource: Debug + Send + Sync {
    /// A fresh id. Two calls on one source never return the same value.
    fn next_uuid(&self) -> Uuid;
    /// The time to record as "now".
    fn now(&self) -> DateTime<Utc>;
}

/// A source shared between a provider and the values it builds.
pub type SharedIds = Arc<dyn IdSource>;

/// Random version 4 uuids and the system clock.
#[cfg(feature = "transport")]
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemIds;

#[cfg(feature = "transport")]
impl IdSource for SystemIds {
    fn next_uuid(&self) -> Uuid {
        Uuid::new_v4()
    }
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// What a provider holds until the caller supplies a source: the system source with `transport`, a stop without it.
pub fn default_ids() -> SharedIds {
    #[cfg(feature = "transport")]
    {
        Arc::new(SystemIds)
    }
    #[cfg(not(feature = "transport"))]
    {
        Arc::new(Unsupplied)
    }
}

#[cfg(not(feature = "transport"))]
#[derive(Debug)]
struct Unsupplied;

#[cfg(not(feature = "transport"))]
impl IdSource for Unsupplied {
    fn next_uuid(&self) -> Uuid {
        unsupplied()
    }
    fn now(&self) -> DateTime<Utc> {
        unsupplied()
    }
}

#[cfg(not(feature = "transport"))]
fn unsupplied() -> ! {
    panic!("llmshim was built without the `transport` feature, so there is no default id source: supply an `llmshim::ids::IdSource` with `with_ids` on the provider, the `ReplayTarget` or the `ToolCallMap`")
}
