//! A fiscal year's item: sort key `FY#<ID>` in the tenant's partition, holding
//!
//! - `first_day` and `last_day` (YYYY-MM-DD);
//! - `consumption_tax_method`;
//! - `household_apportionments`, a list of maps of `account_title_id` and
//!   `business_share` (number, in percent), absent when there is none;
//! - `closing_records`, a list of maps of `action`, `by`, and `at` (RFC 3339),
//!   oldest first;
//! - `version` (number).
//!
//! Each month of a year's period is claimed by an item at sort key
//! `FYM#<YYYY-MM>` holding `fiscal_year_id`, put with the year only if absent,
//! so of two overlapping years at most one is created. `FYM#` does not start
//! with [`PREFIX`], so listing the years reads no claim.

use application::ports::StorageError;
use aws_sdk_dynamodb::types::AttributeValue;
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use domain::business_share::BusinessShare;
use domain::fiscal_year::{
    ClosingAction, ClosingRecord, ConsumptionTaxMethod, FiscalYear, OpenFiscalYear, Period,
};
use domain::household_apportionment::HouseholdApportionment;
use domain::ids::{AccountTitleId, FiscalYearId, TenantId, UserId};
use domain::monthly_summary::Month;

use crate::item::{Item, list, malformed, number, s, set_next_version, string, version};

pub(crate) const PREFIX: &str = "FY#";

const MONTH_CLAIM_PREFIX: &str = "FYM#";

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
    let mut item = Item::from([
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
    ]);
    let apportionments: Vec<_> = year
        .household_apportionments()
        .iter()
        .map(|apportionment| {
            let id = AccountTitleId::Expense(apportionment.account_title_id().clone());
            let percent = apportionment.business_share().percent();
            AttributeValue::M(Item::from([
                ("account_title_id".to_owned(), s(id.to_string())),
                (
                    "business_share".to_owned(),
                    AttributeValue::N(percent.to_string()),
                ),
            ]))
        })
        .collect();
    if !apportionments.is_empty() {
        item.insert(
            "household_apportionments".to_owned(),
            AttributeValue::L(apportionments),
        );
    }
    set_next_version(&mut item, year);
    item
}

pub(crate) fn month_claims(tenant_id: &TenantId, year: &OpenFiscalYear) -> Vec<Item> {
    let claim = |month| {
        Item::from([
            ("tenant_id".to_owned(), s(tenant_id.as_str())),
            ("sk".to_owned(), s(month_claim_sk(month))),
            ("fiscal_year_id".to_owned(), s(year.id().as_str())),
        ])
    };
    year.period().months().map(claim).collect()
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
    let mut year = OpenFiscalYear::new(id, period, method);
    if item.contains_key("household_apportionments") {
        for apportionment in list(item, "household_apportionments")? {
            year.household_apportionments_mut()
                .set(household_apportionment(item, apportionment)?)
                .map_err(|_| malformed(item, "too many household apportionments"))?;
        }
    }
    let mut year = FiscalYear::Open(year);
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
    Ok(year.at_version(version(item)?))
}

fn household_apportionment(
    item: &Item,
    stored: &AttributeValue,
) -> Result<HouseholdApportionment, StorageError> {
    let stored = stored
        .as_m()
        .map_err(|_| malformed(item, "a household apportionment is not a map"))?;
    let Ok(AccountTitleId::Expense(id)) = string(stored, "account_title_id")?.parse() else {
        return Err(malformed(
            item,
            "a household apportionment names no expense",
        ));
    };
    let business_share = BusinessShare::new(number(stored, "business_share")?)
        .map_err(|_| malformed(item, "a business share is over 100"))?;
    HouseholdApportionment::restore(id, business_share)
        .map_err(|_| malformed(item, "a household apportionment leaves no household part"))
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
    use domain::account_title::AccountTitle;
    use domain::concurrency::ConcurrencyVersion;

    use super::*;
    use crate::tests::{TENANT_A, expense_u, year, year_id};

    fn at(seconds: i64, nanos: u32) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, nanos).unwrap()
    }

    fn user(id: &str) -> UserId {
        UserId::new(id).unwrap()
    }

    fn open(method: ConsumptionTaxMethod) -> OpenFiscalYear {
        year(2026, method)
    }

    fn books_at(percent: u64) -> HouseholdApportionment {
        let AccountTitle::Expense(books) = expense_u("書籍代") else {
            unreachable!("expense_u is an expense")
        };
        let share = BusinessShare::new(percent).unwrap();
        HouseholdApportionment::new(&books, share).unwrap()
    }

    fn record(action: &str, by: &str, at: &str) -> AttributeValue {
        AttributeValue::M(Item::from([
            ("action".to_owned(), s(action)),
            ("by".to_owned(), s(by)),
            ("at".to_owned(), s(at)),
        ]))
    }

    #[test]
    fn stores_a_year_under_its_tenant_with_its_settings_closing_records_and_next_version() {
        let mut year = open(ConsumptionTaxMethod::General);
        year.household_apportionments_mut()
            .set(books_at(60))
            .unwrap();
        let year = year
            .close(user("u-1"), at(1_798_761_600, 0))
            .reopen(user("u-2"), at(1_798_761_601, 250_000_000))
            .at_version(ConcurrencyVersion::new(2));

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
                    "household_apportionments".to_owned(),
                    AttributeValue::L(vec![AttributeValue::M(Item::from([
                        ("account_title_id".to_owned(), s("expense_u")),
                        (
                            "business_share".to_owned(),
                            AttributeValue::N("60".to_owned())
                        ),
                    ]))])
                ),
                (
                    "closing_records".to_owned(),
                    AttributeValue::L(vec![
                        record("close", "u-1", "2027-01-01T00:00:00Z"),
                        record("reopen", "u-2", "2027-01-01T00:00:01.250Z"),
                    ])
                ),
                ("version".to_owned(), AttributeValue::N("3".to_owned())),
            ])
        );
    }

    #[test]
    fn reads_back_every_year_it_writes() {
        let tenant_id = TenantId::new(TENANT_A).unwrap();
        let mut open = open(ConsumptionTaxMethod::TwoTenthsSpecial);
        open.household_apportionments_mut()
            .set(books_at(0))
            .unwrap();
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
            let year = year.at_version(ConcurrencyVersion::new(2));
            assert_eq!(
                parse(&item(&tenant_id, &year)),
                Ok(year.at_version(ConcurrencyVersion::new(3)))
            );
        }
    }

    #[test]
    fn reads_a_year_stored_without_a_version() {
        let year = FiscalYear::from(open(ConsumptionTaxMethod::Exempt));
        let mut item = item(&TenantId::new(TENANT_A).unwrap(), &year);
        item.remove("version");

        assert_eq!(parse(&item), Ok(year));
    }

    #[test]
    fn refuses_a_malformed_period() {
        let mut item = item(
            &TenantId::new(TENANT_A).unwrap(),
            &open(ConsumptionTaxMethod::Exempt).into(),
        );
        item.insert("last_day".to_owned(), s("2026-12-30"));

        assert_eq!(
            parse(&item),
            Err(StorageError {
                message: "item FY#00000000-0000-4000-8000-000000002026 is malformed: the period is invalid: LastDayMidMonth { last_day: 2026-12-30 }"
                    .to_owned()
            })
        );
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
