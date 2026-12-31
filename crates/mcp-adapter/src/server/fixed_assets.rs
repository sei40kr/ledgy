use std::collections::BTreeMap;

use application::book_depreciation::{
    self, BookDepreciationError, BookedDepreciation, DepreciationNotBookableError,
};
use application::change_fixed_asset;
use application::get_account_title_names::get_account_title_names;
use application::list_fixed_assets::{self, ListFixedAssetsError};
use application::ports::{Ledger, TenantDirectory};
use application::principal::Principal;
use application::register_fixed_asset::{self, WriteFixedAssetError};
use chrono::Datelike;
use domain::fixed_asset::{
    BusinessShare, Depreciation, DepreciationEntryError, DepreciationMethod, FixedAsset,
    FixedAssetContent, FixedAssetError, FixedAssetKind, IntangibleDecliningBalanceError,
    KindAndMethod, MethodColumn, MethodKind, RateColumn, UsefulLife, UsefulLifeMismatchError,
};
use domain::ids::{AccountTitleId, FiscalYearId, FixedAssetId, TenantId};
use domain::money::{MAX_SAFE_YEN, MonetaryAmount, PositiveMonetaryAmount};
use domain::name::Name;
use domain::transaction::{MAX_LINES, TransactionContentError};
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
use super::transactions::{content_value, date, write_refusal};
use super::{
    LedgyServer, TenantParams, answer, conflict, name, names_refusal, new_id, not_a_member,
    principal, read_failure, refused, tenant_id, write_failure,
};

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct AssetFields {
    /// The asset's name, as the 減価償却費の計算 shows it.
    name: String,
    /// What the tax law counts it as, which decides the methods it allows and what is left at the
    /// end: building (建物), buildingImprovement (建物附属設備, such as wiring or air
    /// conditioning), structure (構築物, such as paving or a fence), equipment (機械装置,
    /// 車両運搬具, and 工具器具備品), or intangible (無形固定資産, such as software).
    #[schemars(extend("enum" = FixedAssetKind::SPELLINGS))]
    asset_kind: String,
    /// The asset account title it is booked on, by the ID list_account_titles returns: one whose
    /// line is depreciation, such as asset_tools_and_equipment (工具器具備品). Software and other
    /// intangible assets need an account title of the tenant's own, added with add_account_title.
    account_title_id: String,
    /// The day it was acquired, YYYY-MM-DD. It decides which rules and rates apply.
    acquired_on: String,
    /// The day it entered business use (事業供用日), YYYY-MM-DD, on or after acquiredOn. When it is
    /// later, as for a home or car used privately first, the book value starts lower by the
    /// private years.
    in_service_on: String,
    /// 取得価額, in yen.
    cost: i64,
    /// straightLine (定額法, the default by law), decliningBalance (定率法, only if the proprietor
    /// has filed for it), lumpSum (一括償却資産, 100,000 to under 200,000 yen), or smallAmount
    /// (少額減価償却資産の特例 措法28の2, 100,000 to under 300,000 yen, or under 400,000 yen if
    /// acquired from 2026-04-01 to 2029-03-31). An asset acquired before 2007-04-01 takes 旧定額法
    /// or 旧定率法 by the same two values. decliningBalance is refused for an intangible, for a
    /// building acquired from 1998-04-01, and for a buildingImprovement or structure acquired from
    /// 2016-04-01.
    #[schemars(extend("enum" = MethodKind::SPELLINGS))]
    method: String,
    /// 法定耐用年数, 2 to 100 years: required for straightLine and decliningBalance, omitted for
    /// lumpSum and smallAmount.
    useful_life: Option<u64>,
    /// 事業専用割合: the percent of the asset used for business, an integer from 0 to 100.
    #[schemars(range(min = 0, max = 100))]
    business_share: u64,
    /// The day it was sold, scrapped, or turned to household use, YYYY-MM-DD, if it was.
    disposed_on: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct RegisterParams {
    /// The tenant (set of books) to register the asset in.
    tenant_id: String,
    #[serde(flatten)]
    asset: AssetFields,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CorrectParams {
    /// The tenant (set of books) the asset belongs to.
    tenant_id: String,
    /// The asset's ID, as register_fixed_asset or list_fixed_assets returned it.
    fixed_asset_id: String,
    #[serde(flatten)]
    asset: AssetFields,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct FixedAssetParams {
    /// The tenant (set of books) the asset belongs to.
    tenant_id: String,
    /// The asset's ID, as register_fixed_asset or list_fixed_assets returned it.
    fixed_asset_id: String,
}

#[tool_router(router = fixed_asset_router, vis = "pub(super)")]
impl<L: Ledger + Send + 'static, D: TenantDirectory + Send + 'static> LedgyServer<L, D> {
    #[tool(
        description = "Register a fixed asset (固定資産) in the tenant's register, from which its depreciation is computed. The depreciation entry (減価償却の仕訳) of every open fiscal year it depreciates in is booked or updated with it. The server issues its ID. Book its acquisition with record_transaction as usual, debiting its account title. Refused if it would change the depreciation of a closed fiscal year, or if the smallAmount assets entering service in one year would cost more than 3,000,000 yen. In the year the business starts or ends the law prorates that cap by month, which is not checked."
    )]
    async fn register_fixed_asset(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<RegisterParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = FixedAssetId::new(new_id()).expect("a UUID v4 is canonical");
        let name = match name(&params.asset.name) {
            Ok(name) => name,
            Err(refusal) => return refused(refusal),
        };
        let content = content(name, params.asset)?;
        let result = register_fixed_asset::register_fixed_asset(
            &*self.ledger,
            &principal,
            &tenant_id,
            id,
            content,
        )
        .await;
        self.written_asset("register_fixed_asset", &principal, &tenant_id, result)
            .await
    }

    #[tool(
        description = "List the tenant's fixed assets, disposed ones included, by acquisition day and then name."
    )]
    async fn list_fixed_assets(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<TenantParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let result =
            list_fixed_assets::list_fixed_assets(&*self.ledger, &principal, &tenant_id).await;
        let assets = match result {
            Ok(assets) => assets,
            Err(ListFixedAssetsError::NotAMember(error)) => return not_a_member(error),
            Err(ListFixedAssetsError::Storage(error)) => {
                return read_failure("list_fixed_assets", error);
            }
        };
        match get_account_title_names(&*self.ledger, &principal, &tenant_id).await {
            Ok(names) => answer(json!({
                "fixedAssets": assets
                    .iter()
                    .map(|asset| asset_value(asset, &names))
                    .collect::<Vec<_>>(),
            })),
            Err(error) => names_refusal("list_fixed_assets", error),
        }
    }

    #[tool(
        description = "Correct a fixed asset by giving every field again, or record its disposal (sale, scrapping, or turning to household use) with disposedOn: depreciation in that year runs to the month of disposal. Book the sale or the loss of the remaining book value with record_transaction. The depreciation entry of every open fiscal year it changes is updated with it. Refused if it would change the asset's row in a closed fiscal year's 減価償却費の計算, name included; reopen that year first."
    )]
    async fn correct_fixed_asset(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<CorrectParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = fixed_asset_id(params.fixed_asset_id)?;
        let name = match name(&params.asset.name) {
            Ok(name) => name,
            Err(refusal) => return refused(refusal),
        };
        let content = content(name, params.asset)?;
        let result = change_fixed_asset::correct_fixed_asset(
            &*self.ledger,
            &principal,
            &tenant_id,
            id,
            content,
        )
        .await;
        self.written_asset("correct_fixed_asset", &principal, &tenant_id, result)
            .await
    }

    #[tool(
        description = "Delete a fixed asset registered by mistake. Record a disposal with correct_fixed_asset instead. The depreciation entry of every open fiscal year it changes is updated with it, or removed once nothing depreciates. Refused if a closed fiscal year shows its depreciation."
    )]
    async fn delete_fixed_asset(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<FixedAssetParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = fixed_asset_id(params.fixed_asset_id)?;
        let result =
            change_fixed_asset::delete_fixed_asset(&*self.ledger, &principal, &tenant_id, &id)
                .await;
        match result {
            Ok(()) => answer(json!({ "id": id.as_str(), "deleted": true })),
            Err(error) => refusal("delete_fixed_asset", error),
        }
    }

    #[tool(
        description = "Book an open fiscal year's depreciation (減価償却), computed from the fixed asset register, as one system transaction dated December 31, which no user updates or deletes. It debits 減価償却費 by the business parts (each asset's depreciation × 事業専用割合, rounded up) and 事業主貸 by the rest, and credits each account title by the whole depreciation of its assets. A year's depreciation is the full-year amount × the months in service / 12, a partial month counting whole, every yen fraction rounded up, leaving 1 yen of a tangible asset under straightLine and decliningBalance. Creating a fiscal year and registering, correcting, or deleting a fixed asset already keep the transaction up to date, so run it to see the figures. Returns the year's 減価償却費の計算, a row per asset, and the content of the transaction, null when there is none."
    )]
    async fn book_depreciation(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<FiscalYearParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = FiscalYearId::new(params.year);
        let result =
            book_depreciation::book_depreciation(&*self.ledger, &principal, &tenant_id, year).await;
        match result {
            Ok(BookedDepreciation { rows, entry }) => {
                let entry = match &entry {
                    Some(entry) => {
                        let names_by_id = self
                            .read_names(&principal, &tenant_id, &[entry])
                            .await
                            .readable("book_depreciation");
                        content_value(entry, &names_by_id)
                    }
                    None => Value::Null,
                };
                answer(json!({
                    "depreciation": rows.iter().map(depreciation_value).collect::<Vec<_>>(),
                    "entry": entry,
                }))
            }
            Err(BookDepreciationError::NotBookable(error)) => refused(not_bookable(error)),
            Err(BookDepreciationError::Write(error)) => write_refusal("book_depreciation", error),
        }
    }
}

