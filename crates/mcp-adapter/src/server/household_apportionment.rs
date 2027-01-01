use std::collections::BTreeMap;

use application::get_account_title_names::get_account_title_names;
use application::household_apportionment::HouseholdApportionmentNotBookableError;
use application::list_household_apportionments::{self, ListHouseholdApportionmentsError};
use application::ports::{Ledger, TenantDirectory};
use application::set_household_apportionment::{self, SetHouseholdApportionmentError};
use domain::business_share::BusinessShare;
use domain::household_apportionment::HouseholdApportionment;
use domain::ids::{AccountTitleId, FiscalYearId};
use domain::transaction::MAX_LINES;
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
    LedgyServer, answer, conflict, names_refusal, not_a_member, principal, read_failure, refused,
    tenant_id, write_failure,
};

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct HouseholdApportionmentParams {
    /// The tenant (set of books) the year belongs to.
    tenant_id: String,
    /// The calendar year. A sole proprietor's fiscal year runs from January to December.
    year: i32,
    /// The expense account title, by the ID list_account_titles returns.
    account_title_id: String,
    /// 事業専用割合: the percent of the expense that is for the business, an integer from 0 to 100.
    /// 100 stops splitting it.
    #[schemars(range(min = 0, max = 100))]
    business_share: u64,
}

#[tool_router(router = household_apportionment_router, vis = "pub(super)")]
impl<L: Ledger + Send + 'static, D: TenantDirectory + Send + 'static> LedgyServer<L, D> {
    #[tool(
        description = "Set the household apportionment (家事按分) of one expense account title in an open fiscal year: its business share (事業専用割合), such as for rent or a phone plan partly for the household. A fiscal year has one for each expense, and setting it again replaces it. Record the expense's whole amount with record_transaction: the household part of its balance over the year is moved to 事業主貸 by the year's one system transaction dated December 31, which follows every later change to the household apportionments and to the expenses' transactions. The business part is rounded up to the yen. Do not use it for an expense whose transactions already leave out the household part. An expense with none is wholly business, and a new fiscal year starts with none. 減価償却費 is refused: a fixed asset has a business share of its own."
    )]
    async fn set_household_apportionment(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<HouseholdApportionmentParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = FiscalYearId::new(params.year);
        let id = match account_title_id(&params.account_title_id)? {
            AccountTitleId::Expense(id) => id,
            id => {
                return Err(ErrorData::invalid_params(
                    format!(
                        "勘定科目「{id}」は経費ではありません。家事按分できるのは経費の勘定科目だけです。"
                    ),
                    None,
                ));
            }
        };
        let business_share = business_share(params.business_share)?;
        let result = set_household_apportionment::set_household_apportionment(
            &*self.ledger,
            &principal,
            &tenant_id,
            year,
            &id,
            business_share,
        )
        .await;
        let apportionment = match result {
            Ok(apportionment) => apportionment,
            Err(error) => return set_refusal(error),
        };
        let names = get_account_title_names(&*self.ledger, &principal, &tenant_id)
            .await
            .unwrap_or_else(|error| {
                eprintln!(
                    "set_household_apportionment: written, but names could not be read: {error:?}"
                );
                BTreeMap::new()
            });
        answer(household_apportionment(&apportionment, &names))
    }

    #[tool(
        description = "List the household apportionments (家事按分) of a fiscal year: the business share (事業専用割合), in percent, of each expense account title that has one. The amounts moved to 事業主貸 are in the system transaction dated December 31, which list_transactions returns."
    )]
    async fn list_household_apportionments(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<FiscalYearParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = FiscalYearId::new(params.year);
        let result = list_household_apportionments::list_household_apportionments(
            &*self.ledger,
            &principal,
            &tenant_id,
            year,
        )
        .await;
        use ListHouseholdApportionmentsError as E;
        let apportionments = match result {
            Ok(apportionments) => apportionments,
            Err(E::NotAMember(error)) => return not_a_member(error),
            Err(E::FiscalYearNotFound(error)) => return refused(no_fiscal_year(error.id)),
            Err(E::Storage(error)) => return read_failure("list_household_apportionments", error),
        };
        match get_account_title_names(&*self.ledger, &principal, &tenant_id).await {
            Ok(names) => answer(json!({
                "householdApportionments": apportionments
                    .iter()
                    .map(|apportionment| household_apportionment(apportionment, &names))
                    .collect::<Vec<_>>(),
            })),
            Err(error) => names_refusal("list_household_apportionments", error),
        }
    }
}

pub(super) fn business_share(percent: u64) -> Result<BusinessShare, ErrorData> {
    BusinessShare::new(percent).map_err(|error| {
        ErrorData::invalid_params(
            format!(
                "事業専用割合「{}」は0以上100以下の整数（%）で指定してください。",
                error.percent
            ),
            None,
        )
    })
}

fn household_apportionment(
    apportionment: &HouseholdApportionment,
    names: &BTreeMap<AccountTitleId, String>,
) -> Value {
    let id = AccountTitleId::Expense(apportionment.expense_id().clone());
    json!({
        "accountTitleId": id.to_string(),
        "accountTitleName": names.get(&id),
        "businessShare": apportionment.business_share().percent(),
    })
}

fn no_fiscal_year(id: FiscalYearId) -> String {
    format!(
        "{}年の会計年度はありません。先に会計年度を作成してください。",
        id.year()
    )
}

