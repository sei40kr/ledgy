use application::change_fiscal_year::{self, ChangeFiscalYearError};
use application::create_fiscal_year::{self, CreateFiscalYearError};
use application::list_fiscal_years::{self, ListFiscalYearsError};
use application::ports::{Ledger, TenantDirectory};
use chrono::{SecondsFormat, Utc};
use domain::fiscal_year::{ConsumptionTaxMethod, FiscalYear, Period, PeriodError};
use domain::ids::FiscalYearId;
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

use super::fixed_assets::not_bookable;
use super::transactions::date;
use super::{
    LedgyServer, TenantParams, answer, conflict, new_id, not_a_member, one_of, principal,
    read_failure, refused, tenant_id, write_failure,
};

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CreateFiscalYearParams {
    /// The tenant (set of books) to create the year in.
    tenant_id: String,
    /// The first day of the year's period, YYYY-MM-DD: the 1st of a month.
    first_day: String,
    /// The last day of the year's period, YYYY-MM-DD: the last day of a month. The period spans
    /// at most 12 months.
    last_day: String,
    /// How the business stands toward consumption tax for the year.
    #[schemars(extend("enum" = ConsumptionTaxMethod::SPELLINGS))]
    consumption_tax_method: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct FiscalYearParams {
    /// The tenant (set of books) the year belongs to.
    pub(super) tenant_id: String,
    /// The fiscal year's ID, as create_fiscal_year or list_fiscal_years returned it.
    pub(super) fiscal_year_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ConsumptionTaxMethodParams {
    /// The tenant (set of books) the year belongs to.
    tenant_id: String,
    /// The fiscal year's ID, as create_fiscal_year or list_fiscal_years returned it.
    fiscal_year_id: String,
    /// How the business stands toward consumption tax for the year.
    #[schemars(extend("enum" = ConsumptionTaxMethod::SPELLINGS))]
    consumption_tax_method: String,
}

#[tool_router(router = fiscal_year_router, vis = "pub(super)")]
impl<L: Ledger + Send + 'static, D: TenantDirectory + Send + 'static> LedgyServer<L, D> {
    #[tool(
        description = "Create a fiscal year in a tenant's books, open and with the given consumption tax method. Its period cannot overlap another fiscal year's or change later. The year's depreciation (減価償却) of the fixed assets already registered is booked with it. The server issues its ID."
    )]
    async fn create_fiscal_year(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<CreateFiscalYearParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let (first_day, last_day) = (date(&params.first_day)?, date(&params.last_day)?);
        let method = consumption_tax_method(&params.consumption_tax_method)?;
        let period = match Period::new(first_day, last_day) {
            Ok(period) => period,
            Err(error) => return refused(period_refusal(error)),
        };
        let id = FiscalYearId::new(new_id()).expect("a UUID v4 is canonical");
        let result = create_fiscal_year::create_fiscal_year(
            &*self.ledger,
            &principal,
            &tenant_id,
            id,
            period,
            method,
        )
        .await;
        match result {
            Ok(year) => answer(fiscal_year(&year.into())),
            Err(CreateFiscalYearError::NotAMember(error)) => not_a_member(error),
            Err(CreateFiscalYearError::Overlaps(error)) => refused(format!(
                "期間 {} はほかの会計年度の期間と重なっています。",
                span(error.period)
            )),
            Err(CreateFiscalYearError::DepreciationNotBookable(error)) => {
                refused(not_bookable(error))
            }
            Err(CreateFiscalYearError::AccountTitleNotFound(error)) => refused(format!(
                "固定資産の勘定科目「{}」が削除されているため、{}の減価償却を記帳できず、会計年度を作成できません。先に固定資産の勘定科目を変更してください。",
                error.id,
                span(period)
            )),
            Err(CreateFiscalYearError::Conflict(_)) => conflict(),
            Err(CreateFiscalYearError::Storage(error)) => {
                write_failure("create_fiscal_year", error)
            }
        }
    }

    #[tool(
        description = "List every fiscal year of a tenant's books by period, each with its ID, first and last day, consumption tax method, whether it is closed, and every closing and reopening."
    )]
    async fn list_fiscal_years(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<TenantParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let result =
            list_fiscal_years::list_fiscal_years(&*self.ledger, &principal, &tenant_id).await;
        match result {
            Ok(years) => answer(json!({
                "fiscalYears": years.iter().map(fiscal_year).collect::<Vec<_>>(),
            })),
            Err(ListFiscalYearsError::NotAMember(error)) => not_a_member(error),
            Err(ListFiscalYearsError::Storage(error)) => read_failure("list_fiscal_years", error),
        }
    }

    #[tool(
        description = "Close an open fiscal year so its transactions can no longer change. The closing is recorded with the user and the time."
    )]
    async fn close_fiscal_year(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<FiscalYearParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = fiscal_year_id(params.fiscal_year_id)?;
        let result = change_fiscal_year::close_fiscal_year(
            &*self.ledger,
            &principal,
            &tenant_id,
            id,
            Utc::now(),
        )
        .await;
        changed("close_fiscal_year", result, |error| {
            format!("{}はすでに締められています。", year_over(error.period))
        })
    }

    #[tool(
        description = "Reopen a closed fiscal year so its transactions can change again. The reopening is recorded with the user and the time."
    )]
    async fn reopen_fiscal_year(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<FiscalYearParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = fiscal_year_id(params.fiscal_year_id)?;
        let result = change_fiscal_year::reopen_fiscal_year(
            &*self.ledger,
            &principal,
            &tenant_id,
            id,
            Utc::now(),
        )
        .await;
        changed("reopen_fiscal_year", result, |error| {
            format!("{}は締められていません。", year_over(error.period))
        })
    }

    #[tool(description = "Set the consumption tax method of an open fiscal year.")]
    async fn set_consumption_tax_method(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<ConsumptionTaxMethodParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = fiscal_year_id(params.fiscal_year_id)?;
        let method = consumption_tax_method(&params.consumption_tax_method)?;
        let result = change_fiscal_year::set_consumption_tax_method(
            &*self.ledger,
            &principal,
            &tenant_id,
            id,
            method,
        )
        .await;
        changed("set_consumption_tax_method", result, |error| {
            format!(
                "{}は締められているため、消費税の課税方式を変更できません。",
                year_over(error.period)
            )
        })
    }
}