impl<L: Ledger, D> LedgyServer<L, D> {
    async fn written_asset(
        &self,
        tool: &str,
        principal: &Principal,
        tenant_id: &TenantId,
        result: Result<FixedAsset, WriteFixedAssetError>,
    ) -> Result<CallToolResult, ErrorData> {
        let asset = match result {
            Ok(asset) => asset,
            Err(error) => return refusal(tool, error),
        };
        let names = get_account_title_names(&*self.ledger, principal, tenant_id)
            .await
            .unwrap_or_else(|error| {
                eprintln!("{tool}: written, but names could not be read: {error:?}");
                BTreeMap::new()
            });
        answer(asset_value(&asset, &names))
    }
}

fn fixed_asset_id(id: String) -> Result<FixedAssetId, ErrorData> {
    FixedAssetId::new(id.as_str()).map_err(|_| {
        ErrorData::invalid_params(
            format!("固定資産ID「{id}」は小文字のUUID（例: 0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d）で指定してください。"),
            None,
        )
    })
}

fn content(name: Name, fields: AssetFields) -> Result<FixedAssetContent, ErrorData> {
    let invalid = |message: String| ErrorData::invalid_params(message, None);
    let account_title_id = match account_title_id(&fields.account_title_id)? {
        AccountTitleId::Asset(id) => id,
        id => {
            return Err(invalid(format!(
                "勘定科目「{id}」は資産ではありません。固定資産は減価償却資産の勘定科目に計上してください。"
            )));
        }
    };
    let cost = MonetaryAmount::new(fields.cost)
        .ok()
        .and_then(|cost| PositiveMonetaryAmount::new(cost).ok())
        .ok_or_else(|| {
            invalid(format!(
                "取得価額「{}」は1以上{MAX_SAFE_YEN}以下の整数（円）で指定してください。",
                fields.cost
            ))
        })?;
    let kind = FixedAssetKind::from_spelling(&fields.asset_kind).ok_or_else(|| {
        invalid(format!(
            "資産の種類「{}」は {}",
            fields.asset_kind,
            super::one_of(FixedAssetKind::SPELLINGS)
        ))
    })?;
    let method_kind = MethodKind::from_spelling(&fields.method).ok_or_else(|| {
        invalid(format!(
            "償却方法「{}」は {}",
            fields.method,
            super::one_of(MethodKind::SPELLINGS)
        ))
    })?;
    let useful_life = fields
        .useful_life
        .map(UsefulLife::new)
        .transpose()
        .map_err(|error| {
            invalid(format!(
                "耐用年数「{}」は{}以上{}以下の整数（年）で指定してください。",
                error.years,
                UsefulLife::MIN,
                UsefulLife::MAX
            ))
        })?;
    let method = DepreciationMethod::new(method_kind, useful_life).map_err(|error| {
        invalid(match error {
            UsefulLifeMismatchError::Missing(kind) => format!(
                "{}（{}）には耐用年数（usefulLife）を指定してください。",
                method_name(kind),
                kind.spelling()
            ),
            UsefulLifeMismatchError::Unused(kind) => format!(
                "{}（{}）には耐用年数（usefulLife）を指定しません。",
                method_name(kind),
                kind.spelling()
            ),
        })
    })?;
    let kind_and_method =
        KindAndMethod::new(kind, method).map_err(|IntangibleDecliningBalanceError| {
            invalid(format!(
                "{}は{}では償却できません。{}（{}）を指定してください。",
                kind_name(FixedAssetKind::Intangible),
                method_name(MethodKind::DecliningBalance),
                method_name(MethodKind::StraightLine),
                MethodKind::StraightLine.spelling()
            ))
        })?;
    let business_share = BusinessShare::new(fields.business_share).map_err(|error| {
        invalid(format!(
            "事業専用割合「{}」は0以上100以下の整数（%）で指定してください。",
            error.percent
        ))
    })?;
    let disposed_on = fields.disposed_on.as_deref().map(date).transpose()?;
    let (acquired_on, in_service_on) = (date(&fields.acquired_on)?, date(&fields.in_service_on)?);
    Ok(FixedAssetContent {
        name,
        kind_and_method,
        account_title_id,
        acquired_on,
        in_service_on,
        cost,
        business_share,
        disposed_on,
    })
}

