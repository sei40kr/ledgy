use std::collections::BTreeMap;

use application::change_household_apportionment::{
    self, ChangeHouseholdApportionmentError, SetHouseholdApportionmentError,
};
use application::get_account_title_names::get_account_title_names;
use application::list_household_apportionments::{self, ListHouseholdApportionmentsError};
use application::ports::{Ledger, TenantDirectory};
use domain::business_share::BusinessShare;
use domain::household_apportionment::{
    HouseholdApportionment, HouseholdApportionmentError, HouseholdApportionments,
    HouseholdPartOutOfRangeError,
};
use domain::ids::{AccountTitleId, ExpenseAccountTitleId, FiscalYearId};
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
struct SetHouseholdApportionmentParams {
    /// The tenant (set of books) the year belongs to.
    tenant_id: String,
    /// The calendar year. A sole proprietor's fiscal year runs from January to December.
    year: i32,
    /// The expense account title, by the ID list_account_titles returns.
    account_title_id: String,
    /// The business share (事業専用割合) in percent.
    #[schemars(range(min = 0, max = 99))]
    business_share: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct HouseholdApportionmentParams {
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
        description = "Set the household apportionment (家事按分) of an expense account title in an open fiscal year. The household part is moved to 事業主貸 automatically, so record the expense's whole amount, not the business part alone."
    )]
    async fn set_household_apportionment(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<SetHouseholdApportionmentParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = FiscalYearId::new(params.year);
        let id = expense_account_title_id(&params.account_title_id)?;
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
        description = "Delete the household apportionment (家事按分) of an expense account title in an open fiscal year."
    )]
    async fn delete_household_apportionment(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<HouseholdApportionmentParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = FiscalYearId::new(params.year);
        let id = expense_account_title_id(&params.account_title_id)?;
        let result = change_household_apportionment::delete_household_apportionment(
            &*self.ledger,
            &principal,
            &tenant_id,
            year,
            &id,
        )
        .await;
        let id = AccountTitleId::Expense(id);
        let not_set = |_| {
            let year = year.year();
            format!("勘定科目「{id}」には、{year}年の家事按分が設定されていません。")
        };
        match result {
            Ok(()) => answer(json!({ "accountTitleId": id.to_string(), "deleted": true })),
            Err(error) => refusal("delete_household_apportionment", error, not_set),
        }
    }

    #[tool(description = "List the household apportionments (家事按分) of a fiscal year.")]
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

fn business_share(percent: u64) -> Result<BusinessShare, ErrorData> {
    BusinessShare::new(percent).map_err(|error| {
        ErrorData::invalid_params(
            format!(
                "事業専用割合「{}」は0以上99以下の整数（%）で指定してください。",
                error.percent
            ),
            None,
        )
    })
}

fn expense_account_title_id(id: &str) -> Result<ExpenseAccountTitleId, ErrorData> {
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
    let id = AccountTitleId::Expense(apportionment.account_title_id().clone());
    json!({
        "accountTitleId": id.to_string(),
        "accountTitleName": names.get(&id),
        "businessShare": apportionment.business_share().percent(),
    })
}

fn no_fiscal_year(id: FiscalYearId) -> String {
    format!("{}年の会計年度はありません。", id.year())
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
        E::HouseholdPartOutOfRange(error) => household_part_out_of_range(error),
    })
}

fn set_refusal(error: SetHouseholdApportionmentError) -> String {
    use HouseholdApportionmentError as Invalid;
    use SetHouseholdApportionmentError as E;
    match error {
        E::AccountTitleNotFound(error) => format!("勘定科目「{}」はありません。", error.id),
        E::Invalid(Invalid::DepreciationExpense { account_title_id }) => format!(
            "勘定科目「{}」は決算書の減価償却費に計上するため、家事按分できません。固定資産ごとの事業専用割合を correct_fixed_asset で指定してください。",
            AccountTitleId::Expense(account_title_id)
        ),
        E::Invalid(Invalid::NoHouseholdPart(_)) => "事業専用割合が100%の経費は、家事按分できません。設定済みの家事按分は delete_household_apportionment で削除してください。".to_owned(),
        E::TooMany(_) => format!(
            "家事按分できる勘定科目は、1年度に{}科目までです。",
            HouseholdApportionments::MAX
        ),
    }
}

pub(super) fn household_part_out_of_range(error: HouseholdPartOutOfRangeError) -> String {
    format!(
        "勘定科目「{}」の家事分（{}円）が大きすぎるため、記帳できません。",
        AccountTitleId::Expense(error.account_title_id),
        error.error.value
    )
}

