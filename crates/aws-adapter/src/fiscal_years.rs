//! A fiscal year's item: sort key `FY#<ID>` in the tenant's partition,
//! holding `first_day` and `last_day` (YYYY-MM-DD), `consumption_tax_method`,
//! and `closing_records`, a list of maps of `action`, `by`, and `at`
//! (RFC 3339), oldest first.
//!
//! Closing records only grow, so the number of them and the consumption tax
//! method together tell whether a year changed since it was read. A write
//! based on a read conditions on both.
//!
//! Each month of a year's period is claimed by an item at sort key
//! `FYM#<YYYY-MM>` holding `fiscal_year_id`. Creating a year puts its item and
//! its month claims in one `TransactWriteItems`, each only if absent, so of
//! two overlapping years at most one is created. `FYM#` does not start with
//! [`PREFIX`], so listing the years reads no claim.

use application::ports::StorageError;
use aws_sdk_dynamodb::error::{BuildError, SdkError};
use aws_sdk_dynamodb::operation::transact_write_items::TransactWriteItemsError;
use aws_sdk_dynamodb::types::{AttributeValue, ConditionCheck, Put, TransactWriteItem};
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use domain::fiscal_year::{
    ClosingAction, ClosingRecord, ConsumptionTaxMethod, FiscalYear, OpenFiscalYear, Period,
};
use domain::ids::{FiscalYearId, TenantId, UserId};
use domain::monthly_summary::Month;

use crate::DynamoDbBooks;
use crate::item::{Item, list, malformed, s, string};

pub(crate) const PREFIX: &str = "FY#";

const MONTH_CLAIM_PREFIX: &str = "FYM#";

/// Holds for the stored year exactly when it still is the year that `values`
/// was built from.
pub(crate) const UNCHANGED: &str =
    "size(closing_records) = :count AND consumption_tax_method = :method";

pub(crate) fn sk(id: &FiscalYearId) -> String {
    format!("{PREFIX}{}", id.as_str())
}

fn month_claim_sk(month: Month) -> String {
    format!(
        "{MONTH_CLAIM_PREFIX}{:04}-{:02}",
        month.year(),
        month.month()
    )
}