fn method_name(kind: MethodKind) -> &'static str {
    match kind {
        MethodKind::StraightLine => "定額法",
        MethodKind::DecliningBalance => "定率法",
        MethodKind::LumpSum => "一括償却資産",
        MethodKind::SmallAmount => "少額減価償却資産の特例",
    }
}

fn kind_name(kind: FixedAssetKind) -> &'static str {
    match kind {
        FixedAssetKind::Building => "建物",
        FixedAssetKind::BuildingImprovement => "建物附属設備",
        FixedAssetKind::Structure => "構築物",
        FixedAssetKind::Equipment => "機械装置・車両運搬具・工具器具備品",
        FixedAssetKind::Intangible => "無形固定資産",
    }
}

fn asset_value(asset: &FixedAsset, names: &BTreeMap<AccountTitleId, String>) -> Value {
    let content = asset.content();
    let account_title_id = AccountTitleId::Asset(content.account_title_id.clone());
    json!({
        "id": asset.id().as_str(),
        "name": content.name.as_str(),
        "assetKind": content.kind_and_method.kind().spelling(),
        "accountTitleId": account_title_id.to_string(),
        "accountTitleName": names.get(&account_title_id),
        "acquiredOn": content.acquired_on.to_string(),
        "inServiceOn": content.in_service_on.to_string(),
        "cost": content.cost.value(),
        "method": content.method().kind().spelling(),
        "usefulLife": content.method().useful_life().map(UsefulLife::years),
        "businessShare": content.business_share.percent(),
        "disposedOn": content.disposed_on.map(|day| day.to_string()),
    })
}