pub(super) fn fiscal_year_id(id: String) -> Result<FiscalYearId, ErrorData> {
    FiscalYearId::new(id.as_str()).map_err(|_| {
        ErrorData::invalid_params(
            format!("会計年度ID「{id}」は小文字のUUID（例: 0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d）で指定してください。"),
            None,
        )
    })
}

pub(super) fn not_found(id: &FiscalYearId) -> String {
    format!("会計年度「{}」はありません。", id.as_str())
}

pub(super) fn span(period: Period) -> String {
    format!("{}〜{}", period.first_day(), period.last_day())
}

pub(super) fn year_over(period: Period) -> String {
    format!("{}の会計年度", span(period))
}

fn period_refusal(error: PeriodError) -> String {
    match error {
        PeriodError::FirstDayMidMonth { first_day } => {
            format!("期間の初日（{first_day}）は月の1日にしてください。")
        }
        PeriodError::LastDayMidMonth { last_day } => {
            format!("期間の末日（{last_day}）は月の末日にしてください。")
        }
        PeriodError::EndsBeforeStart => "期間の末日は初日より後の日にしてください。".to_owned(),
        PeriodError::TooLong { months } => {
            format!(
                "期間は{}か月以内にしてください（{months}か月あります）。",
                Period::MAX_MONTHS
            )
        }
        PeriodError::OutOfRange => format!(
            "期間は{}年から{}年までの間で指定してください。",
            Period::MIN_YEAR,
            Period::MAX_YEAR
        ),
    }
}