fn set_refusal(error: SetHouseholdApportionmentError) -> Result<CallToolResult, ErrorData> {
    use SetHouseholdApportionmentError as E;
    refused(match error {
        E::NotAMember(error) => return not_a_member(error),
        E::Conflict(_) => return conflict(),
        E::Storage(error) => return write_failure("set_household_apportionment", error),
        E::FiscalYearNotFound(error) => no_fiscal_year(error.id),
        E::FiscalYearClosed(error) => format!(
            "{}年の会計年度は締められているため、家事按分を変更できません。",
            error.id.year()
        ),
        E::AccountTitleNotFound(error) => format!("勘定科目「{}」はありません。", error.id),
        E::DepreciationExpense(error) => format!(
            "勘定科目「{}」は減価償却費のため、家事按分できません。固定資産ごとの事業専用割合を correct_fixed_asset で指定してください。",
            AccountTitleId::Expense(error.id)
        ),
        E::TooManyHouseholdApportionments(error) => format!(
            "家事按分する勘定科目は{MAX_LINES}科目までです（{}科目になります）。",
            error.count
        ),
        E::NotBookable(error) => not_bookable(error),
    })
}

pub(super) fn not_bookable(error: HouseholdApportionmentNotBookableError) -> String {
    format!(
        "{}年の家事分（{}円）が大きすぎるため、記帳できません。",
        error.year.year(),
        error.error.value
    )
}

#[cfg(test)]
mod tests {
    use application::fakes::InMemoryLedger;
    use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear};

    use domain::ids::TenantId;

    use crate::testing::{INVALID_PARAMS, TENANT_A, answer, call, error, refusal};

    use super::*;

    fn with_2026() -> InMemoryLedger {
        let ledger = InMemoryLedger::default();
        let year =
            OpenFiscalYear::new(FiscalYearId::new(2026), ConsumptionTaxMethod::Exempt).unwrap();
        ledger.put_fiscal_year(&TenantId::new(TENANT_A).unwrap(), year.into());
        ledger
    }

    fn year() -> Value {
        json!({ "tenantId": TENANT_A, "year": 2026 })
    }

    fn share(account_title_id: &str, percent: u64) -> Value {
        json!({
            "tenantId": TENANT_A,
            "year": 2026,
            "accountTitleId": account_title_id,
            "businessShare": percent,
        })
    }

    #[tokio::test]
    async fn splits_an_expense_recorded_after_its_share_is_set() {
        let ledger = with_2026();
        let set = answer(
            &call(
                &ledger,
                "set_household_apportionment",
                share("expense_rent", 60),
            )
            .await,
        );
        let rent = json!({
            "tenantId": TENANT_A,
            "transactionId": "00000000-0000-4000-8000-000000000001",
            "date": "2026-01-25",
            "lines": [{
                "debit": { "accountTitleId": "expense_rent", "amount": 100_001 },
                "credit": { "accountTitleId": "asset_ordinary_deposit", "amount": 100_001 },
            }],
        });
        answer(&call(&ledger, "record_transaction", rent).await);

        let listed = answer(&call(&ledger, "list_household_apportionments", year()).await);
        let december = json!({ "tenantId": TENANT_A, "from": "2026-12-31" });
        let booked = answer(&call(&ledger, "list_transactions", december).await);

        assert_eq!(
            set,
            json!({
                "accountTitleId": "expense_rent",
                "accountTitleName": "地代家賃",
                "businessShare": 60,
            })
        );
        assert_eq!(listed, json!({ "householdApportionments": [set] }));
        let household = &booked["transactions"][0];
        assert_eq!(household["system"], true);
        assert_eq!(
            household["lines"][0]["debit"]["accountTitleName"],
            "事業主貸"
        );
        assert_eq!(household["lines"][0]["credit"]["amount"], 40_000);
    }

    async fn set(ledger: &InMemoryLedger, account_title_id: &str, percent: u64) -> Value {
        let arguments = share(account_title_id, percent);
        call(ledger, "set_household_apportionment", arguments).await
    }

    #[tokio::test]
    async fn refuses_a_share_over_100_as_invalid_params() {
        assert_eq!(
            error(&set(&with_2026(), "expense_rent", 101).await),
            (
                INVALID_PARAMS,
                "事業専用割合「101」は0以上100以下の整数（%）で指定してください。"
            )
        );
    }

    #[tokio::test]
    async fn refuses_an_account_title_that_is_no_expense_as_invalid_params() {
        assert_eq!(
            error(&set(&with_2026(), "asset_cash", 50).await),
            (
                INVALID_PARAMS,
                "勘定科目「asset_cash」は経費ではありません。家事按分できるのは経費の勘定科目だけです。"
            )
        );
    }

    #[tokio::test]
    async fn points_to_the_fixed_asset_when_it_refuses_depreciation() {
        assert_eq!(
            refusal(&set(&with_2026(), "expense_depreciation", 50).await),
            "勘定科目「expense_depreciation」は減価償却費のため、家事按分できません。固定資産ごとの事業専用割合を correct_fixed_asset で指定してください。"
        );
    }

    #[tokio::test]
    async fn refuses_to_set_one_in_a_closed_year_as_a_tool_error() {
        let ledger = with_2026();
        call(&ledger, "close_fiscal_year", year()).await;

        assert_eq!(
            refusal(&set(&ledger, "expense_rent", 50).await),
            "2026年の会計年度は締められているため、家事按分を変更できません。"
        );
    }

    #[tokio::test]
    async fn refuses_to_list_those_of_a_year_the_tenant_lacks_as_a_tool_error() {
        let missing = json!({ "tenantId": TENANT_A, "year": 2030 });

        let response = call(&with_2026(), "list_household_apportionments", missing).await;

        assert_eq!(
            refusal(&response),
            "2030年の会計年度はありません。先に会計年度を作成してください。"
        );
    }
}
