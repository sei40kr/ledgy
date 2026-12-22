mod account_titles;
mod balances;
mod fiscal_years;
mod fixed_assets;
mod household_apportionment;
mod partners;
mod supporting_documents;
mod tags;
mod transactions;

use std::sync::Arc;

use application::list_tenants;
use application::ports::{Ledger, StorageError, TenantDirectory};
use application::principal::{NotAMemberError, Principal};
use domain::ids::TenantId;
use domain::name::{MAX_NAME_LENGTH, Name, NameError};
use http::request::Parts;
use rmcp::{
    ErrorData, ServerHandler,
    handler::server::tool::Extension,
    model::{CallToolResult, ContentBlock},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::token;

pub(crate) struct LedgyServer<L, D> {
    pub(crate) ledger: Arc<L>,
    pub(crate) directory: Arc<D>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct TenantParams {
    /// The tenant (set of books).
    tenant_id: String,
}

// `tool_router(server_handler)` emits `LedgyServer<L, D><L, D>`, so the handler is spelled out.
#[tool_handler(
    router = (Self::tool_router()
        + Self::fiscal_year_router()
        + Self::account_title_router()
        + Self::partner_router()
        + Self::tag_router()
        + Self::transaction_router()
        + Self::balance_router()
        + Self::supporting_document_router()
        + Self::household_apportionment_router()
        + Self::fixed_asset_router())
)]
impl<L: Ledger + Send + 'static, D: TenantDirectory + Send + 'static> ServerHandler
    for LedgyServer<L, D>
{
}

#[tool_router]
impl<L: Ledger + Send + 'static, D: TenantDirectory + Send + 'static> LedgyServer<L, D> {
    #[tool(
        description = "List the tenants (sets of books) the signed-in user is a member of, each with its tenantId and its name (null when it has none)."
    )]
    async fn list_tenants(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        match list_tenants::list_tenants(&*self.directory, &principal).await {
            Ok(tenants) => {
                let tenants: Vec<Value> = tenants
                    .iter()
                    .map(|tenant| json!({ "tenantId": tenant.id.as_str(), "name": tenant.name }))
                    .collect();
                answer(json!({ "tenants": tenants }))
            }
            Err(error) => read_failure("list_tenants", error),
        }
    }
}

fn principal(parts: &Parts) -> Result<Principal, ErrorData> {
    token::principal(&parts.headers).map_err(|e| {
        ErrorData::invalid_request(format!("アクセストークンを読み取れません: {e:?}"), None)
    })
}

fn tenant_id(id: String) -> Result<TenantId, ErrorData> {
    TenantId::new(id.as_str()).map_err(|_| {
        ErrorData::invalid_params(
            format!("テナントID「{id}」は小文字のUUID（例: 0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d）で指定してください。"),
            None,
        )
    })
}

/// The name the client sent without surrounding whitespace, or the refusal of it.
fn name(name: &str) -> Result<Name, String> {
    Name::new(name.trim()).map_err(|error| match error {
        NameError::Blank => "名前を入力してください。".to_owned(),
        NameError::TooLong { length } => {
            format!("名前は{MAX_NAME_LENGTH}文字以内で入力してください（{length}文字あります）。")
        }
    })
}

/// A new ID for an item the server names: a UUID v4, lowercase and hyphenated.
fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// `spellings` as a list a message offers the client to choose from.
fn one_of(spellings: &[&str]) -> String {
    format!("{} のいずれかを指定してください。", spellings.join("、"))
}

fn answer(result: Value) -> Result<CallToolResult, ErrorData> {
    Ok(CallToolResult::success(vec![ContentBlock::text(
        result.to_string(),
    )]))
}

/// A business refusal, returned as a tool result the model reads rather than a protocol error.
fn refused(text: String) -> Result<CallToolResult, ErrorData> {
    Ok(CallToolResult::error(vec![ContentBlock::text(text)]))
}

fn not_a_member(error: NotAMemberError) -> Result<CallToolResult, ErrorData> {
    refused(format!(
        "テナント「{}」のメンバーではありません。",
        error.tenant_id.as_str()
    ))
}

fn conflict() -> Result<CallToolResult, ErrorData> {
    refused(
        "ほかの操作と同時に更新されたため、反映しませんでした。もう一度お試しください。".to_owned(),
    )
}

/// A storage failure while reading: its cause goes to the log, and the client gets a generic message.
fn read_failure(tool: &str, error: StorageError) -> Result<CallToolResult, ErrorData> {
    eprintln!("{tool}: {}", error.message);
    Err(ErrorData::internal_error(
        "帳簿を読み込めませんでした。しばらくしてからもう一度お試しください。",
        None,
    ))
}

