use std::collections::BTreeMap;

use application::general_ledger::{self, GeneralLedger};
use application::get_account_title_names::get_account_title_names;
use application::ports::{Ledger, TenantDirectory};
use application::trial_balance::{self, GetBalancesError, TrialBalance};
use domain::ids::{AccountTitleId, FiscalYearId};
use http::request::Parts;
use rmcp::{
    ErrorData,
    handler::server::{tool::Extension, wrapper::Parameters},
    model::CallToolResult,
    tool, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::account_titles::account_title_id;
use super::fiscal_years::FiscalYearParams;
use super::{
    LedgyServer, answer, names_refusal, not_a_member, principal, read_failure, refused, tenant_id,
};

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct GeneralLedgerParams {
    /// The tenant (set of books) the year belongs to.
    tenant_id: String,
    /// The calendar year. A sole proprietor's fiscal year runs from January to December.
    year: i32,
    /// The account title, by the ID list_account_titles returns.
    account_title_id: String,
}

#[tool_router(router = balance_router, vis = "pub(super)")]
impl<L: Ledger + Send + 'static, D: TenantDirectory + Send + 'static> LedgyServer<L, D> {
    #[tool(
        description = "Get the trial balance of a fiscal year: each account title with an opening balance or bookings in the year, with its opening balance, the year's debit and credit totals, and its closing balance, all in yen, then the debit and credit totals of every row. A balance is debits minus credits, negative when credits are larger. Opening balances are derived from every earlier fiscal year: balance sheet account titles carry over, and the rest start at zero, folded into 元入金."
    )]
    async fn get_trial_balance(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<FiscalYearParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = FiscalYearId::new(params.year);
        match trial_balance::get_trial_balance(&*self.ledger, &principal, &tenant_id, year).await {
            Ok(trial_balance) => answer(trial_balance_value(&trial_balance)),
            Err(error) => refusal("get_trial_balance", error),
        }
    }

    #[tool(
        description = "Get the general ledger of one account title over a fiscal year: its opening balance, then each live transaction of the year booked to it, by date and then ID, with the memos of the lines booked to it, the account titles booked against it, its debit and credit in yen, and the balance after it, then the closing balance. A balance is debits minus credits, negative when credits are larger. A transaction just written may take a moment to appear."
    )]
    async fn get_general_ledger(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<GeneralLedgerParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = FiscalYearId::new(params.year);
        let id = account_title_id(&params.account_title_id)?;
        let ledger = match general_ledger::get_general_ledger(
            &*self.ledger,
            &principal,
            &tenant_id,
            year,
            id,
        )
        .await
        {
            Ok(ledger) => ledger,
            Err(error) => return refusal("get_general_ledger", error),
        };
        match get_account_title_names(&*self.ledger, &principal, &tenant_id).await {
            Ok(account_title_names) => answer(general_ledger_value(&ledger, &account_title_names)),
            Err(error) => names_refusal("get_general_ledger", error),
        }
    }
}

fn refusal(tool: &str, error: GetBalancesError) -> Result<CallToolResult, ErrorData> {
    match error {
        GetBalancesError::NotAMember(error) => not_a_member(error),
        GetBalancesError::FiscalYearNotFound(error) => {
            refused(format!("{}年の会計年度はありません。", error.id.year()))
        }
        GetBalancesError::AccountTitleNotFound(error) => {
            refused(format!("勘定科目「{}」はありません。", error.id))
        }
        GetBalancesError::Storage(error) => read_failure(tool, error),
    }
}

fn trial_balance_value(trial_balance: &TrialBalance) -> Value {
    let rows: Vec<Value> = trial_balance
        .rows
        .iter()
        .map(|(account_title, row)| {
            json!({
                "accountTitleId": row.account_title_id.to_string(),
                "name": account_title.name(),
                "category": account_title.category().spelling(),
                "line": account_title.line().spelling(),
                "opening": row.opening.value(),
                "debit": row.debit,
                "credit": row.credit,
                "closing": row.closing.value(),
            })
        })
        .collect();
    json!({
        "rows": rows,
        "totals": { "debit": trial_balance.totals.debit, "credit": trial_balance.totals.credit },
    })
}

