use application::fixed_assets::{self, BookedDepreciation, FixedAssetsError, NamedFixedAssets};
use application::names::Names;
use application::ports::{Ledger, StorageError, TenantDirectory};
use chrono::{Datelike, Utc};
use domain::fixed_asset::{
    Depreciation, DepreciationMethod, FixedAsset, FixedAssetError, MethodKind, RateColumn,
    UsefulLife, UsefulLifeMismatchError,
};
use domain::household_apportionment::BusinessShare;
use domain::ids::{AccountTitleId, FixedAssetId};
use domain::money::{MAX_SAFE_YEN, MonetaryAmount, PositiveMonetaryAmount};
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
use super::fiscal_years::{FiscalYearParams, fiscal_year_id};
use super::transactions::{date, transaction, write_refusal};
use super::{
    LedgyServer, TenantParams, answer, conflict, name, new_id, not_a_member, principal,
    read_failure, refused, tenant_id, write_failure,
};

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct AssetFields {
    /// The asset's name, as the 減価償却費の計算 prints it.
    name: String,
    /// The asset account title it is booked on, by the ID list_account_titles returns: one whose
    /// line is depreciation, such as asset_tools_and_equipment (工具器具備品).
    account_title_id: String,
    /// The day it was acquired, YYYY-MM-DD.
    acquired_on: String,
    /// The day it entered business use (事業供用日), YYYY-MM-DD, on or after acquiredOn.
    in_service_on: String,
    /// 取得価額, in yen.
    cost: i64,
    /// straightLine (定額法, acquired from 2007-04-01), decliningBalance (200%定率法, acquired
    /// from 2012-04-01), lumpSum (一括償却資産, 100,000 to under 200,000 yen), or smallAmount
    /// (少額減価償却資産の特例 措法28の2, 100,000 to under 300,000 yen, or under 400,000 yen if
    /// acquired from 2026-04-01 to 2029-03-31).
    #[schemars(extend("enum" = MethodKind::SPELLINGS))]
    method: String,
    /// 法定耐用年数, 2 to 50 years: required for straightLine and decliningBalance, omitted for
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
        description = "Register a fixed asset (固定資産) in the tenant's register, from which book_depreciation and get_blue_return compute its depreciation. The server issues its ID. Book its acquisition with record_transaction as usual, debiting its account title. Refused if it would change the depreciation of a closed fiscal year, or if the smallAmount assets entering service in one year would cost more than 3,000,000 yen (prorated by month in a year whose fiscal years cover less of it)."
    )]
    async fn register_fixed_asset(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<RegisterParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = FixedAssetId::new(new_id()).expect("a UUID v4 is canonical");
        let asset = match asset(id, params.asset)? {
            Ok(asset) => asset,
            Err(refusal) => return refused(refusal),
        };
        let result =
            fixed_assets::register_fixed_asset(&*self.ledger, &principal, &tenant_id, asset).await;
        written("register_fixed_asset", result)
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
        match fixed_assets::list_fixed_assets(&*self.ledger, &principal, &tenant_id).await {
            Ok(named) => answer(json!({ "fixedAssets": assets(&named) })),
            Err(error) => refusal("list_fixed_assets", error, read_failure),
        }
    }

    #[tool(
        description = "Correct a fixed asset by giving every field again, or record its disposal (sale, scrapping, or turning to household use) with disposedOn: depreciation in that year runs to the month of disposal. Book the sale or the loss of the remaining book value with record_transaction. Refused if it would change what a closed fiscal year's 減価償却費の計算 shows, name included; reopen that year first. Run book_depreciation again for each open year it changes."
    )]
    async fn correct_fixed_asset(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<CorrectParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = fixed_asset_id(params.fixed_asset_id)?;
        let asset = match asset(id, params.asset)? {
            Ok(asset) => asset,
            Err(refusal) => return refused(refusal),
        };
        let result =
            fixed_assets::correct_fixed_asset(&*self.ledger, &principal, &tenant_id, asset).await;
        written("correct_fixed_asset", result)
    }

    #[tool(
        description = "Delete a fixed asset registered by mistake; it stays stored but is never read again. Record a disposal with correct_fixed_asset instead. Refused if a closed fiscal year shows its depreciation."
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
            fixed_assets::delete_fixed_asset(&*self.ledger, &principal, &tenant_id, id).await;
        match result {
            Ok(named) => {
                let id = named.assets[0].id.as_str();
                answer(json!({ "id": id, "deleted": true }))
            }
            Err(error) => refusal("delete_fixed_asset", error, write_failure),
        }
    }

    #[tool(
        description = "Book an open fiscal year's depreciation (減価償却), computed from the fixed asset register, as one entry dated the year's last day. It debits 減価償却費 by the business parts (each asset's depreciation × 事業専用割合, rounded up) and 事業主貸 by the rest, and credits each asset's account title by its whole depreciation, memo the asset's name. Depreciation runs on calendar years: the full-year amount × the months of the year's period in service / 12, a partial month counting whole, every yen fraction rounded up, leaving 1 yen under straightLine and decliningBalance. Run it again after any correction: it revises the entry, deletes it once nothing depreciates, and writes nothing when it already matches. Only this tool writes the entry, whose origin is depreciation. Returns the year's 減価償却費の計算 rows, as get_blue_return does, and the entry, null when there is none."
    )]
    async fn book_depreciation(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<FiscalYearParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let year = fiscal_year_id(params.fiscal_year_id)?;
        let result = fixed_assets::book_depreciation(
            &*self.ledger,
            &principal,
            &tenant_id,
            year,
            Utc::now(),
        )
        .await;
        match result {
            Ok(booked) => answer(booked_value(&booked)),
            Err(error) => write_refusal("book_depreciation", error),
        }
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

/// The asset `fields` describe under `id`, a refusal of its name, or an
/// error for a malformed field.
fn asset(id: FixedAssetId, fields: AssetFields) -> Result<Result<FixedAsset, String>, ErrorData> {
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
    let kind = MethodKind::from_spelling(&fields.method).ok_or_else(|| {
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
    let method = DepreciationMethod::new(kind, useful_life).map_err(|error| {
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
    let business_share = BusinessShare::new(fields.business_share).map_err(|error| {
        invalid(format!(
            "事業専用割合「{}」は0以上100以下の整数（%）で指定してください。",
            error.percent
        ))
    })?;
    let disposed_on = fields.disposed_on.as_deref().map(date).transpose()?;
    let (acquired_on, in_service_on) = (date(&fields.acquired_on)?, date(&fields.in_service_on)?);
    Ok(name(&fields.name).map(|name| FixedAsset {
        id,
        name,
        account_title_id,
        acquired_on,
        in_service_on,
        cost,
        method,
        business_share,
        disposed_on,
    }))
}

fn method_name(kind: MethodKind) -> &'static str {
    match kind {
        MethodKind::StraightLine => "定額法",
        MethodKind::DecliningBalance => "定率法",
        MethodKind::LumpSum => "一括償却資産",
        MethodKind::SmallAmount => "少額減価償却資産の特例",
    }
}

fn written(
    tool: &str,
    result: Result<NamedFixedAssets, FixedAssetsError>,
) -> Result<CallToolResult, ErrorData> {
    match result {
        Ok(named) => answer(assets(&named).swap_remove(0)),
        Err(error) => refusal(tool, error, write_failure),
    }
}

fn assets(named: &NamedFixedAssets) -> Vec<Value> {
    named
        .assets
        .iter()
        .map(|asset| asset_value(asset, &named.names))
        .collect()
}

fn asset_value(asset: &FixedAsset, names: &Names) -> Value {
    let account_title_id = AccountTitleId::Asset(asset.account_title_id.clone());
    json!({
        "id": asset.id.as_str(),
        "name": asset.name.as_str(),
        "accountTitleId": account_title_id.to_string(),
        "accountTitleName": names.account_titles.get(&account_title_id),
        "acquiredOn": asset.acquired_on.to_string(),
        "inServiceOn": asset.in_service_on.to_string(),
        "cost": asset.cost.value(),
        "method": asset.method.kind().spelling(),
        "usefulLife": asset.method.useful_life().map(UsefulLife::years),
        "businessShare": asset.business_share.percent(),
        "disposedOn": asset.disposed_on.map(|day| day.to_string()),
    })
}

/// A row of the 減価償却費の計算, each field named after its column.
pub(super) fn depreciation_value(row: &Depreciation) -> Value {
    let asset = &row.asset;
    let rate = |thousandths: i64| format!("{}.{:03}", thousandths / 1000, thousandths % 1000);
    let (rate, revised) = match row.rate {
        RateColumn::Rate(rate_) => (Some(rate(rate_)), false),
        RateColumn::Revised(rate_) => (Some(rate(rate_)), true),
        RateColumn::OneThird => (Some("1/3".to_owned()), false),
        RateColumn::Blank => (None, false),
    };
    let mut notes = Vec::new();
    if asset.method == DepreciationMethod::SmallAmount {
        notes.push("措法28の2".to_owned());
    }
    if revised {
        notes.push("改定償却".to_owned());
    }
    if let Some(day) = asset.disposed_on {
        notes.push(format!(
            "{}年{}月{}日処分",
            day.year(),
            day.month(),
            day.day()
        ));
    }
    let method = asset.method.kind();
    let method_name = asset.method.useful_life().map(|_| method_name(method));
    json!({
        "fixedAssetId": asset.id.as_str(),
        "name": asset.name.as_str(),
        "acquiredIn": asset.acquired_on.format("%Y-%m").to_string(),
        "cost": asset.cost.value(),
        "guaranteeAmount": row.guarantee,
        "base": row.base,
        "method": method.spelling(),
        "methodName": method_name,
        "usefulLife": asset.method.useful_life().map(UsefulLife::years),
        "rate": rate,
        "months": row.months,
        "ordinaryDepreciation": row.amount,
        "specialDepreciation": 0,
        "depreciationTotal": row.amount,
        "businessShare": asset.business_share.percent(),
        "businessAmount": row.business,
        "householdAmount": row.household(),
        "closingBookValue": row.closing,
        "note": notes.join("、"),
    })
}

fn booked_value(booked: &BookedDepreciation) -> Value {
    json!({
        "depreciation": booked.rows.iter().map(depreciation_value).collect::<Vec<_>>(),
        "entry": booked
            .entry
            .as_ref()
            .map(|entry| transaction(entry, &booked.names)),
    })
}

/// The refusal of reading or writing the register.
fn refusal(
    tool: &str,
    error: FixedAssetsError,
    failure: fn(&str, StorageError) -> Result<CallToolResult, ErrorData>,
) -> Result<CallToolResult, ErrorData> {
    use FixedAssetsError as E;
    refused(match error {
        E::NotAMember(error) => return not_a_member(error),
        E::Conflict(_) => return conflict(),
        E::Storage(error) => return failure(tool, error),
        E::NotFound(error) => format!("固定資産「{}」はありません。", error.id.as_str()),
        E::Invalid(error) => invalid(error),
        E::AccountTitleNotFound(error) => format!("勘定科目「{}」はありません。", error.id),
        E::AccountTitleNotDepreciated(error) => format!(
            "勘定科目「{}」は減価償却資産の勘定科目ではありません。決算書の行が depreciation の資産の勘定科目を指定してください。",
            error.id
        ),
        E::SmallAmountCapExceeded(error) => format!(
            "{}年に事業供用した少額減価償却資産の取得価額の合計（{}円）が、その年の上限（{}円）を超えます。",
            error.year, error.total, error.cap
        ),
        E::FiscalYearClosed(error) => format!(
            "会計年度「{}」は締められているため、その年度の減価償却が変わる登録・訂正・削除はできません。先にその年度を再開してください。",
            error.id.as_str()
        ),
    })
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
        FixedAssetError::MethodNotInForce {
            method,
            acquired_on,
            from,
            until,
        } => match until {
            None => format!(
                "{}は{from}以後に取得した資産にだけ使えます（取得日: {acquired_on}）。",
                method_name(method)
            ),
            Some(until) => format!(
                "{}は{from}から{until}までに取得した資産にだけ使えます（取得日: {acquired_on}）。",
                method_name(method)
            ),
        },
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
    use crate::testing::{
        INVALID_PARAMS, TENANT_A, YEAR_2026, answer, call, error, refusal, with_2026,
    };

    use super::*;

    fn machine() -> Value {
        json!({
            "tenantId": TENANT_A,
            "name": "車",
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
    async fn books_the_years_depreciation_and_refuses_to_change_the_entry_by_hand() {
        let ledger = with_2026();
        call(&ledger, "register_fixed_asset", machine()).await;
        let year = json!({ "tenantId": TENANT_A, "fiscalYearId": YEAR_2026 });

        let booked = answer(&call(&ledger, "book_depreciation", year.clone()).await);
        let entry = &booked["entry"];
        let mut deletion = json!({ "tenantId": TENANT_A, "baseRevision": 1 });
        deletion["transactionId"] = entry["id"].clone();
        let deleted = call(&ledger, "delete_transaction", deletion).await;
        let blue_return = answer(&call(&ledger, "get_blue_return", year).await);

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
            "ordinaryDepreciation": 37_500,
            "specialDepreciation": 0,
            "depreciationTotal": 37_500,
            "businessShare": 60,
            "businessAmount": 22_500,
            "householdAmount": 15_000,
            "closingBookValue": 562_500,
            "note": "",
        });
        assert_eq!(booked["depreciation"], json!([row]));
        assert_eq!(blue_return["depreciation"], json!([row]));
        assert_eq!(
            (&entry["origin"], &entry["date"]),
            (&json!("depreciation"), &json!("2026-12-31"))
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
                    line["memo"].clone(),
                )
            })
            .collect();
        assert_eq!(
            sides,
            [
                ("debit", json!("減価償却費"), json!(22_500), json!("")),
                ("debit", json!("事業主貸"), json!(15_000), json!("")),
                ("credit", json!("車両運搬具"), json!(37_500), json!("車")),
            ]
        );
        assert_eq!(
            refusal(&deleted),
            format!(
                "取引「{}」は減価償却の仕訳のため、変更も削除もできません。固定資産台帳を見直して book_depreciation を実行し直してください。",
                entry["id"].as_str().unwrap()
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
        let year = json!({ "tenantId": TENANT_A, "fiscalYearId": YEAR_2026 });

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
            with("usefulLife", json!(51)),
        )
        .await;
        let missing = call(&ledger, "register_fixed_asset", no_life).await;
        let lump_life = call(
            &ledger,
            "register_fixed_asset",
            with("method", json!("lumpSum")),
        )
        .await;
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
                "耐用年数「51」は2以上50以下の整数（年）で指定してください。"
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
            json!({ "tenantId": TENANT_A, "fiscalYearId": YEAR_2026 }),
        )
        .await;

        let registered = call(&ledger, "register_fixed_asset", machine()).await;

        assert_eq!(
            refusal(&registered),
            format!(
                "会計年度「{YEAR_2026}」は締められているため、その年度の減価償却が変わる登録・訂正・削除はできません。先にその年度を再開してください。"
            )
        );
    }
}