/// A storage failure while writing: its cause goes to the log, and the client gets a generic message.
fn write_failure(tool: &str, error: StorageError) -> Result<CallToolResult, ErrorData> {
    eprintln!("{tool}: {}", error.message);
    Err(ErrorData::internal_error(
        "帳簿に書き込めませんでした。しばらくしてからもう一度お試しください。",
        None,
    ))
}

#[cfg(test)]
mod tests {
    use application::fakes::InMemoryLedger;
    use domain::ids::TenantId;
    use serde_json::json;

    use crate::testing::{TENANT_A, answer, call, request};

    #[tokio::test]
    async fn lists_the_users_tenants_with_their_names() {
        let ledger = InMemoryLedger::default();
        let unnamed = answer(&call(&ledger, "list_tenants", json!({})).await);
        ledger.name_tenant(&TenantId::new(TENANT_A).unwrap(), "山田商店");
        let named = answer(&call(&ledger, "list_tenants", json!({})).await);

        assert_eq!(
            unnamed,
            json!({ "tenants": [{ "tenantId": TENANT_A, "name": null }] })
        );
        assert_eq!(
            named,
            json!({ "tenants": [{ "tenantId": TENANT_A, "name": "山田商店" }] })
        );
    }

    #[tokio::test]
    async fn lists_every_tool_with_the_choices_its_arguments_take() {
        let response = request(&InMemoryLedger::default(), "tools/list", json!({})).await;

        let tools = response["result"]["tools"].as_array().unwrap();
        let mut names: Vec<&str> = tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "add_account_title",
                "apportion_household_share",
                "book_depreciation",
                "close_fiscal_year",
                "correct_fixed_asset",
                "create_fiscal_year",
                "create_partner",
                "create_tag",
                "delete_account_title",
                "delete_fixed_asset",
                "delete_partner",
                "delete_supporting_document",
                "delete_tag",
                "delete_transaction",
                "get_blue_return",
                "get_general_ledger",
                "get_monthly_trends",
                "get_supporting_document_download_url",
                "get_transaction",
                "get_trial_balance",
                "list_account_titles",
                "list_business_shares",
                "list_fiscal_years",
                "list_fixed_assets",
                "list_partners",
                "list_supporting_documents",
                "list_tags",
                "list_tenants",
                "list_transactions",
                "record_transaction",
                "register_fixed_asset",
                "register_supporting_document",
                "rename_account_title",
                "rename_partner",
                "rename_tag",
                "reopen_fiscal_year",
                "request_supporting_document_upload",
                "set_business_share",
                "set_consumption_tax_method",
                "update_transaction",
            ]
        );
        let properties = |name: &str| {
            let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
            tool["inputSchema"]["properties"].clone()
        };
        assert_eq!(
            properties("set_consumption_tax_method")["consumptionTaxMethod"]["enum"],
            json!(["exempt", "general", "simplified", "twoTenthsSpecial"])
        );
        let add = properties("add_account_title");
        assert_eq!(
            add["category"]["enum"],
            json!(["asset", "liability", "equity", "revenue", "expense"])
        );
        let record = tools
            .iter()
            .find(|tool| tool["name"] == "record_transaction")
            .unwrap();
        assert_eq!(
            record["inputSchema"]["required"],
            json!(["tenantId", "transactionId", "date", "lines"])
        );
        let required = |name: &str| {
            let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
            tool["inputSchema"]["required"].clone()
        };
        assert_eq!(
            required("create_fiscal_year"),
            json!(["tenantId", "firstDay", "lastDay", "consumptionTaxMethod"])
        );
        assert_eq!(
            required("get_general_ledger"),
            json!(["tenantId", "fiscalYearId", "accountTitleId"])
        );
        let mut register = required("register_fixed_asset").as_array().unwrap().clone();
        register.sort_by_key(|field| field.as_str().unwrap().to_owned());
        assert_eq!(
            register,
            [
                "accountTitleId",
                "acquiredOn",
                "businessShare",
                "cost",
                "inServiceOn",
                "method",
                "name",
                "tenantId"
            ]
        );
        assert_eq!(
            properties("correct_fixed_asset")["method"]["enum"],
            json!(["straightLine", "decliningBalance", "lumpSum", "smallAmount"])
        );
        let line = add["line"]["description"].as_str().unwrap();
        assert!(
            line.contains("asset takes depreciation, balanceSheet, ownerDrawings; liability"),
            "{line}"
        );
    }
}
