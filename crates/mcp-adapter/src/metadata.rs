use std::sync::Arc;

use axum::{Json, extract::State, http::HeaderMap};
use serde_json::{Value, json};

use crate::Config;

pub(crate) async fn protected_resource(
    State(config): State<Arc<Config>>,
    headers: HeaderMap,
) -> Json<Value> {
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    Json(json!({
        "resource": format!("https://{host}/mcp"),
        "authorization_servers": [config.oauth_issuer],
        "bearer_methods_supported": ["header"],
        "scopes_supported": ["openid", "profile"],
    }))
}
