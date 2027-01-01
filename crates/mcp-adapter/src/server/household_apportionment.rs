use std::collections::BTreeMap;

use application::change_household_apportionment::{
    self, ChangeHouseholdApportionmentError, SetHouseholdApportionmentError,
};
use application::get_account_title_names::get_account_title_names;
use application::household_apportionment::HouseholdApportionmentNotBookableError;
use application::list_household_apportionments::{self, ListHouseholdApportionmentsError};
use application::ports::{Ledger, TenantDirectory};
use domain::business_share::BusinessShare;
use domain::household_apportionment::{HouseholdApportionment, HouseholdApportionmentError};
use domain::ids::{AccountTitleId, ExpenseAccountTitleId, FiscalYearId};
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
    /// The percent that is for the business.
    #[schemars(range(min = 0, max = 99))]
    business_share: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SharedExpenseParams {
    /// The tenant (set of books) the year belongs to.
    tenant_id: String,
    /// The calendar year. A sole proprietor's fiscal year runs from January to December.
    year: i32,
    /// The expense account title, by the ID list_household_apportionments returns.
    account_title_id: String,
}

#[tool_router(router = household_apportionment_router, vis = "pub(super)")]
impl<L: Ledger + Send + 'static, D: TenantDirectory + Send + 'static> LedgyServer<L, D> {
    #[tool(
        description = "Set the business share (事業専用割合) of an expense account title shared with the household (家事按分) in an open fiscal year. The household part is moved to 事業主貸 automatically, so record the expense's whole amount, not the business part alone."
    )]
    async fn set_household_apportionment(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<HouseholdApportionmentParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = FiscalYearId::new(params.year);
        let id = expense_id(&params.account_title_id)?;
        let business_share = business_share(params.business_share)?;
        let result = change_household_apportionment::set_household_apportionment(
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
            Err(error) => {
                return refusal("set_household_apportionment", error, set_refusal);
            }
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
        description = "Stop sharing an expense account title with the household (家事按分) in an open fiscal year. Its whole amount counts as business again."
    )]
    async fn remove_household_apportionment(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<SharedExpenseParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = FiscalYearId::new(params.year);
        let id = expense_id(&params.account_title_id)?;
        let result = change_household_apportionment::remove_household_apportionment(
            &*self.ledger,
            &principal,
            &tenant_id,
            year,
            &id,
        )
        .await;
        let id = AccountTitleId::Expense(id);
        match result {
            Ok(()) => answer(json!({ "accountTitleId": id.to_string(), "removed": true })),
            Err(error) => refusal("remove_household_apportionment", error, |_| {
                format!("勘定科目「{id}」は家事按分されていません。")
            }),
        }
    }

    #[tool(
        description = "List the expense account titles shared with the household (家事按分) in a fiscal year, each with its business share (事業専用割合)."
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

fn expense_id(id: &str) -> Result<ExpenseAccountTitleId, ErrorData> {
    match account_title_id(id)? {
        AccountTitleId::Expense(id) => Ok(id),
        id => Err(ErrorData::invalid_params(
            format!(
                "勘定科目「{id}」は経費ではありません。家事按分できるのは経費の勘定科目だけです。"
            ),
            None,
        )),
    }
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

fn refusal<R>(
    tool: &str,
    error: ChangeHouseholdApportionmentError<R>,
    refusal: impl FnOnce(R) -> String,
) -> Result<CallToolResult, ErrorData> {
    use ChangeHouseholdApportionmentError as E;
    refused(match error {
        E::NotAMember(error) => return not_a_member(error),
        E::Conflict(_) => return conflict(),
        E::Storage(error) => return write_failure(tool, error),
        E::FiscalYearNotFound(error) => no_fiscal_year(error.id),
        E::FiscalYearClosed(error) => format!(
            "{}年の会計年度は締められているため、家事按分を変更できません。",
            error.id.year()
        ),
        E::Refused(error) => refusal(error),
        E::NotBookable(error) => not_bookable(error),
    })
}

fn set_refusal(error: SetHouseholdApportionmentError) -> String {
    use HouseholdApportionmentError as Invalid;
    use SetHouseholdApportionmentError as E;
    match error {
        E::AccountTitleNotFound(error) => format!("勘定科目「{}」はありません。", error.id),
        E::Invalid(Invalid::DepreciationExpense { id }) => format!(
            "勘定科目「{}」は減価償却費のため、家事按分できません。固定資産ごとの事業専用割合を correct_fixed_asset で指定してください。",
            AccountTitleId::Expense(id)
        ),
        E::Invalid(Invalid::WhollyBusiness { .. }) => "事業専用割合が100%の経費は、家事按分できません。家事按分をやめるには remove_household_apportionment を使ってください。".to_owned(),
        E::TooMany(error) => format!(
            "家事按分する勘定科目は{MAX_LINES}科目までです（{}科目になります）。",
            error.count
        ),
    }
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
    async fn points_to_the_removal_when_it_refuses_a_share_of_100() {
        assert_eq!(
            refusal(&set(&with_2026(), "expense_rent", 100).await),
            "事業専用割合が100%の経費は、家事按分できません。家事按分をやめるには remove_household_apportionment を使ってください。"
        );
    }

    async fn remove(ledger: &InMemoryLedger, account_title_id: &str) -> Value {
        let arguments =
            json!({ "tenantId": TENANT_A, "year": 2026, "accountTitleId": account_title_id });
        call(ledger, "remove_household_apportionment", arguments).await
    }

    #[tokio::test]
    async fn lists_an_expense_no_more_once_it_is_removed() {
        let ledger = with_2026();
        set(&ledger, "expense_rent", 60).await;

        let removed = answer(&remove(&ledger, "expense_rent").await);

        assert_eq!(
            removed,
            json!({ "accountTitleId": "expense_rent", "removed": true })
        );
        let listed = answer(&call(&ledger, "list_household_apportionments", year()).await);
        assert_eq!(listed, json!({ "householdApportionments": [] }));
    }

    #[tokio::test]
    async fn refuses_to_remove_an_expense_that_is_not_shared_as_a_tool_error() {
        assert_eq!(
            refusal(&remove(&with_2026(), "expense_rent").await),
            "勘定科目「expense_rent」は家事按分されていません。"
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
