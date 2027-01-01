//! Benchmark query — the chat-driven sibling of the gateway's
//! `/benchmark-analytics/pivot` endpoint.
//!
//! Where the explorer (the desktop's Analytics → Explore tab) lets an operator
//! pivot benchmark data through a UI, this crate lets an *agent* pivot the same
//! data through a tool call from chat. Both reduce through the one pure
//! [`benchmarks::pivot`] function, so the two surfaces can never drift on
//! aggregation logic.
//!
//! ## Layout
//!
//! - The [`BenchmarkQueryBroker`] trait and the wire shapes
//!   ([`shared::api::BenchmarkPivotQuery`] / [`BenchmarkPivotResponse`]) live in
//!   the leaf crates (`tools` and `shared`) so neither `agent` nor this crate
//!   needs a dependency on the other for the type.
//! - The [`Broker`] impl + [`BenchmarkQueryTool`] + [`benchmark_tools`]
//!   factory live here.
//! - The runtime wires the broker onto `RuntimeGeneration` (an `Arc<Store>`
//!   handed in at construction) and the tool into the immutable catalog; the
//!   tool fires automatically inside an OxLoop turn. No separate launch
//!   endpoint, no SSE stream — synchronous inside the turn, like any tool call.
//!
//! ## Why no `runtime` dependency
//!
//! `runtime` depends on this crate (it constructs the broker in
//! `build_generation`), so this crate cannot depend back on `runtime`. The
//! list→pivot preamble that `runtime::analytics::compute_pivot` centralizes is
//! therefore inlined in [`Broker::pivot`]. The pure `benchmarks::pivot` itself
//! is shared — that is the load-bearing seam. Unlike the gateway analytics
//! handlers, the chat-side broker never triggers abandoned-run recovery: it is
//! declared read-only, so reads stay observational.

pub use broker::Broker;
pub use tool::{benchmark_tools, BenchmarkQueryTool};

mod broker;
mod tool;

#[cfg(test)]
mod tests;
