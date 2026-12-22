mod metadata;
mod server;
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

#[cfg(test)]
mod tests {
    use application::ports::{Books, CreateError, StorageError};
    use application::principal::TenantAccess;
    use axum::body::Body;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use domain::fiscal_year::OpenFiscalYear;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;

    /// Books whose every write ends in the same result.
    #[derive(Clone)]
    struct FakeLedger(Result<(), CreateError>);

    impl Ledger for FakeLedger {
        type Books = FakeLedger;

        async fn open(&self, _: &TenantAccess) -> Result<FakeLedger, StorageError> {
            Ok(self.clone())
        }
    }

    impl Books for FakeLedger {
        async fn create_fiscal_year(&self, _: &OpenFiscalYear) -> Result<(), CreateError> {
            self.0.clone()
        }
    }

    /// Calls `create_fiscal_year` as a member of `t-1` and returns the
    /// JSON-RPC response.
    async fn create_fiscal_year(ledger: FakeLedger, arguments: Value) -> Value {
        let claims = json!({ "sub": "u-1", "token_use": "access", "cognito:groups": ["t-1"] });
        let token = format!("h.{}.s", URL_SAFE_NO_PAD.encode(claims.to_string()));
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "create_fiscal_year", "arguments": arguments },
        });
        let request = http::Request::post("/mcp")
            .header("host", "mcp.example")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(Body::from(body.to_string()))
            .unwrap();
        let config = Config {
            oauth_issuer: "https://issuer.example".to_owned(),
        };

        let response = router(config, ledger).oneshot(request).await.unwrap();

        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    fn arguments(tenant_id: &str, consumption_tax_method: &str) -> Value {
        json!({
            "tenantId": tenant_id,
            "year": 2026,
            "consumptionTaxMethod": consumption_tax_method,
        })
    }

    /// The text of a refusal, which is a tool result flagged `isError`.
    fn refusal(response: &Value) -> &str {
        assert_eq!(response["result"]["isError"], json!(true), "{response}");
        response["result"]["content"][0]["text"].as_str().unwrap()
    }

    /// The JSON-RPC error's code and message.
    fn error(response: &Value) -> (i64, &str) {
        let error = &response["error"];
        (
            error["code"].as_i64().unwrap(),
            error["message"].as_str().unwrap(),
        )
    }

    const INVALID_PARAMS: i64 = -32602;
    const INTERNAL_ERROR: i64 = -32603;

    #[tokio::test]
    async fn creates_an_open_year_and_returns_it() {
        let response =
            create_fiscal_year(FakeLedger(Ok(())), arguments("t-1", "twoTenthsSpecial")).await;

        let text = response["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(text).unwrap(),
            json!({ "fiscalYear": 2026, "consumptionTaxMethod": "twoTenthsSpecial", "closed": false })
        );
    }

    #[tokio::test]
    async fn refuses_a_tenant_the_user_is_not_a_member_of() {
        let response = create_fiscal_year(FakeLedger(Ok(())), arguments("t-2", "general")).await;

        assert_eq!(
            refusal(&response),
            "テナント「t-2」のメンバーではありません。"
        );
    }

    #[tokio::test]
    async fn refuses_a_year_that_already_exists() {
        let response = create_fiscal_year(
            FakeLedger(Err(CreateError::Exists)),
            arguments("t-1", "general"),
        )
        .await;

        assert_eq!(
            refusal(&response),
            "2026年の会計年度はすでに作成されています。"
        );
    }

    #[tokio::test]
    async fn hides_a_storage_failure_behind_a_generic_message() {
        let failure = CreateError::Storage(StorageError {
            message: "AccessDeniedException: arn:aws:sts::123456789012".to_owned(),
        });

        let response =
            create_fiscal_year(FakeLedger(Err(failure)), arguments("t-1", "general")).await;

        assert_eq!(
            error(&response),
            (
                INTERNAL_ERROR,
                "帳簿に書き込めませんでした。しばらくしてからもう一度お試しください。"
            )
        );
    }

    #[tokio::test]
    async fn refuses_an_empty_tenant_id_and_an_unknown_consumption_tax_method() {
        let empty = create_fiscal_year(FakeLedger(Ok(())), arguments("", "general")).await;
        let unknown = create_fiscal_year(FakeLedger(Ok(())), arguments("t-1", "exempted")).await;

        assert_eq!(
            error(&empty),
            (INVALID_PARAMS, "テナントIDを指定してください。")
        );
        assert_eq!(
            error(&unknown),
            (
                INVALID_PARAMS,
                "消費税の課税方式に「exempted」は指定できません。exempt、general、simplified、twoTenthsSpecial のいずれかを指定してください。"
            )
        );
    }
}