fn depreciation_value(row: &Depreciation) -> Value {
    let asset = row.asset_at_year_end.content();
    let rate = |thousandths: i64| format!("{}.{:03}", thousandths / 1000, thousandths % 1000);
    let (rate, rate_note) = match row.rate {
        RateColumn::Rate(value) => (Some(rate(value.thousandths())), None),
        RateColumn::Revised(value) => (Some(rate(value.thousandths())), Some("改定償却")),
        RateColumn::EqualParts => (None, Some("均等償却")),
        RateColumn::OneThird => (Some("1/3".to_owned()), None),
        RateColumn::Blank => (None, None),
    };
    let mut notes = Vec::new();
    if asset.method() == DepreciationMethod::SmallAmount {
        notes.push("措法28の2".to_owned());
    }
    notes.extend(rate_note.map(str::to_owned));
    if let Some(day) = asset.disposed_on {
        notes.push(format!(
            "{}年{}月{}日処分",
            day.year(),
            day.month(),
            day.day()
        ));
    }
    let method_name = match row.method {
        MethodColumn::OldStraightLine => Some("旧定額法"),
        MethodColumn::OldDecliningBalance => Some("旧定率法"),
        MethodColumn::StraightLine => Some("定額法"),
        MethodColumn::DecliningBalance => Some("定率法"),
        MethodColumn::Blank => None,
    };
    json!({
        "fixedAssetId": row.asset_at_year_end.id().as_str(),
        "name": asset.name.as_str(),
        "acquiredIn": asset.acquired_on.format("%Y-%m").to_string(),
        "cost": asset.cost.value(),
        "guaranteeAmount": row.guarantee_amount,
        "base": row.depreciation_base,
        "method": asset.method().kind().spelling(),
        "methodName": method_name,
        "usefulLife": asset.method().useful_life().map(UsefulLife::years),
        "rate": rate,
        "months": row.months_in_service,
        "depreciation": row.amount,
        "businessShare": asset.business_share.percent(),
        "businessAmount": row.business_amount,
        "householdAmount": row.household_amount(),
        "closingBookValue": row.closing_book_value,
        "note": notes.join("、"),
    })
}

