mod metadata;
mod server;
#[cfg(test)]
mod testing;
mod token;

use std::sync::Arc;

use application::ports::Ledger;
use axum::{Router, routing::get};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
};

/// The OAuth authorization server whose access tokens the gateway in front of `/mcp` has already verified.
#[derive(Debug, Clone)]
pub struct Config {
    pub oauth_issuer: String,
}

/// `/mcp`, whose tools reach the books through `ledger`, and the OAuth Protected Resource Metadata (RFC 9728) that
/// points MCP clients at the authorization server.
pub fn router<L: Ledger + Send + 'static>(config: Config, ledger: L) -> Router {
    let ledger = Arc::new(ledger);
    let mcp = StreamableHttpService::new(
        move || {
            Ok(server::LedgyServer {
                ledger: Arc::clone(&ledger),
            })
        },
        Arc::new(NeverSessionManager::default()),
        StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_sse_keep_alive(None)
            // DNS-rebinding protection is for servers on localhost; API Gateway fronts this one.
            .disable_allowed_hosts(),
    );
    let metadata = get(metadata::protected_resource).with_state(Arc::new(config));
    Router::new()
        .nest_service("/mcp", mcp)
        .route("/.well-known/oauth-protected-resource", metadata.clone())
        .route("/.well-known/oauth-protected-resource/mcp", metadata)
}
