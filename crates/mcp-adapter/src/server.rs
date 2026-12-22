use http::request::Parts;
use rmcp::{
    ErrorData,
    handler::server::tool::Extension,
    model::{CallToolResult, ContentBlock},
    tool, tool_router,
};
use serde_json::json;

use crate::token;

#[derive(Clone)]
pub(crate) struct LedgyServer;

#[tool_router(server_handler)]
impl LedgyServer {
    #[tool(
        description = "List the IDs of the tenants (sets of books) the signed-in user is a member of."
    )]
    async fn list_tenants(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = token::principal(&parts.headers).map_err(|e| {
            ErrorData::invalid_request(format!("アクセストークンを読み取れません: {e:?}"), None)
        })?;
        let ids: Vec<&str> = principal
            .tenant_ids()
            .iter()
            .map(|id| id.as_str())
            .collect();
        Ok(CallToolResult::success(vec![ContentBlock::text(
            json!({ "tenantIds": ids }).to_string(),
        )]))
    }
}
