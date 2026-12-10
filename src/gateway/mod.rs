//! Authenticated gateway transport seam (plan §5).
//!
//! One transport abstraction, three injectable implementations:
//! - [`super::super::simulated::SimulatedEngines`]: offline in-process
//!   twin of both engines used by the CLI demo and the integration
//!   suite (no network).
//! - a fixture transport assembled from recorded contract envelopes.
//! - [`HttpTransport`]: the real reqwest client (JWT + `Part-Id`,
//!   timeouts, sanitized errors). Compile-only at rest: no test opens a
//!   network connection.

pub mod marketing_engine;
pub mod website_engine;

use std::pin::Pin;
use std::time::Duration;

use serde_json::Value;

use crate::exit_codes::WmsError;

/// A typed gateway call: the frozen contract operation name, the
/// response payload field name (`PascalCase` mutation class), and the
/// argument variables. GraphQL documents are static templates per
/// operation; no dynamic JSON is constructed at call sites.
#[derive(Debug, Clone)]
pub struct GatewayCall {
    /// Frozen contract operation name, e.g. `prepareLeadHandoff`.
    pub operation: String,
    /// Envelope payload field, e.g. `PrepareLeadHandoff`.
    pub field: String,
    /// Operation arguments as a JSON object.
    pub variables: Value,
}

pub type TransportFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Value, GatewayFailure>> + Send + 'a>>;

/// Transport-level failures. Never carry upstream response bodies (PII
/// or otherwise): every variant is a sanitized generic condition.
#[derive(Debug, Clone, thiserror::Error)]
pub enum GatewayFailure {
    #[error("gateway unreachable or timed out")]
    Unreachable,
    #[error("gateway did not return a parseable GraphQL envelope")]
    BadEnvelope,
    #[error("gateway rejected the HTTP request (status {0})")]
    Http(u16),
    #[error("operation {0} is not served by this transport")]
    UnsupportedOperation(String),
}

/// Injectable gateway transport.
pub trait Transport: Send + Sync + 'static {
    fn call(&self, call: GatewayCall) -> TransportFuture<'_>;
}

/// The reqwest-backed transport. Built with timeouts and sanitized
/// errors; exercised only against a real gateway endpoint, never in
/// tests.
pub struct HttpTransport {
    client: reqwest::Client,
    base_url: String,
    endpoint_id: String,
    part_id: String,
    bearer_token: String,
}

impl HttpTransport {
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

    /// Credential material comes from the caller's secret resolution;
    /// it is never logged and never appears in error payloads.
    pub fn new(
        base_url: String,
        endpoint_id: String,
        part_id: String,
        bearer_token: String,
        timeout: Duration,
    ) -> Result<Self, WmsError> {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|error| WmsError::Transport(format!("http client build failed: {error}")))?;
        Ok(Self {
            client,
            base_url,
            endpoint_id,
            part_id,
            bearer_token,
        })
    }
}

impl Transport for HttpTransport {
    fn call(&self, call: GatewayCall) -> TransportFuture<'_> {
        Box::pin(async move {
            let document =
                website_engine::graphql_document(call.operation.as_str(), call.field.as_str())
                    .map_err(|_| GatewayFailure::UnsupportedOperation(call.operation.clone()))?;

            let response = self
                .client
                .post(&self.base_url)
                .header("Authorization", format!("Bearer {}", self.bearer_token))
                .header("Part-Id", &self.part_id)
                .header("Endpoint-Id", &self.endpoint_id)
                .json(&serde_json::json!({
                    "query": document,
                    "variables": call.variables,
                }))
                .send()
                .await
                .map_err(|_error| GatewayFailure::Unreachable)?;

            let status = response.status();
            if !status.is_success() {
                return Err(GatewayFailure::Http(status.as_u16()));
            }
            let body: Value = response
                .json()
                .await
                .map_err(|_| GatewayFailure::BadEnvelope)?;
            if body.get("errors").is_some() && body.get("data").is_none() {
                return Err(GatewayFailure::BadEnvelope);
            }
            body.get("data").cloned().ok_or(GatewayFailure::BadEnvelope)
        })
    }
}
