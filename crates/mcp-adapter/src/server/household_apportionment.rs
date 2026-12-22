use application::household_apportionment::{
    self, BusinessSharesError, HouseholdApportionment, NamedBusinessShares,
};
use application::ports::{Ledger, StorageError, TenantDirectory};
use chrono::Utc;
use domain::household_apportionment::BusinessShare;
use domain::ids::{AccountTitleId, ExpenseAccountTitleId};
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
use super::transactions::{transaction, write_refusal};
use super::{
    LedgyServer, answer, conflict, not_a_member, principal, read_failure, refused, tenant_id,
    write_failure,
};

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct BusinessShareParams {
    /// The tenant (set of books) the year belongs to.
    tenant_id: String,
    /// The fiscal year's ID, as create_fiscal_year or list_fiscal_years returned it.
    fiscal_year_id: String,
    /// The expense account title, by the ID list_account_titles returns.
    account_title_id: String,
    /// The percent of the account title's balance for the year that is business use.
    #[schemars(range(min = 0, max = 100))]
    business_share: u64,
}

#[tool_router(router = household_apportionment_router, vis = "pub(super)")]
impl<L: Ledger + Send + 'static, D: TenantDirectory + Send + 'static> LedgyServer<L, D> {
    #[tool(
        description = "Set the business share (事業割合) of an expense account title in an open fiscal year: the percent of its balance for the year that is business use, an integer from 0 to 100. apportion_household_share books the rest to 事業主貸. An expense account title with no share is wholly business, so 100 apportions nothing. Returns every share the year sets."
    )]
    async fn set_business_share(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<BusinessShareParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = fiscal_year_id(params.fiscal_year_id)?;
        let id = expense_id(&params.account_title_id)?;
        let share = BusinessShare::new(params.business_share).map_err(|error| {
            ErrorData::invalid_params(
                format!(
                    "事業割合「{}」は0以上100以下の整数（%）で指定してください。",
                    error.percent
                ),
                None,
            )
        })?;
        let result = household_apportionment::set_business_share(
            &*self.ledger,
            &principal,
            &tenant_id,
            year,
            id,
            share,
        )
        .await;
        shares("set_business_share", result, write_failure)
    }

    #[tool(
        description = "List the business shares (事業割合) a fiscal year sets, each with its expense account title."
    )]
    async fn list_business_shares(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<FiscalYearParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = fiscal_year_id(params.fiscal_year_id)?;
        let result = household_apportionment::list_business_shares(
            &*self.ledger,
            &principal,
            &tenant_id,
            year,
        )
        .await;
        shares("list_business_shares", result, read_failure)
    }

    #[tool(
        description = "Book the household share (家事按分) of an open fiscal year's expenses as one transfer dated the year's last day. For each expense account title with a business share whose balance for the year, without the transfer, is positive, the transfer debits 事業主貸 and credits the expense by the balance less floor(balance × share / 100). Run it again after any correction: it revises the transfer to match, deletes it once nothing is left to transfer, and writes nothing when it already matches. Only this tool writes the transfer, whose origin is householdApportionment. Returns each share's account title with its balance, business amount, and household amount, and the transfer, null when there is none."
    )]
    async fn apportion_household_share(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<FiscalYearParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = fiscal_year_id(params.fiscal_year_id)?;
        let result = household_apportionment::apportion_household_share(
            &*self.ledger,
            &principal,
            &tenant_id,
            year,
            Utc::now(),
        )
        .await;
        match result {
            Ok(apportioned) => answer(apportionment(&apportioned)),
            Err(error) => write_refusal("apportion_household_share", error),
        }
    }
}

fn expense_id(id: &str) -> Result<ExpenseAccountTitleId, ErrorData> {
    match account_title_id(id)? {
        AccountTitleId::Expense(id) => Ok(id),
        _ => Err(ErrorData::invalid_params(
            format!(
                "勘定科目「{id}」は経費ではありません。事業割合は経費の勘定科目にだけ設定できます。"
            ),
            None,
        )),
    }
}

/// The year's shares, or the refusal of reading or setting them.
fn shares(
    tool: &str,
    result: Result<NamedBusinessShares, BusinessSharesError>,
    failure: fn(&str, StorageError) -> Result<CallToolResult, ErrorData>,
) -> Result<CallToolResult, ErrorData> {
    use BusinessSharesError as E;
    match result {
        Ok(named) => {
            let shares: Vec<Value> = named
                .shares
                .iter()
                .map(|(id, share)| {
                    let id = AccountTitleId::Expense(id.clone());
                    json!({
                        "accountTitleId": id.to_string(),
                        "accountTitleName": named.names.account_titles.get(&id),
                        "businessShare": share.percent(),
                    })
                })
                .collect();
            answer(json!({ "businessShares": shares }))
        }
        Err(E::NotAMember(error)) => not_a_member(error),
        Err(E::FiscalYearNotFound(error)) => refused(not_found(&error.id)),
        Err(E::FiscalYearClosed(error)) => refused(format!(
            "会計年度「{}」は締められているため、事業割合を変更できません。",
            error.id.as_str()
        )),
        Err(E::AccountTitleNotFound(error)) => {
            refused(format!("勘定科目「{}」はありません。", error.id))
        }
        Err(E::Conflict(_)) => conflict(),
        Err(E::Storage(error)) => failure(tool, error),
    }
}