fn consumption_tax_method(spelling: &str) -> Result<ConsumptionTaxMethod, ErrorData> {
    ConsumptionTaxMethod::from_spelling(spelling).ok_or_else(|| {
        ErrorData::invalid_params(
            format!(
                "消費税の課税方式に「{spelling}」は指定できません。{}",
                one_of(ConsumptionTaxMethod::SPELLINGS)
            ),
            None,
        )
    })
}

/// The changed year, or the refusal of the change worded by `refusal`.
fn changed<E>(
    tool: &str,
    result: Result<FiscalYear, ChangeFiscalYearError<E>>,
    refusal: impl FnOnce(E) -> String,
) -> Result<CallToolResult, ErrorData> {
    match result {
        Ok(year) => answer(fiscal_year(&year)),
        Err(ChangeFiscalYearError::NotAMember(error)) => not_a_member(error),
        Err(ChangeFiscalYearError::NotFound(error)) => refused(not_found(&error.id)),
        Err(ChangeFiscalYearError::Refused(error)) => refused(refusal(error)),
        Err(ChangeFiscalYearError::Conflict(_)) => conflict(),
        Err(ChangeFiscalYearError::Storage(error)) => write_failure(tool, error),
    }
}

fn fiscal_year(year: &FiscalYear) -> Value {
    let records: Vec<_> = year
        .closing_records()
        .iter()
        .map(|record| {
            json!({
                "action": record.action.spelling(),
                "by": record.by.as_str(),
                "at": record.at.to_rfc3339_opts(SecondsFormat::AutoSi, true),
            })
        })
        .collect();
    json!({
        "id": year.id().as_str(),
        "firstDay": year.period().first_day().to_string(),
        "lastDay": year.period().last_day().to_string(),
        "consumptionTaxMethod": year.consumption_tax_method().spelling(),
        "closed": matches!(year, FiscalYear::Closed(_)),
        "closingRecords": records,
    })
}

#[cfg(test)]
mod tests {
    use application::fakes::InMemoryLedger;
    use application::ports::StorageError;
    use chrono::DateTime;

    use crate::testing::{
        INTERNAL_ERROR, INVALID_PARAMS, TENANT_A, TENANT_B, answer, call, error, refusal,
    };

    use super::*;

    fn create_over(tenant_id: &str, first_day: &str, last_day: &str, method: &str) -> Value {
        json!({
            "tenantId": tenant_id,
            "firstDay": first_day,
            "lastDay": last_day,
            "consumptionTaxMethod": method,
        })
    }

    /// The arguments that create fiscal year 2026, January to December.
    fn create(tenant_id: &str, method: &str) -> Value {
        create_over(tenant_id, "2026-01-01", "2026-12-31", method)
    }

    /// Creates fiscal year 2026 in tenant `TENANT_A` and returns its ID.
    async fn created(ledger: &InMemoryLedger) -> String {
        let response = call(ledger, "create_fiscal_year", create(TENANT_A, "exempt")).await;
        answer(&response)["id"].as_str().unwrap().to_owned()
    }

    fn year(id: &str) -> Value {
        json!({ "tenantId": TENANT_A, "fiscalYearId": id })
    }

    #[tokio::test]
    async fn creates_an_open_year_under_a_new_id_and_returns_it() {
        let response = call(
            &InMemoryLedger::default(),
            "create_fiscal_year",
            create_over(TENANT_A, "2025-04-01", "2026-03-31", "twoTenthsSpecial"),
        )
        .await;

        let created = answer(&response);
        let id = created["id"].as_str().unwrap();
        assert!(FiscalYearId::new(id).is_ok(), "{id}");
        assert_eq!(
            created,
            json!({
                "id": id,
                "firstDay": "2025-04-01",
                "lastDay": "2026-03-31",
                "consumptionTaxMethod": "twoTenthsSpecial",
                "closed": false,
                "closingRecords": [],
            })
        );
    }

