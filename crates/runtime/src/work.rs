//! Host-independent scheduled/checklist worker seam.
//!
//! The runtime owns the worker task and shutdown lifecycle. A transport host
//! may provide the domain tick implementation while that implementation is
//! being migrated into typed runtime services.

use async_trait::async_trait;
use std::time::Duration;

use shared::error::Result;

#[async_trait]
pub trait WorkDriver: Send + Sync + std::fmt::Debug {
    async fn tick(&self) -> Result<()>;
    async fn next_delay(&self) -> Result<Duration>;
}