fn refusal(tool: &str, error: WriteFixedAssetError) -> Result<CallToolResult, ErrorData> {
    use WriteFixedAssetError as E;
    refused(match error {
        E::NotAMember(error) => return not_a_member(error),
        E::Conflict(_) => return conflict(),
        E::Storage(error) => return write_failure(tool, error),
        E::NotFound(error) => format!("固定資産「{}」はありません。", error.id.as_str()),
        E::Invalid(error) => invalid(error),
        E::AccountTitleNotFound(error) => format!("勘定科目「{}」はありません。", error.id),
        E::AccountTitleNotDepreciated(error) => format!(
            "勘定科目「{}」は減価償却資産の勘定科目ではありません。決算書の行が depreciation の資産の勘定科目を指定してください。",
            error.id
        ),
        E::SmallAmountCapExceeded(error) => format!(
            "{}年に事業供用した少額減価償却資産の取得価額の合計（{}円）が、その年の上限（{}円）を超えます。",
            error.year.year(),
            error.total,
            error.cap
        ),
        E::FiscalYearClosed(error) => format!(
            "{}年の会計年度は締められているため、その年の減価償却が変わる登録・訂正・削除はできません。先にその年度を再開してください。",
            error.id.year()
        ),
        E::DepreciationNotBookable(error) => not_bookable(error),
        E::TooManyChanges(_) => {
            "この変更で減価償却の仕訳が変わる会計年度が多すぎるため、保存できません。".to_owned()
        }
    })
}

pub(super) fn not_bookable(error: DepreciationNotBookableError) -> String {
    let year = error.year.year();
    match error.error {
        DepreciationEntryError::AmountOutOfRange(error) => format!(
            "{year}年の減価償却費（{}円）が大きすぎるため、記帳できません。",
            error.value
        ),
        DepreciationEntryError::Invalid(TransactionContentError::TooManyLines { count }) => {
            format!(
                "{year}年の減価償却の仕訳が{count}行になり、上限の{MAX_LINES}行を超えるため、記帳できません。固定資産の勘定科目をまとめてください。"
            )
        }
        DepreciationEntryError::Invalid(
            TransactionContentError::NoLines | TransactionContentError::Unbalanced { .. },
        ) => format!("{year}年の減価償却の仕訳を作成できません。"),
    }
}

fn invalid(error: FixedAssetError) -> String {
    match error {
        FixedAssetError::InServiceBeforeAcquisition {
            acquired_on,
            in_service_on,
        } => format!(
            "事業供用日（{in_service_on}）は取得日（{acquired_on}）以後の日にしてください。"
        ),
        FixedAssetError::DisposedBeforeInService {
            in_service_on,
            disposed_on,
        } => format!(
            "処分日（{disposed_on}）は事業供用日（{in_service_on}）以後の日にしてください。"
        ),
        FixedAssetError::DecliningBalanceNotAllowed { kind, acquired_on } => format!(
            "{}（取得日: {acquired_on}）は定率法では償却できません。定額法を指定してください。",
            kind_name(kind.into())
        ),
        FixedAssetError::SmallAmountNotInForce {
            acquired_on,
            from,
            until,
        } => format!(
            "{}は{from}から{until}までに取得した資産にだけ使えます（取得日: {acquired_on}）。",
            method_name(MethodKind::SmallAmount)
        ),
        FixedAssetError::CostOutOfRange {
            method,
            cost,
            min,
            below,
        } => format!(
            "{}にできるのは取得価額が{min}円以上{below}円未満の資産です（取得価額: {cost}円）。",
            method_name(method)
        ),
    }
}