    #[tokio::test]
    async fn refuses_a_tenant_the_user_is_not_a_member_of() {
        let response = call(
            &InMemoryLedger::default(),
            "create_fiscal_year",
            create(TENANT_B, "general"),
        )
        .await;

        assert_eq!(
            refusal(&response),
            format!("テナント「{TENANT_B}」のメンバーではありません。")
        );
    }

    #[tokio::test]
    async fn refuses_a_period_that_overlaps_another_year() {
        let ledger = InMemoryLedger::default();
        created(&ledger).await;

        let response = call(
            &ledger,
            "create_fiscal_year",
            create_over(TENANT_A, "2026-12-01", "2027-11-30", "general"),
        )
        .await;

        assert_eq!(
            refusal(&response),
            "期間 2026-12-01〜2027-11-30 はほかの会計年度の期間と重なっています。"
        );
    }

    #[tokio::test]
    async fn refuses_a_period_of_part_months_backwards_over_twelve_months_or_out_of_range() {
        let ledger = InMemoryLedger::default();
        let refused = async |first_day, last_day| {
            let arguments = create_over(TENANT_A, first_day, last_day, "exempt");
            let response = call(&ledger, "create_fiscal_year", arguments).await;
            refusal(&response).to_owned()
        };

        assert_eq!(
            refused("2026-01-02", "2026-12-31").await,
            "期間の初日（2026-01-02）は月の1日にしてください。"
        );
        assert_eq!(
            refused("2026-01-01", "2026-12-30").await,
            "期間の末日（2026-12-30）は月の末日にしてください。"
        );
        assert_eq!(
            refused("2026-12-01", "2026-11-30").await,
            "期間の末日は初日より後の日にしてください。"
        );
        assert_eq!(
            refused("2026-01-01", "2027-01-31").await,
            "期間は12か月以内にしてください（13か月あります）。"
        );
        assert_eq!(
            refused("1949-01-01", "1949-12-31").await,
            "期間は1950年から2100年までの間で指定してください。"
        );
    }

    #[tokio::test]
    async fn hides_a_storage_failure_behind_a_generic_message() {
        let ledger = InMemoryLedger::failing(StorageError {
            message: "AccessDeniedException: arn:aws:sts::123456789012".to_owned(),
        });

        let created = call(&ledger, "create_fiscal_year", create(TENANT_A, "general")).await;
        let listed = call(
            &ledger,
            "list_fiscal_years",
            json!({ "tenantId": TENANT_A }),
        )
        .await;

        assert_eq!(
            error(&created),
            (
                INTERNAL_ERROR,
                "帳簿に書き込めませんでした。しばらくしてからもう一度お試しください。"
            )
        );
        assert_eq!(
            error(&listed),
            (
                INTERNAL_ERROR,
                "帳簿を読み込めませんでした。しばらくしてからもう一度お試しください。"
            )
        );
    }

    #[tokio::test]
    async fn refuses_malformed_ids_dates_and_an_unknown_consumption_tax_method() {
        let ledger = InMemoryLedger::default();
        let malformed = call(&ledger, "create_fiscal_year", create("t-1", "general")).await;
        let unknown = call(&ledger, "create_fiscal_year", create(TENANT_A, "exempted")).await;
        let slashed = call(
            &ledger,
            "create_fiscal_year",
            create_over(TENANT_A, "2026/01/01", "2026-12-31", "general"),
        )
        .await;
        let numbered = call(&ledger, "close_fiscal_year", year("2026")).await;

        assert_eq!(
            error(&malformed),
            (
                INVALID_PARAMS,
                "テナントID「t-1」は小文字のUUID（例: 0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d）で指定してください。"
            )
        );
        assert_eq!(
            error(&unknown),
            (
                INVALID_PARAMS,
                "消費税の課税方式に「exempted」は指定できません。exempt、general、simplified、twoTenthsSpecial のいずれかを指定してください。"
            )
        );
        assert_eq!(
            error(&slashed),
            (
                INVALID_PARAMS,
                "日付「2026/01/01」は YYYY-MM-DD の形式で指定してください。"
            )
        );
        assert_eq!(
            error(&numbered),
            (
                INVALID_PARAMS,
                "会計年度ID「2026」は小文字のUUID（例: 0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d）で指定してください。"
            )
        );
    }