pub(crate) fn item(tenant_id: &TenantId, year: &FiscalYear) -> Item {
    let records = year
        .closing_records()
        .iter()
        .map(|record| {
            AttributeValue::M(Item::from([
                ("action".to_owned(), s(record.action.spelling())),
                ("by".to_owned(), s(record.by.as_str())),
                (
                    "at".to_owned(),
                    s(record.at.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
                ),
            ]))
        })
        .collect();
    Item::from([
        ("tenant_id".to_owned(), s(tenant_id.as_str())),
        ("sk".to_owned(), s(sk(year.id()))),
        (
            "first_day".to_owned(),
            s(year.period().first_day().to_string()),
        ),
        (
            "last_day".to_owned(),
            s(year.period().last_day().to_string()),
        ),
        (
            "consumption_tax_method".to_owned(),
            s(year.consumption_tax_method().spelling()),
        ),
        ("closing_records".to_owned(), AttributeValue::L(records)),
    ])
}

/// The puts that create `year`: its item and a claim on each month of its
/// period, each only if no item has its sort key. The claims follow the item.
pub(crate) fn creation(
    table_name: &str,
    tenant_id: &TenantId,
    year: &OpenFiscalYear,
) -> Result<Vec<TransactWriteItem>, BuildError> {
    let claims = year.period().months().map(|month| {
        Item::from([
            ("tenant_id".to_owned(), s(tenant_id.as_str())),
            ("sk".to_owned(), s(month_claim_sk(month))),
            ("fiscal_year_id".to_owned(), s(year.id().as_str())),
        ])
    });
    std::iter::once(item(tenant_id, &year.clone().into()))
        .chain(claims)
        .map(|item| {
            let put = Put::builder()
                .table_name(table_name)
                .set_item(Some(item))
                .condition_expression("attribute_not_exists(sk)")
                .build()?;
            Ok(TransactWriteItem::builder().put(put).build())
        })
        .collect()
}

/// Whether [`creation`] was canceled because another year claims one of the
/// months.
pub(crate) fn month_claimed<R>(error: &SdkError<TransactWriteItemsError, R>) -> bool {
    let Some(TransactWriteItemsError::TransactionCanceledException(canceled)) =
        error.as_service_error()
    else {
        return false;
    };
    canceled
        .cancellation_reasons()
        .iter()
        .skip(1)
        .any(|reason| reason.code() == Some("ConditionalCheckFailed"))
}

impl DynamoDbBooks {
    /// A check, in a `TransactWriteItems`, that `year` is still stored as it
    /// was read open.
    pub(crate) fn year_unchanged(
        &self,
        year: &OpenFiscalYear,
    ) -> Result<TransactWriteItem, BuildError> {
        let check = ConditionCheck::builder()
            .table_name(&self.table_name)
            .set_key(Some(self.key(sk(year.id()))))
            .condition_expression(UNCHANGED)
            .set_expression_attribute_values(Some(values(&year.clone().into())))
            .build()?;
        Ok(TransactWriteItem::builder().condition_check(check).build())
    }
}

/// The values [`UNCHANGED`] compares the stored year with.
pub(crate) fn values(year: &FiscalYear) -> Item {
    Item::from([
        (
            ":count".to_owned(),
            AttributeValue::N(year.closing_records().len().to_string()),
        ),
        (
            ":method".to_owned(),
            s(year.consumption_tax_method().spelling()),
        ),
    ])
}

/// Rebuilds a year by replaying its closing records from an open year.
pub(crate) fn parse(item: &Item) -> Result<FiscalYear, StorageError> {
    let id = string(item, "sk")?
        .strip_prefix(PREFIX)
        .and_then(|id| FiscalYearId::new(id).ok())
        .ok_or_else(|| malformed(item, "the sort key holds no fiscal year ID"))?;
    let day = |name| -> Result<NaiveDate, StorageError> {
        string(item, name)?
            .parse()
            .map_err(|_| malformed(item, &format!("{name} is not YYYY-MM-DD")))
    };
    let period = Period::new(day("first_day")?, day("last_day")?)
        .map_err(|error| malformed(item, &format!("the period is invalid: {error:?}")))?;
    let method = ConsumptionTaxMethod::from_spelling(string(item, "consumption_tax_method")?)
        .ok_or_else(|| malformed(item, "unknown consumption tax method"))?;
    let mut year = FiscalYear::Open(OpenFiscalYear::new(id, period, method));
    for record in list(item, "closing_records")? {
        let record = record
            .as_m()
            .map_err(|_| malformed(item, "a closing record is not a map"))
            .and_then(|record| closing_record(item, record))?;
        year = match (year, record.action) {
            (FiscalYear::Open(open), ClosingAction::Close) => {
                open.close(record.by, record.at).into()
            }
            (FiscalYear::Closed(closed), ClosingAction::Reopen) => {
                closed.reopen(record.by, record.at).into()
            }
            _ => {
                return Err(malformed(item, "closings and reopenings do not alternate"));
            }
        };
    }
    Ok(year)
}

fn closing_record(item: &Item, record: &Item) -> Result<ClosingRecord, StorageError> {
    let action = ClosingAction::from_spelling(string(record, "action")?)
        .ok_or_else(|| malformed(item, "unknown closing action"))?;
    let by = UserId::new(string(record, "by")?)
        .map_err(|_| malformed(item, "a closing record names no user"))?;
    let at = DateTime::parse_from_rfc3339(string(record, "at")?)
        .map_err(|_| malformed(item, "a closing record's time is not RFC 3339"))?
        .with_timezone(&Utc);
    Ok(ClosingRecord { action, by, at })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{TENANT_A, year, year_id};

    fn at(seconds: i64, nanos: u32) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, nanos).unwrap()
    }

    fn user(id: &str) -> UserId {
        UserId::new(id).unwrap()
    }

    fn open(method: ConsumptionTaxMethod) -> OpenFiscalYear {
        year(2026, method)
    }

    fn record(action: &str, by: &str, at: &str) -> AttributeValue {
        AttributeValue::M(Item::from([
            ("action".to_owned(), s(action)),
            ("by".to_owned(), s(by)),
            ("at".to_owned(), s(at)),
        ]))
    }

    #[test]
    fn lays_out_a_year_with_its_closing_records_in_its_tenants_partition() {
        let year = open(ConsumptionTaxMethod::General)
            .close(user("u-1"), at(1_798_761_600, 0))
            .reopen(user("u-2"), at(1_798_761_601, 250_000_000));

        assert_eq!(
            item(&TenantId::new(TENANT_A).unwrap(), &year.into()),
            Item::from([
                ("tenant_id".to_owned(), s(TENANT_A)),
                (
                    "sk".to_owned(),
                    s("FY#00000000-0000-4000-8000-000000002026")
                ),
                ("first_day".to_owned(), s("2026-01-01")),
                ("last_day".to_owned(), s("2026-12-31")),
                ("consumption_tax_method".to_owned(), s("general")),
                (
                    "closing_records".to_owned(),
                    AttributeValue::L(vec![
                        record("close", "u-1", "2027-01-01T00:00:00Z"),
                        record("reopen", "u-2", "2027-01-01T00:00:01.250Z"),
                    ])
                ),
            ])
        );
    }

    #[test]
    fn reads_back_every_year_it_writes() {
        let tenant_id = TenantId::new(TENANT_A).unwrap();
        let open = open(ConsumptionTaxMethod::TwoTenthsSpecial);
        let closed = open.clone().close(user("u-1"), at(1, 123_456_789));
        let reopened = closed.clone().reopen(user("u-1"), at(2, 0));
        let day = |year, month, day| NaiveDate::from_ymd_opt(year, month, day).unwrap();
        let period = Period::new(day(2025, 4, 1), day(2026, 3, 31)).unwrap();
        let mid_year = OpenFiscalYear::new(year_id(2025), period, ConsumptionTaxMethod::General);

        for year in [
            open.into(),
            closed.into(),
            reopened.into(),
            FiscalYear::from(mid_year),
        ] {
            assert_eq!(parse(&item(&tenant_id, &year)), Ok(year));
        }
    }

    #[test]
    fn refuses_closing_records_that_do_not_alternate() {
        let mut item = item(
            &TenantId::new(TENANT_A).unwrap(),
            &open(ConsumptionTaxMethod::Exempt).into(),
        );
        item.insert(
            "closing_records".to_owned(),
            AttributeValue::L(vec![record("reopen", "u-1", "2027-01-01T00:00:00Z")]),
        );

        assert_eq!(
            parse(&item),
            Err(StorageError {
                message: "item FY#00000000-0000-4000-8000-000000002026 is malformed: closings and reopenings do not alternate"
                    .to_owned()
            })
        );
    }
}