fn general_ledger_value(
    ledger: &GeneralLedger,
    account_title_names: &BTreeMap<AccountTitleId, String>,
) -> Value {
    let entries: Vec<Value> = ledger
        .entries
        .iter()
        .map(|entry| {
            let counterparts: Vec<Value> = entry
                .counterparts
                .iter()
                .map(|id| json!({ "id": id.to_string(), "name": account_title_names.get(id) }))
                .collect();
            json!({
                "date": entry.date.to_string(),
                "transactionId": entry.transaction_id.as_str(),
                "memos": entry.memos,
                "counterparts": counterparts,
                "debit": entry.debit,
                "credit": entry.credit,
                "balance": entry.balance.value(),
            })
        })
        .collect();
    json!({
        "opening": ledger.opening.value(),
        "entries": entries,
        "closing": ledger.closing.value(),
    })
}

#[cfg(test)]
mod tests {
    use application::fakes::InMemoryLedger;
    use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear};
    use domain::ids::TenantId;

    use crate::testing::{TENANT_A, answer, call, refusal};

    use super::*;

    const ID: &str = "0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d";

    /// A ledger where tenant `TENANT_A` has fiscal year 2026, open, with 1,100 yen
    /// of 消耗品費 paid in cash on 2026-01-15.
    async fn ledger() -> InMemoryLedger {
        let ledger = InMemoryLedger::default();
        let year =
            OpenFiscalYear::new(FiscalYearId::new(2026), ConsumptionTaxMethod::Exempt).unwrap();
        ledger.put_fiscal_year(&TenantId::new(TENANT_A).unwrap(), year.into());
        let recorded = call(
            &ledger,
            "record_transaction",
            json!({
                "tenantId": TENANT_A,
                "transactionId": ID,
                "date": "2026-01-15",
                "lines": [{
                    "debit": { "accountTitleId": "expense_supplies", "amount": 1_100 },
                    "credit": { "accountTitleId": "asset_cash", "amount": 1_100 },
                    "memo": "コピー用紙",
                }],
            }),
        )
        .await;
        answer(&recorded);
        ledger
    }

    #[tokio::test]
    async fn answers_the_trial_balance_of_a_year() {
        let ledger = ledger().await;

        let response = call(
            &ledger,
            "get_trial_balance",
            json!({ "tenantId": TENANT_A, "year": 2026 }),
        )
        .await;

        assert_eq!(
            answer(&response),
            json!({
                "rows": [
                    {
                        "accountTitleId": "asset_cash",
                        "name": "現金",
                        "category": "asset",
                        "line": "balanceSheet",
                        "opening": 0,
                        "debit": 0,
                        "credit": 1_100,
                        "closing": -1_100,
                    },
                    {
                        "accountTitleId": "expense_supplies",
                        "name": "消耗品費",
                        "category": "expense",
                        "line": "supplies",
                        "opening": 0,
                        "debit": 1_100,
                        "credit": 0,
                        "closing": 1_100,
                    },
                ],
                "totals": { "debit": 1_100, "credit": 1_100 },
            })
        );
    }

    #[tokio::test]
    async fn refuses_a_year_the_tenant_lacks_as_a_tool_error() {
        let ledger = ledger().await;

        let response = call(
            &ledger,
            "get_trial_balance",
            json!({ "tenantId": TENANT_A, "year": 2025 }),
        )
        .await;

        assert_eq!(refusal(&response), "2025年の会計年度はありません。");
    }

    #[tokio::test]
    async fn answers_the_general_ledger_of_an_account_title() {
        let ledger = ledger().await;

        let response = call(
            &ledger,
            "get_general_ledger",
            json!({ "tenantId": TENANT_A, "year": 2026, "accountTitleId": "asset_cash" }),
        )
        .await;

        assert_eq!(
            answer(&response),
            json!({
                "opening": 0,
                "entries": [{
                    "date": "2026-01-15",
                    "transactionId": ID,
                    "memos": ["コピー用紙"],
                    "counterparts": [{ "id": "expense_supplies", "name": "消耗品費" }],
                    "debit": 0,
                    "credit": 1_100,
                    "balance": -1_100,
                }],
                "closing": -1_100,
            })
        );
    }

    #[tokio::test]
    async fn refuses_an_account_title_the_tenant_lacks_as_a_tool_error() {
        let ledger = ledger().await;

        let response = call(
            &ledger,
            "get_general_ledger",
            json!({ "tenantId": TENANT_A, "year": 2026, "accountTitleId": "asset_nothing" }),
        )
        .await;

        assert_eq!(
            refusal(&response),
            "勘定科目「asset_nothing」はありません。"
        );
    }
}