    #[tokio::test]
    async fn closes_a_year_and_lists_every_year_by_period() {
        let ledger = InMemoryLedger::default();
        let later = created(&ledger).await;
        let earlier = answer(
            &call(
                &ledger,
                "create_fiscal_year",
                create_over(TENANT_A, "2025-01-01", "2025-12-31", "general"),
            )
            .await,
        );

        let closed = answer(&call(&ledger, "close_fiscal_year", year(&later)).await);
        let listed = answer(
            &call(
                &ledger,
                "list_fiscal_years",
                json!({ "tenantId": TENANT_A }),
            )
            .await,
        );

        let at = closed["closingRecords"][0]["at"].as_str().unwrap();
        assert!(DateTime::parse_from_rfc3339(at).is_ok(), "{at}");
        assert_eq!(
            closed,
            json!({
                "id": later,
                "firstDay": "2026-01-01",
                "lastDay": "2026-12-31",
                "consumptionTaxMethod": "exempt",
                "closed": true,
                "closingRecords": [{ "action": "close", "by": "u-1", "at": at }],
            })
        );
        assert_eq!(listed, json!({ "fiscalYears": [earlier, closed] }));
    }

    #[tokio::test]
    async fn reopens_a_closed_year_and_sets_the_method_of_an_open_one() {
        let ledger = InMemoryLedger::default();
        let id = created(&ledger).await;
        call(&ledger, "close_fiscal_year", year(&id)).await;

        let reopened = answer(&call(&ledger, "reopen_fiscal_year", year(&id)).await);
        let mut method = year(&id);
        method["consumptionTaxMethod"] = json!("simplified");
        let set = answer(&call(&ledger, "set_consumption_tax_method", method).await);

        assert_eq!(reopened["closed"], json!(false));
        assert_eq!(reopened["closingRecords"][1]["action"], json!("reopen"));
        assert_eq!(set["consumptionTaxMethod"], json!("simplified"));
    }

    #[tokio::test]
    async fn refuses_an_unknown_year_and_a_change_its_state_forbids() {
        let ledger = InMemoryLedger::default();
        let id = created(&ledger).await;
        let missing = "0192f5c4-8a3e-4b21-9c4d-5e6f7a8b9c0d";

        let unknown = call(&ledger, "close_fiscal_year", year(missing)).await;
        let reopen_open = call(&ledger, "reopen_fiscal_year", year(&id)).await;
        call(&ledger, "close_fiscal_year", year(&id)).await;
        let close_closed = call(&ledger, "close_fiscal_year", year(&id)).await;
        let mut method = year(&id);
        method["consumptionTaxMethod"] = json!("general");
        let set_closed = call(&ledger, "set_consumption_tax_method", method).await;

        assert_eq!(
            refusal(&unknown),
            format!("会計年度「{missing}」はありません。")
        );
        assert_eq!(
            refusal(&reopen_open),
            "2026-01-01〜2026-12-31の会計年度は締められていません。"
        );
        assert_eq!(
            refusal(&close_closed),
            "2026-01-01〜2026-12-31の会計年度はすでに締められています。"
        );
        assert_eq!(
            refusal(&set_closed),
            "2026-01-01〜2026-12-31の会計年度は締められているため、消費税の課税方式を変更できません。"
        );
    }
}