fn apportionment(apportioned: &HouseholdApportionment) -> Value {
    let apportionments: Vec<Value> = apportioned
        .apportionments
        .iter()
        .map(|apportionment| {
            json!({
                "accountTitleId": apportionment.expense.id().to_string(),
                "accountTitleName": apportionment.expense.name(),
                "businessShare": apportionment.business_share.percent(),
                "balance": apportionment.balance.value(),
                "businessAmount": apportionment.business(),
                "householdAmount": apportionment.household(),
            })
        })
        .collect();
    json!({
        "apportionments": apportionments,
        "transfer": apportioned
            .transfer
            .as_ref()
            .map(|transfer| transaction(transfer, &apportioned.names)),
    })
}

#[cfg(test)]
mod tests {
    use crate::testing::{
        INVALID_PARAMS, TENANT_A, YEAR_2026, answer, call, error, refusal, with_2026,
    };

    use super::*;

    fn year() -> Value {
        json!({ "tenantId": TENANT_A, "fiscalYearId": YEAR_2026 })
    }

    fn share_of(account_title_id: &str, percent: i64) -> Value {
        let mut arguments = year();
        arguments["accountTitleId"] = json!(account_title_id);
        arguments["businessShare"] = json!(percent);
        arguments
    }

    #[tokio::test]
    async fn books_the_household_share_and_refuses_to_change_the_transfer_by_hand() {
        let ledger = with_2026();
        let rent = json!({
            "tenantId": TENANT_A,
            "transactionId": "0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d",
            "date": "2026-01-25",
            "lines": [{
                "debit": { "accountTitleId": "expense_rent", "amount": 120_000 },
                "credit": { "accountTitleId": "asset_ordinary_deposit", "amount": 120_000 },
            }],
        });
        call(&ledger, "record_transaction", rent).await;

        let set = answer(&call(&ledger, "set_business_share", share_of("expense_rent", 60)).await);
        let listed = answer(&call(&ledger, "list_business_shares", year()).await);
        let apportioned = answer(&call(&ledger, "apportion_household_share", year()).await);
        let transfer = &apportioned["transfer"];
        let mut deletion = json!({ "tenantId": TENANT_A, "baseRevision": 1 });
        deletion["transactionId"] = transfer["id"].clone();
        let deleted = call(&ledger, "delete_transaction", deletion).await;

        let shares = json!({
            "businessShares": [
                { "accountTitleId": "expense_rent", "accountTitleName": "地代家賃", "businessShare": 60 },
            ],
        });
        assert_eq!(set, shares);
        assert_eq!(listed, shares);
        assert_eq!(
            apportioned["apportionments"],
            json!([{
                "accountTitleId": "expense_rent",
                "accountTitleName": "地代家賃",
                "businessShare": 60,
                "balance": 120_000,
                "businessAmount": 72_000,
                "householdAmount": 48_000,
            }])
        );
        assert_eq!(
            (
                &transfer["origin"],
                &transfer["date"],
                &transfer["revision"]
            ),
            (
                &json!("householdApportionment"),
                &json!("2026-12-31"),
                &json!(1)
            )
        );
        assert_eq!(
            transfer["lines"],
            json!([{
                "debit": {
                    "accountTitleId": "asset_owner_drawings",
                    "accountTitleName": "事業主貸",
                    "amount": 48_000,
                    "taxCategory": "outOfScope",
                },
                "credit": {
                    "accountTitleId": "expense_rent",
                    "accountTitleName": "地代家賃",
                    "amount": 48_000,
                    "taxCategory": "taxable10",
                },
                "memo": "",
            }])
        );
        assert_eq!(
            refusal(&deleted),
            format!(
                "取引「{}」は家事按分の振替のため、変更も削除もできません。事業割合を見直して apportion_household_share を実行し直してください。",
                transfer["id"].as_str().unwrap()
            )
        );
    }

    #[tokio::test]
    async fn refuses_a_share_of_no_expense_or_beyond_one_hundred_and_one_in_a_closed_year() {
        let ledger = with_2026();

        let asset = call(&ledger, "set_business_share", share_of("asset_cash", 50)).await;
        let over = call(&ledger, "set_business_share", share_of("expense_rent", 101)).await;
        call(&ledger, "close_fiscal_year", year()).await;
        let closed = call(&ledger, "set_business_share", share_of("expense_rent", 50)).await;
        let apportioned = call(&ledger, "apportion_household_share", year()).await;

        assert_eq!(
            error(&asset),
            (
                INVALID_PARAMS,
                "勘定科目「asset_cash」は経費ではありません。事業割合は経費の勘定科目にだけ設定できます。"
            )
        );
        assert_eq!(
            error(&over),
            (
                INVALID_PARAMS,
                "事業割合「101」は0以上100以下の整数（%）で指定してください。"
            )
        );
        assert_eq!(
            refusal(&closed),
            format!("会計年度「{YEAR_2026}」は締められているため、事業割合を変更できません。")
        );
        assert_eq!(
            refusal(&apportioned),
            format!(
                "会計年度「{YEAR_2026}」は締められているため、その期間の取引は記録も変更もできません。"
            )
        );
    }
}
