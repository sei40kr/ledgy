//! Calling the router's tools as user `u-1`, a member of tenant [`TENANT_A`],
//! and reading the JSON-RPC responses. The ledger is the tenant directory too.

use application::fakes::InMemoryLedger;
use axum::body::Body;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::NaiveDate;
use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear, Period};
use domain::ids::{FiscalYearId, TenantId};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{Config, router};

/// Two tenants, each a UUID as a tenant ID must be.
pub(crate) const TENANT_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
pub(crate) const TENANT_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

/// The ID of the fiscal year [`with_2026`] holds.
pub(crate) const YEAR_2026: &str = "00000000-0000-4000-8000-000000002026";

pub(crate) const INVALID_PARAMS: i64 = -32602;
pub(crate) const INTERNAL_ERROR: i64 = -32603;

/// A ledger where tenant [`TENANT_A`] has fiscal year [`YEAR_2026`], open over
/// January to December 2026.
pub(crate) fn with_2026() -> InMemoryLedger {
    let ledger = InMemoryLedger::default();
    let day = |month, day| NaiveDate::from_ymd_opt(2026, month, day).unwrap();
    let year = OpenFiscalYear::new(
        FiscalYearId::new(YEAR_2026).unwrap(),
        Period::new(day(1, 1), day(12, 31)).unwrap(),
        ConsumptionTaxMethod::Exempt,
    );
    ledger.put_fiscal_year(&TenantId::new(TENANT_A).unwrap(), year.into());
    ledger
}

/// Calls tool `name` with `arguments` and returns the JSON-RPC response.
pub(crate) async fn call(ledger: &InMemoryLedger, name: &str, arguments: Value) -> Value {
    let params = json!({ "name": name, "arguments": arguments });
    request(ledger, "tools/call", params).await
}

/// Sends a JSON-RPC request for `method` and returns the response.
pub(crate) async fn request(ledger: &InMemoryLedger, method: &str, params: Value) -> Value {
    let claims = json!({ "sub": "u-1", "token_use": "access", "cognito:groups": [TENANT_A] });
    let token = format!("h.{}.s", URL_SAFE_NO_PAD.encode(claims.to_string()));
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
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

    let response = router(config, ledger.clone(), ledger.clone())
        .oneshot(request)
        .await
        .unwrap();

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
}

/// The JSON a tool answered with when it succeeded.
pub(crate) fn answer(response: &Value) -> Value {
    assert_eq!(response["result"]["isError"], json!(false), "{response}");
    let text = response["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap()
}

/// The text of a refusal, which is a tool result flagged `isError`.
pub(crate) fn refusal(response: &Value) -> &str {
    assert_eq!(response["result"]["isError"], json!(true), "{response}");
    response["result"]["content"][0]["text"].as_str().unwrap()
}

/// The JSON-RPC error's code and message.
pub(crate) fn error(response: &Value) -> (i64, &str) {
    let error = &response["error"];
    (
        error["code"].as_i64().unwrap(),
        error["message"].as_str().unwrap(),
    )
}