#[cfg(test)]
mod tests {
    use application::fakes::InMemoryLedger;
    use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear};
    use domain::household_apportionment::TooManyHouseholdApportionmentsError;
    use domain::ids::TenantId;
    use domain::money::MonetaryAmountOutOfRangeError;

    use super::*;
    use crate::testing::{INVALID_PARAMS, TENANT_A, answer, call, error, refusal};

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

    async fn set(ledger: &InMemoryLedger, account_title_id: &str, percent: u64) -> Value {
        let arguments = share(account_title_id, percent);
        call(ledger, "set_household_apportionment", arguments).await
    }

    async fn delete(ledger: &InMemoryLedger, account_title_id: &str) -> Value {
        let arguments =
            json!({ "tenantId": TENANT_A, "year": 2026, "accountTitleId": account_title_id });
        call(ledger, "delete_household_apportionment", arguments).await
    }

    #[tokio::test]
    async fn answers_the_household_apportionment_it_set() {
        let rent = answer(&set(&with_2026(), "expense_rent", 60).await);

        assert_eq!(
            rent,
            json!({
                "accountTitleId": "expense_rent",
                "accountTitleName": "地代家賃",
                "businessShare": 60,
            })
        );
    }

    #[tokio::test]
    async fn lists_the_household_apportionments_in_the_order_of_their_account_title_ids() {
        let ledger = with_2026();
        let supplies = answer(&set(&ledger, "expense_supplies", 50).await);
        let rent = answer(&set(&ledger, "expense_rent", 60).await);

        let listed = answer(&call(&ledger, "list_household_apportionments", year()).await);

        assert_eq!(
            listed,
            json!({ "householdApportionments": [rent, supplies] })
        );
    }

    #[tokio::test]
    async fn answers_the_account_title_whose_household_apportionment_it_deleted() {
        let ledger = with_2026();
        set(&ledger, "expense_rent", 60).await;

        assert_eq!(
            answer(&delete(&ledger, "expense_rent").await),
            json!({ "accountTitleId": "expense_rent", "deleted": true })
        );
    }

    #[tokio::test]
    async fn refuses_an_account_title_that_is_no_expense_as_invalid_params() {
        let refused = set(&with_2026(), "asset_cash", 50).await;

        let message = "勘定科目「asset_cash」は経費ではありません。家事按分できるのは経費の勘定科目だけです。";
        assert_eq!(error(&refused), (INVALID_PARAMS, message));
    }

    #[tokio::test]
    async fn refuses_a_business_share_over_100_percent_as_invalid_params() {
        let refused = set(&with_2026(), "expense_rent", 101).await;

        let message = "事業専用割合「101」は0以上99以下の整数（%）で指定してください。";
        assert_eq!(error(&refused), (INVALID_PARAMS, message));
    }

    #[tokio::test]
    async fn words_the_refusal_to_set_a_household_apportionment_by_its_reason() {
        for (account_title_id, percent, message) in [
            (
                "expense_rent",
                100,
                "事業専用割合が100%の経費は、家事按分できません。設定済みの家事按分は delete_household_apportionment で削除してください。",
            ),
            (
                "expense_depreciation",
                50,
                "勘定科目「expense_depreciation」は決算書の減価償却費に計上するため、家事按分できません。固定資産ごとの事業専用割合を correct_fixed_asset で指定してください。",
            ),
            (
                "expense_nothing",
                50,
                "勘定科目「expense_nothing」はありません。",
            ),
        ] {
            let refused = set(&with_2026(), account_title_id, percent).await;

            assert_eq!(refusal(&refused), message);
        }
        assert_eq!(
            set_refusal(SetHouseholdApportionmentError::TooMany(
                TooManyHouseholdApportionmentsError
            )),
            "家事按分できる勘定科目は、1年度に50科目までです。"
        );
    }

    #[tokio::test]
    async fn words_the_refusal_to_delete_a_household_apportionment_that_is_not_set() {
        assert_eq!(
            refusal(&delete(&with_2026(), "expense_rent").await),
            "勘定科目「expense_rent」には、2026年の家事按分が設定されていません。"
        );
    }

    #[tokio::test]
    async fn words_the_refusal_to_change_a_closed_year() {
        let ledger = with_2026();
        call(&ledger, "close_fiscal_year", year()).await;

        assert_eq!(
            refusal(&set(&ledger, "expense_rent", 50).await),
            "2026年の会計年度は締められているため、家事按分を変更できません。"
        );
    }

    #[tokio::test]
    async fn words_the_refusal_of_a_missing_year() {
        let empty = InMemoryLedger::default();

        for refused in [
            set(&empty, "expense_rent", 50).await,
            call(&empty, "list_household_apportionments", year()).await,
        ] {
            assert_eq!(refusal(&refused), "2026年の会計年度はありません。");
        }
    }

    #[test]
    fn words_a_household_part_too_large_to_book() {
        let AccountTitleId::Expense(account_title_id) = "expense_rent".parse().unwrap() else {
            unreachable!("expense_rent is an expense")
        };
        let error = MonetaryAmountOutOfRangeError {
            value: 9_007_199_254_740_992,
        };

        assert_eq!(
            household_part_out_of_range(HouseholdPartOutOfRangeError {
                account_title_id,
                error,
            }),
            "勘定科目「expense_rent」の家事分（9007199254740992円）が大きすぎるため、記帳できません。"
        );
    }
}