#[cfg(test)]
mod tests {
    use application::fakes::InMemoryLedger;
    use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear};

    use crate::testing::{INVALID_PARAMS, TENANT_A, answer, call, error, refusal};

    use super::*;

    fn with_2026() -> InMemoryLedger {
        let ledger = InMemoryLedger::default();
        let year =
            OpenFiscalYear::new(FiscalYearId::new(2026), ConsumptionTaxMethod::Exempt).unwrap();
        ledger.put_fiscal_year(&TenantId::new(TENANT_A).unwrap(), year.into());
        ledger
    }

    fn machine() -> Value {
        json!({
            "tenantId": TENANT_A,
            "name": "車",
            "assetKind": "equipment",
            "accountTitleId": "asset_vehicles",
            "acquiredOn": "2026-09-20",
            "inServiceOn": "2026-10-01",
            "cost": 600_000,
            "method": "straightLine",
            "usefulLife": 4,
            "businessShare": 60,
        })
    }

    #[tokio::test]
    async fn registers_lists_corrects_and_deletes_fixed_assets() {
        let ledger = with_2026();

        let registered = answer(&call(&ledger, "register_fixed_asset", machine()).await);
        let id = registered["id"].as_str().unwrap().to_owned();
        let listed = answer(
            &call(
                &ledger,
                "list_fixed_assets",
                json!({ "tenantId": TENANT_A }),
            )
            .await,
        );
        let mut correction = machine();
        correction["fixedAssetId"] = json!(id);
        correction["disposedOn"] = json!("2026-12-10");
        let corrected = answer(&call(&ledger, "correct_fixed_asset", correction).await);
        let target = json!({ "tenantId": TENANT_A, "fixedAssetId": id });
        let deleted = answer(&call(&ledger, "delete_fixed_asset", target.clone()).await);
        let missing = call(&ledger, "delete_fixed_asset", target).await;

        assert_eq!(
            registered,
            json!({
                "id": id,
                "name": "車",
                "assetKind": "equipment",
                "accountTitleId": "asset_vehicles",
                "accountTitleName": "車両運搬具",
                "acquiredOn": "2026-09-20",
                "inServiceOn": "2026-10-01",
                "cost": 600_000,
                "method": "straightLine",
                "usefulLife": 4,
                "businessShare": 60,
                "disposedOn": null,
            })
        );
        assert_eq!(listed, json!({ "fixedAssets": [registered] }));
        assert_eq!(corrected["disposedOn"], "2026-12-10");
        assert_eq!(deleted, json!({ "id": id, "deleted": true }));
        assert_eq!(refusal(&missing), format!("固定資産「{id}」はありません。"));
    }

    #[tokio::test]
    async fn books_the_depreciation_as_it_registers_and_refuses_to_change_it_by_hand() {
        let ledger = with_2026();
        call(&ledger, "register_fixed_asset", machine()).await;
        let year = json!({ "tenantId": TENANT_A, "year": 2026 });

        let listed = call(
            &ledger,
            "list_transactions",
            json!({ "tenantId": TENANT_A }),
        )
        .await;
        let stored = &answer(&listed)["transactions"][0];
        let booked = answer(&call(&ledger, "book_depreciation", year).await);
        let entry = &booked["entry"];
        let mut deletion = json!({ "tenantId": TENANT_A, "baseRevision": 1 });
        deletion["transactionId"] = stored["id"].clone();
        let deleted = call(&ledger, "delete_transaction", deletion).await;

        let row = json!({
            "fixedAssetId": booked["depreciation"][0]["fixedAssetId"],
            "name": "車",
            "acquiredIn": "2026-09",
            "cost": 600_000,
            "guaranteeAmount": null,
            "base": 600_000,
            "method": "straightLine",
            "methodName": "定額法",
            "usefulLife": 4,
            "rate": "0.250",
            "months": 3,
            "depreciation": 37_500,
            "businessShare": 60,
            "businessAmount": 22_500,
            "householdAmount": 15_000,
            "closingBookValue": 562_500,
            "note": "",
        });
        assert_eq!(booked["depreciation"], json!([row]));
        assert_eq!(entry["date"], "2026-12-31");
        assert_eq!(
            (&stored["system"], &stored["lines"]),
            (&json!(true), &entry["lines"])
        );
        let sides: Vec<_> = entry["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| {
                let (side, value) = match line.get("debit") {
                    Some(debit) => ("debit", debit),
                    None => ("credit", &line["credit"]),
                };
                (
                    side,
                    value["accountTitleName"].clone(),
                    value["amount"].clone(),
                )
            })
            .collect();
        assert_eq!(
            sides,
            [
                ("debit", json!("減価償却費"), json!(22_500)),
                ("debit", json!("事業主貸"), json!(15_000)),
                ("credit", json!("車両運搬具"), json!(37_500)),
            ]
        );
        assert_eq!(
            refusal(&deleted),
            format!(
                "取引「{}」はシステムが自動で作成した取引のため、変更も削除もできません。",
                stored["id"].as_str().unwrap()
            )
        );
    }

    #[tokio::test]
    async fn creates_no_year_while_its_depreciation_names_a_deleted_account_title() {
        let ledger = with_2026();
        let title = json!({
            "tenantId": TENANT_A,
            "name": "測定機器",
            "category": "asset",
            "line": "depreciation",
            "defaultTaxCategory": "taxable10",
        });
        let title = answer(&call(&ledger, "add_account_title", title).await)["id"].clone();
        let mut asset = machine();
        asset["accountTitleId"] = title.clone();
        asset["inServiceOn"] = json!("2027-01-01");
        call(&ledger, "register_fixed_asset", asset).await;
        let deletion = json!({ "tenantId": TENANT_A, "accountTitleId": title });
        answer(&call(&ledger, "delete_account_title", deletion).await);

        let year = json!({
            "tenantId": TENANT_A,
            "year": 2027,
            "consumptionTaxMethod": "exempt",
        });
        let refused = call(&ledger, "create_fiscal_year", year).await;

        assert_eq!(
            refusal(&refused),
            format!(
                "固定資産の勘定科目「{}」が削除されているため、2027年の減価償却を記帳できず、会計年度を作成できません。先に固定資産の勘定科目を変更してください。",
                title.as_str().unwrap()
            )
        );
    }

    #[tokio::test]
    async fn notes_the_special_rule_and_the_disposal_of_a_row() {
        let ledger = with_2026();
        let mut fridge = machine();
        fridge["name"] = json!("冷蔵庫");
        fridge["accountTitleId"] = json!("asset_tools_and_equipment");
        fridge["method"] = json!("smallAmount");
        fridge["cost"] = json!(350_000);
        fridge["businessShare"] = json!(100);
        fridge["disposedOn"] = json!("2026-12-01");
        fridge.as_object_mut().unwrap().remove("usefulLife");
        call(&ledger, "register_fixed_asset", fridge).await;
        let year = json!({ "tenantId": TENANT_A, "year": 2026 });

        let booked = answer(&call(&ledger, "book_depreciation", year).await);

        let row = &booked["depreciation"][0];
        assert_eq!(
            (
                &row["methodName"],
                &row["rate"],
                &row["months"],
                &row["businessAmount"]
            ),
            (&json!(null), &json!(null), &json!(null), &json!(350_000))
        );
        assert_eq!(row["note"], "措法28の2、2026年12月1日処分");
    }

    #[tokio::test]
    async fn names_the_old_method_and_notes_the_equal_parts_of_an_old_asset() {
        let ledger = with_2026();
        let mut warehouse = machine();
        warehouse["name"] = json!("倉庫");
        warehouse["assetKind"] = json!("building");
        warehouse["accountTitleId"] = json!("asset_buildings");
        warehouse["acquiredOn"] = json!("2002-01-10");
        warehouse["inServiceOn"] = json!("2002-01-10");
        warehouse["cost"] = json!(1_000_000);
        warehouse["businessShare"] = json!(100);
        let row = async |useful_life: u64| {
            let mut asset = warehouse.clone();
            asset["usefulLife"] = json!(useful_life);
            let ledger = with_2026();
            let registered = call(&ledger, "register_fixed_asset", asset).await;
            answer(&registered);
            let year = json!({ "tenantId": TENANT_A, "year": 2026 });
            answer(&call(&ledger, "book_depreciation", year).await)["depreciation"][0].clone()
        };

        let at_rate = row(38).await;
        let equal_parts = row(22).await;
        let mut declining = warehouse.clone();
        declining["method"] = json!("decliningBalance");
        declining["usefulLife"] = json!(38);
        let refused = call(&ledger, "register_fixed_asset", declining).await;

        assert_eq!(
            [
                &at_rate["methodName"],
                &at_rate["base"],
                &at_rate["rate"],
                &at_rate["note"]
            ],
            [
                &json!("旧定額法"),
                &json!(900_000),
                &json!("0.027"),
                &json!("")
            ]
        );
        assert_eq!(
            [
                &equal_parts["methodName"],
                &equal_parts["base"],
                &equal_parts["rate"],
                &equal_parts["note"]
            ],
            [
                &json!("旧定額法"),
                &json!(50_000),
                &json!(null),
                &json!("均等償却")
            ]
        );
        assert_eq!(
            refusal(&refused),
            "建物（取得日: 2002-01-10）は定率法では償却できません。定額法を指定してください。"
        );
    }

    #[tokio::test]
    async fn refuses_malformed_fields_and_an_asset_the_rules_do_not_allow() {
        let ledger = with_2026();
        let with = |field: &str, value: Value| {
            let mut asset = machine();
            asset[field] = value;
            asset
        };
        let mut no_life = machine();
        no_life.as_object_mut().unwrap().remove("usefulLife");

        let expense = call(
            &ledger,
            "register_fixed_asset",
            with("accountTitleId", json!("expense_rent")),
        )
        .await;
        let life = call(
            &ledger,
            "register_fixed_asset",
            with("usefulLife", json!(101)),
        )
        .await;
        let kind = call(
            &ledger,
            "register_fixed_asset",
            with("assetKind", json!("land")),
        )
        .await;
        let missing = call(&ledger, "register_fixed_asset", no_life).await;
        let lump_life = call(
            &ledger,
            "register_fixed_asset",
            with("method", json!("lumpSum")),
        )
        .await;
        let mut software = with("assetKind", json!("intangible"));
        software["method"] = json!("decliningBalance");
        let software = call(&ledger, "register_fixed_asset", software).await;
        let cash = call(
            &ledger,
            "register_fixed_asset",
            with("accountTitleId", json!("asset_cash")),
        )
        .await;
        let backwards = call(
            &ledger,
            "register_fixed_asset",
            with("inServiceOn", json!("2026-09-01")),
        )
        .await;
        let mut lump = with("method", json!("lumpSum"));
        lump.as_object_mut().unwrap().remove("usefulLife");
        let lump = call(&ledger, "register_fixed_asset", lump).await;

        assert_eq!(
            error(&expense),
            (
                INVALID_PARAMS,
                "勘定科目「expense_rent」は資産ではありません。固定資産は減価償却資産の勘定科目に計上してください。"
            )
        );
        assert_eq!(
            error(&life),
            (
                INVALID_PARAMS,
                "耐用年数「101」は2以上100以下の整数（年）で指定してください。"
            )
        );
        assert_eq!(error(&kind).0, INVALID_PARAMS);
        assert!(error(&kind).1.starts_with("資産の種類「land」は "));
        assert_eq!(
            error(&software),
            (
                INVALID_PARAMS,
                "無形固定資産は定率法では償却できません。定額法（straightLine）を指定してください。"
            )
        );
        assert_eq!(
            error(&missing),
            (
                INVALID_PARAMS,
                "定額法（straightLine）には耐用年数（usefulLife）を指定してください。"
            )
        );
        assert_eq!(
            error(&lump_life),
            (
                INVALID_PARAMS,
                "一括償却資産（lumpSum）には耐用年数（usefulLife）を指定しません。"
            )
        );
        assert_eq!(
            refusal(&cash),
            "勘定科目「asset_cash」は減価償却資産の勘定科目ではありません。決算書の行が depreciation の資産の勘定科目を指定してください。"
        );
        assert_eq!(
            refusal(&backwards),
            "事業供用日（2026-09-01）は取得日（2026-09-20）以後の日にしてください。"
        );
        assert_eq!(
            refusal(&lump),
            "一括償却資産にできるのは取得価額が100000円以上200000円未満の資産です（取得価額: 600000円）。"
        );
    }

    #[tokio::test]
    async fn refuses_a_write_that_changes_a_closed_year() {
        let ledger = with_2026();
        call(
            &ledger,
            "close_fiscal_year",
            json!({ "tenantId": TENANT_A, "year": 2026 }),
        )
        .await;

        let registered = call(&ledger, "register_fixed_asset", machine()).await;

        assert_eq!(
            refusal(&registered),
            "2026年の会計年度は締められているため、その年の減価償却が変わる登録・訂正・削除はできません。先にその年度を再開してください。"
        );
    }
}
