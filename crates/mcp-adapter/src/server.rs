use std::sync::Arc;

use application::create_fiscal_year::{self, CreateFiscalYearError};
use application::ports::Ledger;
use application::principal::Principal;
use domain::fiscal_year::ConsumptionTaxMethod;
use domain::ids::{FiscalYearId, TenantId};
use http::request::Parts;
use rmcp::{
    ErrorData, ServerHandler,
    handler::server::{tool::Extension, wrapper::Parameters},
    model::{CallToolResult, ContentBlock},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::token;

pub(crate) struct LedgyServer<L> {
    pub(crate) ledger: Arc<L>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CreateFiscalYearParams {
    /// The tenant (set of books) to add the year to.
    tenant_id: String,
    /// The calendar year. A sole proprietor's fiscal year runs from January to December.
    year: i32,
    /// How the business stands toward consumption tax for the year.
    #[schemars(extend("enum" = ["exempt", "general", "simplified", "twoTenthsSpecial"]))]
    consumption_tax_method: String,
}

// `tool_router(server_handler)` emits `LedgyServer<L><L>`, so the handler is spelled out.
#[tool_handler]
impl<L: Ledger + Send + 'static> ServerHandler for LedgyServer<L> {}

#[tool_router]
impl<L: Ledger + Send + 'static> LedgyServer<L> {
    #[tool(
        description = "List the IDs of the tenants (sets of books) the signed-in user is a member of."
    )]
    async fn list_tenants(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let ids: Vec<&str> = principal
            .tenant_ids()
            .iter()
            .map(|id| id.as_str())
            .collect();
        Ok(CallToolResult::success(vec![ContentBlock::text(
            json!({ "tenantIds": ids }).to_string(),
        )]))
    }

    #[tool(
        description = "Create a fiscal year in a tenant's books, open and with the given consumption tax method."
    )]
    async fn create_fiscal_year(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<CreateFiscalYearParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = TenantId::new(params.tenant_id)
            .map_err(|_| ErrorData::invalid_params("テナントIDを指定してください。", None))?;
        let method = METHODS
            .into_iter()
            .find(|&method| method_name(method) == params.consumption_tax_method)
            .ok_or_else(|| {
                ErrorData::invalid_params(
                    format!(
                        "消費税の課税方式に「{}」は指定できません。exempt、general、simplified、twoTenthsSpecial のいずれかを指定してください。",
                        params.consumption_tax_method
                    ),
                    None,
                )
            })?;
        let result = create_fiscal_year::create_fiscal_year(
            &*self.ledger,
            &principal,
            &tenant_id,
            FiscalYearId::new(params.year),
            method,
        )
        .await;
        match result {
            Ok(year) => Ok(CallToolResult::success(vec![ContentBlock::text(
                json!({
                    "fiscalYear": year.id().year(),
                    "consumptionTaxMethod": method_name(year.consumption_tax_method()),
                    "closed": false,
                })
                .to_string(),
            )])),
            Err(CreateFiscalYearError::NotAMember(error)) => refused(format!(
                "テナント「{}」のメンバーではありません。",
                error.tenant_id.as_str()
            )),
            Err(CreateFiscalYearError::Exists(error)) => refused(format!(
                "{}年の会計年度はすでに作成されています。",
                error.id.year()
            )),
            Err(CreateFiscalYearError::Storage(error)) => {
                eprintln!("create_fiscal_year: {}", error.message);
                Err(ErrorData::internal_error(
                    "帳簿に書き込めませんでした。しばらくしてからもう一度お試しください。",
                    None,
                ))
            }
        }
    }
}

/// A business refusal, returned as a tool result the model reads rather than a protocol error.
fn refused(text: String) -> Result<CallToolResult, ErrorData> {
    Ok(CallToolResult::error(vec![ContentBlock::text(text)]))
}

fn principal(parts: &Parts) -> Result<Principal, ErrorData> {
    token::principal(&parts.headers).map_err(|e| {
        ErrorData::invalid_request(format!("アクセストークンを読み取れません: {e:?}"), None)
    })
}

const METHODS: [ConsumptionTaxMethod; 4] = [
    ConsumptionTaxMethod::Exempt,
    ConsumptionTaxMethod::General,
    ConsumptionTaxMethod::Simplified,
    ConsumptionTaxMethod::TwoTenthsSpecial,
];

fn method_name(method: ConsumptionTaxMethod) -> &'static str {
    match method {
        ConsumptionTaxMethod::Exempt => "exempt",
        ConsumptionTaxMethod::General => "general",
        ConsumptionTaxMethod::Simplified => "simplified",
        ConsumptionTaxMethod::TwoTenthsSpecial => "twoTenthsSpecial",
    }
}
