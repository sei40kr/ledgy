//! A fiscal year's item: sort key `FY#<year>` in the tenant's partition,
//! holding `consumption_tax_method`, `household_apportionment`, a map of the
//! business share in percent by expense account title ID, absent when empty,
//! `closing_records`, a list of maps of `action`, `by`, and `at` (RFC 3339),
//! oldest first, and `version` (number).

use std::collections::BTreeMap;

use application::ports::{ConcurrencyVersion, StorageError, Versioned};
use aws_sdk_dynamodb::types::AttributeValue;
use chrono::{DateTime, SecondsFormat, Utc};
use domain::business_share::BusinessShare;
use domain::fiscal_year::{
    ClosingAction, ClosingRecord, ConsumptionTaxMethod, FiscalYear, OpenFiscalYear,
};
use domain::household_apportionment::HouseholdApportionment;
use domain::ids::{AccountTitleId, FiscalYearId, TenantId, UserId};

use crate::item::{Item, list, malformed, number, s, set_version, string, version};

pub(crate) const PREFIX: &str = "FY#";

pub(crate) fn sk(id: FiscalYearId) -> String {
    format!("{PREFIX}{}", id.year())
}

pub(crate) fn item(tenant_id: &TenantId, year: &FiscalYear, version: ConcurrencyVersion) -> Item {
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
            "consumption_tax_method".to_owned(),
            s(year.consumption_tax_method().spelling()),
        ),
        ("closing_records".to_owned(), AttributeValue::L(records)),
    ]);
    let business_shares = year.household_apportionment().business_shares();
    if !business_shares.is_empty() {
        let business_shares = business_shares
            .iter()
            .map(|(id, share)| {
                let percent = AttributeValue::N(share.percent().to_string());
                (id.to_string(), percent)
            })
            .collect();
        item.insert(
            "household_apportionment".to_owned(),
            AttributeValue::M(business_shares),
        );
    }
    set_version(&mut item, version);
    item
}

/// Rebuilds a year by replaying its closing records from an open year.
pub(crate) fn parse(item: &Item) -> Result<Versioned<FiscalYear>, StorageError> {
    let id = string(item, "sk")?
        .strip_prefix(PREFIX)
        .and_then(|year| year.parse().ok())
        .map(FiscalYearId::new)
        .ok_or_else(|| malformed(item, "the sort key holds no year"))?;
    let method = ConsumptionTaxMethod::from_spelling(string(item, "consumption_tax_method")?)
        .ok_or_else(|| malformed(item, "unknown consumption tax method"))?;
    let mut year =
        OpenFiscalYear::new(id, method).map_err(|_| malformed(item, "the year is out of range"))?;
    year.set_household_apportionment(household_apportionment(item)?);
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
    Ok(Versioned {
        value: year,
        version: version(item)?,
    })
}

fn household_apportionment(item: &Item) -> Result<HouseholdApportionment, StorageError> {
    let Some(stored) = item.get("household_apportionment") else {
        return Ok(HouseholdApportionment::default());
    };
    let stored = stored
        .as_m()
        .map_err(|_| malformed(item, "the household apportionment is not a map"))?;
    let mut business_shares = BTreeMap::new();
    for id in stored.keys() {
        let Ok(AccountTitleId::Expense(expense_id)) = id.parse() else {
            return Err(malformed(item, &format!("{id} names no expense")));
        };
        let share = BusinessShare::new(number(stored, id)?)
            .map_err(|_| malformed(item, "a business share is over 100"))?;
        business_shares.insert(expense_id, share);
    }
    HouseholdApportionment::new(business_shares)
        .map_err(|error| malformed(item, &format!("{error:?}")))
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

    use super::*;
    use crate::tests::{TENANT_A, expense_u};

    fn at(seconds: i64, nanos: u32) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, nanos).unwrap()
    }

    fn user(id: &str) -> UserId {
        UserId::new(id).unwrap()
    }

    fn open(method: ConsumptionTaxMethod) -> OpenFiscalYear {
        OpenFiscalYear::new(FiscalYearId::new(2026), method).unwrap()
    }

    fn books_at(percent: u64) -> HouseholdApportionment {
        let AccountTitle::Expense(books) = expense_u("書籍代") else {
            unreachable!("expense_u is an expense")
        };
        let share = BusinessShare::new(percent).unwrap();
        HouseholdApportionment::default()
            .with(&books, share)
            .unwrap()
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
        let mut year = open(ConsumptionTaxMethod::General);
        year.set_household_apportionment(books_at(60));
        let year = year
            .close(user("u-1"), at(1_798_761_600, 0))
            .reopen(user("u-2"), at(1_798_761_601, 250_000_000));

        assert_eq!(
            item(
                &TenantId::new(TENANT_A).unwrap(),
                &year.into(),
                ConcurrencyVersion::new(3)
            ),
            Item::from([
                ("tenant_id".to_owned(), s(TENANT_A)),
                ("sk".to_owned(), s("FY#2026")),
                ("consumption_tax_method".to_owned(), s("general")),
                (
                    "household_apportionment".to_owned(),
                    AttributeValue::M(Item::from([(
                        "expense_u".to_owned(),
                        AttributeValue::N("60".to_owned())
                    )]))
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
        open.set_household_apportionment(books_at(0));
        let closed = open.clone().close(user("u-1"), at(1, 123_456_789));
        let reopened = closed.clone().reopen(user("u-1"), at(2, 0));

        for year in [open.into(), closed.into(), FiscalYear::from(reopened)] {
            let version = ConcurrencyVersion::new(3);
            assert_eq!(
                parse(&item(&tenant_id, &year, version)),
                Ok(Versioned {
                    value: year,
                    version
                })
            );
        }
    }

    #[test]
    fn reads_a_year_stored_before_versions_were() {
        let year = FiscalYear::from(open(ConsumptionTaxMethod::Exempt));
        let mut item = item(
            &TenantId::new(TENANT_A).unwrap(),
            &year,
            ConcurrencyVersion::new(1),
        );
        item.remove("version");

        assert_eq!(parse(&item), Ok(Versioned::unversioned(year)));
    }

    #[test]
    fn refuses_a_year_out_of_range() {
        let mut item = item(
            &TenantId::new(TENANT_A).unwrap(),
            &open(ConsumptionTaxMethod::Exempt).into(),
            ConcurrencyVersion::new(1),
        );
        item.insert("sk".to_owned(), s("FY#2101"));

        assert_eq!(
            parse(&item),
            Err(StorageError {
                message: "item FY#2101 is malformed: the year is out of range".to_owned()
            })
        );
    }

    #[test]
    fn refuses_closing_records_that_do_not_alternate() {
        let mut item = item(
            &TenantId::new(TENANT_A).unwrap(),
            &open(ConsumptionTaxMethod::Exempt).into(),
            ConcurrencyVersion::new(1),
        );
        item.insert(
            "closing_records".to_owned(),
            AttributeValue::L(vec![record("reopen", "u-1", "2027-01-01T00:00:00Z")]),
        );

        assert_eq!(
            parse(&item),
            Err(StorageError {
                message: "item FY#2026 is malformed: closings and reopenings do not alternate"
                    .to_owned()
            })
        );
    }
}
