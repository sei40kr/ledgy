use application::change_fiscal_year::{self, ChangeFiscalYearError};
use application::create_fiscal_year::{self, CreateFiscalYearError};
use application::list_fiscal_years::{self, ListFiscalYearsError};
use application::ports::{Ledger, TenantDirectory};
use chrono::{SecondsFormat, Utc};
use domain::fiscal_year::{ConsumptionTaxMethod, FiscalYear};
use domain::ids::{CreatableFiscalYearId, FiscalYearId};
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

use super::{
    LedgyServer, TenantParams, answer, conflict, not_a_member, one_of, principal, read_failure,
    refused, tenant_id, write_failure,
};

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct FiscalYearParams {
    /// The tenant (set of books) the year belongs to.
    pub(super) tenant_id: String,
    /// The calendar year. A sole proprietor's fiscal year runs from January to December.
    pub(super) year: i32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ConsumptionTaxMethodParams {
    /// The tenant (set of books) the year belongs to.
    tenant_id: String,
    /// The calendar year. A sole proprietor's fiscal year runs from January to December.
    year: i32,
    /// How the business stands toward consumption tax for the year.
    #[schemars(extend("enum" = ConsumptionTaxMethod::SPELLINGS))]
    consumption_tax_method: String,
}

#[tool_router(router = fiscal_year_router, vis = "pub(super)")]
impl<L: Ledger + Send + 'static, D: TenantDirectory + Send + 'static> LedgyServer<L, D> {
    #[tool(
        description = "Create a fiscal year in a tenant's books, open and with the given consumption tax method."
    )]
    async fn create_fiscal_year(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<ConsumptionTaxMethodParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = creatable_year(params.year)?;
        let method = consumption_tax_method(&params.consumption_tax_method)?;
        let result = create_fiscal_year::create_fiscal_year(
            &*self.ledger,
            &principal,
            &tenant_id,
            year,
            method,
        )
        .await;
        match result {
            Ok(year) => answer(fiscal_year(&year.into())),
            Err(CreateFiscalYearError::NotAMember(error)) => not_a_member(error),
            Err(CreateFiscalYearError::Exists(error)) => refused(format!(
                "{}年の会計年度はすでに作成されています。",
                error.id.year()
            )),
            Err(CreateFiscalYearError::Storage(error)) => {
                write_failure("create_fiscal_year", error)
            }
        }
    }

    #[tool(
        description = "List every fiscal year of a tenant's books, oldest first, with its consumption tax method, whether it is closed, and every closing and reopening."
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
        let result = change_fiscal_year::close_fiscal_year(
            &*self.ledger,
            &principal,
            &tenant_id,
            FiscalYearId::new(params.year),
            Utc::now(),
        )
        .await;
        changed("close_fiscal_year", result, |error| {
            format!("{}年の会計年度はすでに締められています。", error.id.year())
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
        let result = change_fiscal_year::reopen_fiscal_year(
            &*self.ledger,
            &principal,
            &tenant_id,
            FiscalYearId::new(params.year),
            Utc::now(),
        )
        .await;
        changed("reopen_fiscal_year", result, |error| {
            format!("{}年の会計年度は締められていません。", error.id.year())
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
        let method = consumption_tax_method(&params.consumption_tax_method)?;
        let result = change_fiscal_year::set_consumption_tax_method(
            &*self.ledger,
            &principal,
            &tenant_id,
            FiscalYearId::new(params.year),
            method,
        )
        .await;
        changed("set_consumption_tax_method", result, |error| {
            format!(
                "{}年の会計年度は締められているため、消費税の課税方式を変更できません。",
                error.id.year()
            )
        })
    }
}

fn creatable_year(year: i32) -> Result<CreatableFiscalYearId, ErrorData> {
    CreatableFiscalYearId::new(year).map_err(|error| {
        ErrorData::invalid_params(
            format!(
                "{}年の会計年度は作成できません。{}年から{}年までの年を指定してください。",
                error.year,
                CreatableFiscalYearId::MIN,
                CreatableFiscalYearId::MAX
            ),
            None,
        )
    })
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
        Err(ChangeFiscalYearError::NotFound(error)) => {
            refused(format!("{}年の会計年度はありません。", error.id.year()))
        }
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
        "fiscalYear": year.id().year(),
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

    fn create(tenant_id: &str, consumption_tax_method: &str) -> Value {
        json!({
            "tenantId": tenant_id,
            "year": 2026,
            "consumptionTaxMethod": consumption_tax_method,
        })
    }

    fn year_2026() -> Value {
        json!({ "tenantId": TENANT_A, "year": 2026 })
    }

    #[tokio::test]
    async fn creates_an_open_year_and_returns_it() {
        let response = call(
            &InMemoryLedger::default(),
            "create_fiscal_year",
            create(TENANT_A, "twoTenthsSpecial"),
        )
        .await;

        assert_eq!(
            answer(&response),
            json!({
                "fiscalYear": 2026,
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
    async fn refuses_a_year_that_already_exists() {
        let ledger = InMemoryLedger::default();
        call(&ledger, "create_fiscal_year", create(TENANT_A, "exempt")).await;

        let response = call(&ledger, "create_fiscal_year", create(TENANT_A, "general")).await;

        assert_eq!(
            refusal(&response),
            "2026年の会計年度はすでに作成されています。"
        );
    }

    #[tokio::test]
    async fn creates_only_a_year_in_range_and_stores_nothing_otherwise() {
        let ledger = InMemoryLedger::default();
        let create = |year: i32| {
            call(
                &ledger,
                "create_fiscal_year",
                json!({
                    "tenantId": TENANT_A,
                    "year": year,
                    "consumptionTaxMethod": "exempt",
                }),
            )
        };

        let too_early = create(1949).await;
        let earliest = create(1950).await;
        let latest = create(2100).await;
        let too_late = create(2101).await;
        let listed = answer(
            &call(
                &ledger,
                "list_fiscal_years",
                json!({ "tenantId": TENANT_A }),
            )
            .await,
        );

        assert_eq!(
            error(&too_early),
            (
                INVALID_PARAMS,
                "1949年の会計年度は作成できません。1950年から2100年までの年を指定してください。"
            )
        );
        assert_eq!(
            error(&too_late),
            (
                INVALID_PARAMS,
                "2101年の会計年度は作成できません。1950年から2100年までの年を指定してください。"
            )
        );
        assert_eq!(
            listed,
            json!({ "fiscalYears": [answer(&earliest), answer(&latest)] })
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
    async fn refuses_a_tenant_id_that_is_not_a_uuid_and_an_unknown_consumption_tax_method() {
        let ledger = InMemoryLedger::default();
        let malformed = call(&ledger, "create_fiscal_year", create("t-1", "general")).await;
        let unknown = call(&ledger, "create_fiscal_year", create(TENANT_A, "exempted")).await;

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
    }

    #[tokio::test]
    async fn closes_a_year_and_lists_it_with_the_closing() {
        let ledger = InMemoryLedger::default();
        call(&ledger, "create_fiscal_year", create(TENANT_A, "exempt")).await;

        let closed = answer(&call(&ledger, "close_fiscal_year", year_2026()).await);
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
                "fiscalYear": 2026,
                "consumptionTaxMethod": "exempt",
                "closed": true,
                "closingRecords": [{ "action": "close", "by": "u-1", "at": at }],
            })
        );
        assert_eq!(listed, json!({ "fiscalYears": [closed] }));
    }

    #[tokio::test]
    async fn reopens_a_closed_year_and_sets_the_method_of_an_open_one() {
        let ledger = InMemoryLedger::default();
        call(&ledger, "create_fiscal_year", create(TENANT_A, "exempt")).await;
        call(&ledger, "close_fiscal_year", year_2026()).await;

        let reopened = answer(&call(&ledger, "reopen_fiscal_year", year_2026()).await);
        let set = answer(
            &call(
                &ledger,
                "set_consumption_tax_method",
                create(TENANT_A, "simplified"),
            )
            .await,
        );

        assert_eq!(reopened["closed"], json!(false));
        assert_eq!(reopened["closingRecords"][1]["action"], json!("reopen"));
        assert_eq!(set["consumptionTaxMethod"], json!("simplified"));
    }

    #[tokio::test]
    async fn refuses_an_unknown_year_and_a_change_its_state_forbids() {
        let ledger = InMemoryLedger::default();
        call(&ledger, "create_fiscal_year", create(TENANT_A, "exempt")).await;

        let unknown = call(
            &ledger,
            "close_fiscal_year",
            json!({ "tenantId": TENANT_A, "year": 2025 }),
        )
        .await;
        let reopen_open = call(&ledger, "reopen_fiscal_year", year_2026()).await;
        call(&ledger, "close_fiscal_year", year_2026()).await;
        let close_closed = call(&ledger, "close_fiscal_year", year_2026()).await;
        let set_closed = call(
            &ledger,
            "set_consumption_tax_method",
            create(TENANT_A, "general"),
        )
        .await;

        assert_eq!(refusal(&unknown), "2025年の会計年度はありません。");
        assert_eq!(
            refusal(&reopen_open),
            "2026年の会計年度は締められていません。"
        );
        assert_eq!(
            refusal(&close_closed),
            "2026年の会計年度はすでに締められています。"
        );
        assert_eq!(
            refusal(&set_closed),
            "2026年の会計年度は締められているため、消費税の課税方式を変更できません。"
        );
    }
}
