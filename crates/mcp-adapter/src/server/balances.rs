use application::general_ledger::{self, GeneralLedger};
use application::monthly_trends::{self, MonthlyTrends};
use application::ports::{Ledger, TenantDirectory};
use application::trial_balance::{self, GetBalancesError, TrialBalance};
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
use super::fiscal_years::{FiscalYearParams, fiscal_year_id, not_found};
use super::{LedgyServer, answer, not_a_member, principal, read_failure, refused, tenant_id};

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct GeneralLedgerParams {
    /// The tenant (set of books) the year belongs to.
    tenant_id: String,
    /// The fiscal year's ID, as create_fiscal_year or list_fiscal_years returned it.
    fiscal_year_id: String,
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
        let year = fiscal_year_id(params.fiscal_year_id)?;
        match trial_balance::get_trial_balance(&*self.ledger, &principal, &tenant_id, year).await {
            Ok(trial_balance) => answer(trial_balance_value(&trial_balance)),
            Err(error) => refusal("get_trial_balance", error),
        }
    }

    #[tool(
        description = "Get the monthly trends of a fiscal year: each month of its period, oldest first, as YYYY-MM, with a row for each account title with an opening balance or bookings in the year giving the month's debit and credit totals and its closing balance, all in yen, then the month's revenue (credits minus debits of revenue account titles), expense (debits minus credits of expense account titles), and profit (revenue minus expense). A balance is debits minus credits, negative when credits are larger. The first month opens with the year's opening balances, derived from every earlier fiscal year as the trial balance derives them, so a revenue's or expense's balance runs on from the start of the year."
    )]
    async fn get_monthly_trends(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<FiscalYearParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = fiscal_year_id(params.fiscal_year_id)?;
        match monthly_trends::get_monthly_trends(&*self.ledger, &principal, &tenant_id, year).await
        {
            Ok(trends) => answer(monthly_trends_value(&trends)),
            Err(error) => refusal("get_monthly_trends", error),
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
        let year = fiscal_year_id(params.fiscal_year_id)?;
        let id = account_title_id(&params.account_title_id)?;
        match general_ledger::get_general_ledger(&*self.ledger, &principal, &tenant_id, year, id)
            .await
        {
            Ok(ledger) => answer(general_ledger_value(&ledger)),
            Err(error) => refusal("get_general_ledger", error),
        }
    }
}

fn refusal(tool: &str, error: GetBalancesError) -> Result<CallToolResult, ErrorData> {
    match error {
        GetBalancesError::NotAMember(error) => not_a_member(error),
        GetBalancesError::FiscalYearNotFound(error) => refused(not_found(&error.id)),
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

fn monthly_trends_value(trends: &MonthlyTrends) -> Value {
    let months: Vec<Value> = trends
        .months
        .iter()
        .map(|trend| {
            let rows: Vec<Value> = trend
                .rows
                .iter()
                .map(|row| {
                    json!({
                        "accountTitleId": row.account_title_id.to_string(),
                        "name": trends.names.account_titles.get(&row.account_title_id),
                        "debit": row.debit,
                        "credit": row.credit,
                        "closing": row.closing.value(),
                    })
                })
                .collect();
            json!({
                "month": format!("{:04}-{:02}", trend.month.year(), trend.month.month()),
                "rows": rows,
                "revenue": trend.revenue(),
                "expense": trend.expense(),
                "profit": trend.profit(),
            })
        })
        .collect();
    json!({ "months": months })
}

fn general_ledger_value(ledger: &GeneralLedger) -> Value {
    let entries: Vec<Value> = ledger
        .entries
        .iter()
        .map(|entry| {
            let counterparts: Vec<Value> = entry
                .counterparts
                .iter()
                .map(|id| {
                    json!({ "id": id.to_string(), "name": ledger.names.account_titles.get(id) })
                })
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

    use crate::testing::{TENANT_A, YEAR_2026, answer, call, refusal, with_2026};

    use super::*;

    const ID: &str = "0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d";

    /// A ledger where tenant `TENANT_A` has fiscal year 2026, open, with 1,100 yen
    /// of 消耗品費 paid in cash on 2026-01-15.
    async fn ledger() -> InMemoryLedger {
        let ledger = with_2026();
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
            json!({ "tenantId": TENANT_A, "fiscalYearId": YEAR_2026 }),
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
    async fn answers_the_monthly_trends_of_a_year() {
        let ledger = ledger().await;

        let response = call(
            &ledger,
            "get_monthly_trends",
            json!({ "tenantId": TENANT_A, "fiscalYearId": YEAR_2026 }),
        )
        .await;

        let months = answer(&response)["months"].as_array().unwrap().clone();
        let month = |month: &str, cash: [i64; 3], supplies: [i64; 3], flows: [i64; 3]| {
            let row = |id: &str, name: &str, [debit, credit, closing]: [i64; 3]| json!({ "accountTitleId": id, "name": name, "debit": debit, "credit": credit, "closing": closing });
            json!({
                "month": month,
                "rows": [row("asset_cash", "現金", cash), row("expense_supplies", "消耗品費", supplies)],
                "revenue": flows[0],
                "expense": flows[1],
                "profit": flows[2],
            })
        };
        assert_eq!(months.len(), 12);
        assert_eq!(
            months[0],
            month(
                "2026-01",
                [0, 1_100, -1_100],
                [1_100, 0, 1_100],
                [0, 1_100, -1_100]
            )
        );
        assert_eq!(
            months[11],
            month("2026-12", [0, 0, -1_100], [0, 0, 1_100], [0, 0, 0])
        );
    }

    #[tokio::test]
    async fn refuses_a_year_the_tenant_lacks_as_a_tool_error() {
        let ledger = ledger().await;
        let missing = "0192f5c4-8a3e-4b21-9c4d-5e6f7a8b9c0d";

        let response = call(
            &ledger,
            "get_trial_balance",
            json!({ "tenantId": TENANT_A, "fiscalYearId": missing }),
        )
        .await;

        assert_eq!(
            refusal(&response),
            format!("会計年度「{missing}」はありません。")
        );
    }

    #[tokio::test]
    async fn answers_the_general_ledger_of_an_account_title() {
        let ledger = ledger().await;

        let response = call(
            &ledger,
            "get_general_ledger",
            json!({ "tenantId": TENANT_A, "fiscalYearId": YEAR_2026, "accountTitleId": "asset_cash" }),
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
            json!({ "tenantId": TENANT_A, "fiscalYearId": YEAR_2026, "accountTitleId": "asset_nothing" }),
        )
        .await;

        assert_eq!(
            refusal(&response),
            "勘定科目「asset_nothing」はありません。"
        );
    }
}
