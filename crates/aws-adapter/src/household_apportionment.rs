//! A fiscal year's business shares, in one item at sort key `BS#<year>`:
//!
//! - `version` (number), from 1, moved on by every write that changes the
//!   shares or the totals of an expense they apportion.
//! - `business_shares` (map), the percent of each expense account title ID.
//!
//! A write to a transaction that touches an expense of the year acts on the
//! item whether the expense is apportioned or not. If it is not, the write
//! checks that the shares are those it read. If it is, the write puts the
//! next version on the condition that the version is the one it read, and
//! rebooks the year's entry.
//!
//! A write that changes a share also needs the totals it read to still hold,
//! but a transaction of an expense that had no share has moved no version. So
//! it puts conditions on the expense's totals in all twelve monthly summaries.

use std::collections::BTreeMap;

use application::ports::{
    BusinessSharesWrite, HouseholdApportionment, HouseholdApportionmentEffect,
    HouseholdApportionmentWrite, StorageError, WriteError,
};
use aws_sdk_dynamodb::error::BuildError;
use aws_sdk_dynamodb::types::{AttributeValue, ConditionCheck, Put, TransactWriteItem};
use domain::business_share::BusinessShare;
use domain::household_apportionment::BusinessShares;
use domain::ids::{AccountTitleId, FiscalYearId};
use domain::monthly_summary::summary_deltas;
use domain::transaction::{SystemTransactionSource, reference_changes};

use crate::DynamoDbBooks;
use crate::item::{Item, malformed, number};
use crate::transactions::{Action, SystemChange};

const SOURCE: SystemTransactionSource = SystemTransactionSource::HouseholdApportionment;

fn sk(year: FiscalYearId) -> String {
    format!("BS#{}", year.year())
}

fn business_shares(shares: &BusinessShares) -> AttributeValue {
    let percent = |share: BusinessShare| AttributeValue::N(share.percent().to_string());
    let shares = shares
        .iter()
        .map(|(id, share)| (id.to_string(), percent(share)));
    AttributeValue::M(shares.collect())
}

fn parse(item: &Item) -> Result<HouseholdApportionment, StorageError> {
    let stored = item
        .get("business_shares")
        .and_then(|shares| shares.as_m().ok())
        .ok_or_else(|| malformed(item, "no map attribute business_shares"))?;
    let mut shares = BTreeMap::new();
    for id in stored.keys() {
        let Ok(AccountTitleId::Expense(expense)) = id.parse() else {
            return Err(malformed(item, &format!("{id} names no expense")));
        };
        let share = BusinessShare::new(number(stored, id)?)
            .map_err(|_| malformed(item, "a business share is over 100"))?;
        shares.insert(expense, share);
    }
    Ok(HouseholdApportionment {
        version: number(item, "version")?,
        shares: BusinessShares::new(shares)
            .map_err(|_| malformed(item, "too many expenses are apportioned"))?,
    })
}

impl DynamoDbBooks {
    pub(crate) async fn apportionment(
        &self,
        year: FiscalYearId,
    ) -> Result<HouseholdApportionment, StorageError> {
        let item = self.get(sk(year)).await?;
        item.as_ref()
            .map_or(Ok(HouseholdApportionment::default()), parse)
    }

    pub(crate) async fn write_shares(&self, write: &BusinessSharesWrite) -> Result<(), WriteError> {
        let change = self
            .system_change(write.year.id(), &SOURCE, write.entry.as_ref())
            .await
            .map_err(WriteError::Storage)?;
        self.apply(self.shares_actions(write, change.as_ref()))
            .await
    }

    fn shares_actions(
        &self,
        write: &BusinessSharesWrite,
        change: Option<&SystemChange>,
    ) -> Result<Vec<Action>, BuildError> {
        let year = write.year.id();
        let mut actions = vec![self.next_version(year, write.based_on_version, &write.shares)?];
        let (mut references, mut deltas) = (Vec::new(), BTreeMap::new());
        if let Some(change) = change {
            actions.push(self.rebooking(change)?);
            references.push(reference_changes(change.read.as_ref(), change.content));
            deltas = summary_deltas(change.read.as_ref(), change.content);
        }
        let years = std::slice::from_ref(&write.year);
        actions.extend(self.effects(years, &references, &BTreeMap::new())?);
        let expense = &write.expense_totals;
        for (month, read) in &expense.totals {
            let read = (&expense.account_title_id, *read);
            let action = match deltas.get(month) {
                Some(delta) => self.add_to_summary(*month, delta, Some(read))?,
                None => self.check_summary(*month, read)?,
            };
            actions.push((action, Some(WriteError::Conflict)));
        }
        Ok(actions)
    }

    /// The system changes that rebook the entries `writes` change.
    pub(crate) async fn rebookings<'a>(
        &self,
        writes: &'a [HouseholdApportionmentWrite],
    ) -> Result<Vec<SystemChange<'a>>, StorageError> {
        let mut changes = Vec::new();
        for write in writes {
            if let HouseholdApportionmentEffect::Rebooked(entry) = &write.effect {
                changes.extend(
                    self.system_change(write.year, &SOURCE, entry.as_ref())
                        .await?,
                );
            }
        }
        Ok(changes)
    }

    /// The entry changes only along with the version, so one that changed since
    /// it was read is a conflict.
    pub(crate) fn rebooking(&self, change: &SystemChange) -> Result<Action, BuildError> {
        let (put, _) = self.system_put(change)?;
        Ok((put, Some(WriteError::Conflict)))
    }

    pub(crate) fn apportionment_action(
        &self,
        write: &HouseholdApportionmentWrite,
    ) -> Result<Action, BuildError> {
        let HouseholdApportionment { version, shares } = &write.read;
        match write.effect {
            HouseholdApportionmentEffect::Rebooked(_) => {
                self.next_version(write.year, *version, shares)
            }
            HouseholdApportionmentEffect::Unaffected => {
                self.shares_unchanged(write.year, &write.read)
            }
        }
    }

    fn shares_unchanged(
        &self,
        year: FiscalYearId,
        read: &HouseholdApportionment,
    ) -> Result<Action, BuildError> {
        let check = ConditionCheck::builder()
            .table_name(&self.table_name)
            .set_key(Some(self.key(sk(year))));
        let check = match read.version {
            0 => check.condition_expression("attribute_not_exists(sk)"),
            _ => check
                .condition_expression("business_shares = :shares")
                .expression_attribute_values(":shares", business_shares(&read.shares)),
        };
        let check = TransactWriteItem::builder().condition_check(check.build()?);
        Ok((check.build(), Some(WriteError::Conflict)))
    }

    fn next_version(
        &self,
        year: FiscalYearId,
        base: u64,
        shares: &BusinessShares,
    ) -> Result<Action, BuildError> {
        let mut item = self.key(sk(year));
        let next = AttributeValue::N((base + 1).to_string());
        item.insert("version".to_owned(), next);
        item.insert("business_shares".to_owned(), business_shares(shares));
        let put = Put::builder()
            .table_name(&self.table_name)
            .set_item(Some(item));
        let put = match base {
            0 => put.condition_expression("attribute_not_exists(sk)"),
            base => put
                .condition_expression("version = :base")
                .expression_attribute_values(":base", AttributeValue::N(base.to_string())),
        };
        let put = TransactWriteItem::builder().put(put.build()?).build();
        Ok((put, Some(WriteError::Conflict)))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use application::ports::{Books, MonthlyTotalsRead, TransactionWrite};
    use application::record_transaction::side;
    use aws_sdk_dynamodb::operation::get_item::GetItemOutput;
    use aws_smithy_mocks::{Rule, mock};
    use chrono::{DateTime, NaiveDate};
    use domain::account_title::{AccountTitle, TaxCategory};
    use domain::fiscal_year::ConsumptionTaxMethod;
    use domain::household_apportionment::{Apportionment, apportionment_entry};
    use domain::ids::{TransactionId, UserId};
    use domain::money::{Balance, MonetaryAmount, PositiveMonetaryAmount};
    use domain::monthly_summary::{Month, SideTotals};
    use domain::transaction::{Line, LineSides, LiveUserTransaction, TransactionContent};

    use super::*;
    use crate::tests::{
        Transactions, books, canceled, committed, expense_u, key, keys, transact, year,
    };

    fn n(value: i64) -> AttributeValue {
        AttributeValue::N(value.to_string())
    }

    fn shares(percent: u64) -> BusinessShares {
        let AccountTitle::Expense(expense) = expense_u("書籍代") else {
            unreachable!()
        };
        let share = BusinessShare::new(percent).unwrap();
        BusinessShares::default().with(&expense, share).unwrap()
    }

    fn at_version(version: u64) -> HouseholdApportionment {
        HouseholdApportionment {
            version,
            shares: shares(60),
        }
    }

    fn stored_shares() -> AttributeValue {
        AttributeValue::M(Item::from([("expense_u".to_owned(), n(60))]))
    }

    fn id() -> FiscalYearId {
        FiscalYearId::new(2026)
    }

    fn entry(balance: i64) -> Option<TransactionContent> {
        let AccountTitle::Expense(expense) = expense_u("書籍代") else {
            unreachable!()
        };
        let apportionment = Apportionment {
            expense,
            business_share: BusinessShare::new(60).unwrap(),
            balance: Balance::new(balance),
        };
        apportionment_entry(id(), &[apportionment]).unwrap()
    }

    /// The recording of 1,000 yen on expense `expense_u` in December.
    fn recording(
        read: HouseholdApportionment,
        effect: HouseholdApportionmentEffect,
    ) -> TransactionWrite {
        let amount = PositiveMonetaryAmount::new(MonetaryAmount::new(1_000).unwrap()).unwrap();
        let cash = "asset_cash".parse().unwrap();
        let line = Line {
            sides: LineSides::Both {
                debit: side(expense_u("書籍代").id(), amount, TaxCategory::Taxable8).unwrap(),
                credit: side(cash, amount, TaxCategory::OutOfScope).unwrap(),
            },
            memo: String::new(),
        };
        let content = TransactionContent::new(
            NaiveDate::from_ymd_opt(2026, 12, 10).unwrap(),
            vec![line],
            BTreeSet::new(),
            BTreeSet::new(),
            BTreeSet::new(),
        )
        .unwrap();
        TransactionWrite {
            based_on: None,
            years: vec![year(2026, ConsumptionTaxMethod::General)],
            summary_deltas: summary_deltas(None, Some(&content)),
            references: reference_changes(None, Some(&content)),
            household_apportionments: vec![HouseholdApportionmentWrite {
                year: id(),
                read,
                effect,
            }],
            transaction: LiveUserTransaction::create(
                TransactionId::new("00000000-0000-4000-8000-000000000001").unwrap(),
                content,
                UserId::new("u-1").unwrap(),
                DateTime::from_timestamp(0, 0).unwrap(),
            )
            .into(),
        }
    }

    fn get(item: Option<Item>) -> Rule {
        mock!(aws_sdk_dynamodb::Client::get_item)
            .then_output(move || GetItemOutput::builder().set_item(item.clone()).build())
    }

    #[tokio::test]
    async fn reads_the_shares_of_a_year_and_none_when_it_sets_none() {
        let mut stored = key("BS#2026");
        stored.insert("version".to_owned(), n(3));
        stored.insert("business_shares".to_owned(), stored_shares());
        let books = books(&[&get(Some(stored)), &get(None)]).await;

        let read = books.household_apportionment(id()).await;
        let unset = books.household_apportionment(id()).await;

        assert_eq!(read, Ok(at_version(3)));
        assert_eq!(unset, Ok(HouseholdApportionment::default()));
    }

    #[tokio::test]
    async fn records_an_unapportioned_expense_only_while_the_shares_are_those_read() {
        let sent = Transactions::default();
        let refused = ["None", "None", "ConditionalCheckFailed"];
        let refused: &'static [&'static str] = Box::leak(Box::new(refused));
        let books = books(&[
            &transact(&sent).then_output(committed),
            &transact(&sent).then_error(canceled(refused)),
        ])
        .await;
        let write = |read| recording(read, HouseholdApportionmentEffect::Unaffected);

        let never_set = write(HouseholdApportionment::default());
        assert_eq!(books.write_transaction(&never_set).await, Ok(()));
        assert_eq!(
            books.write_transaction(&write(at_version(3))).await,
            Err(WriteError::Conflict)
        );

        let sent = sent.lock().unwrap();
        assert_eq!(keys(&sent[0])[2], "BS#2026");
        let check = sent[0][2].condition_check().unwrap();
        assert_eq!(check.condition_expression(), "attribute_not_exists(sk)");
        let check = sent[1][2].condition_check().unwrap();
        assert_eq!(check.condition_expression(), "business_shares = :shares");
        assert_eq!(
            check.expression_attribute_values().unwrap()[":shares"],
            stored_shares()
        );
    }

    #[tokio::test]
    async fn records_an_apportioned_expense_with_the_entry_in_one_action_per_item() {
        let sent = Transactions::default();
        let books = books(&[&get(None), &transact(&sent).then_output(committed)]).await;
        let rebooked = HouseholdApportionmentEffect::Rebooked(entry(1_000));

        let written = books
            .write_transaction(&recording(at_version(3), rebooked))
            .await;

        assert_eq!(written, Ok(()));
        let sent = sent.lock().unwrap();
        let keys = keys(&sent[0]);
        assert_eq!(keys.iter().collect::<BTreeSet<_>>().len(), keys.len());
        assert_eq!(keys[2], "BS#2026");
        assert!(keys[3].starts_with("TX#"));
        assert_eq!(keys[4..], ["FY#2026", "AT#expense_u", "MS#2026-12"]);
        let version = sent[0][2].put().unwrap();
        assert_eq!(version.condition_expression(), Some("version = :base"));
        assert_eq!(version.item()["version"], n(4));
        assert_eq!(version.item()["business_shares"], stored_shares());
        let references = sent[0][5].update().unwrap();
        assert_eq!(
            references.expression_attribute_values().unwrap()[":delta"],
            n(2)
        );
        let summary = sent[0][6].update().unwrap();
        let names = summary.expression_attribute_names().unwrap();
        let mut booked: Vec<_> = names.values().map(String::as_str).collect();
        booked.sort_unstable();
        assert_eq!(
            booked,
            [
                "credit#asset_cash",
                "credit#expense_u",
                "debit#asset_owner_drawings",
                "debit#expense_u"
            ]
        );
    }

    #[tokio::test]
    async fn sets_a_share_only_while_every_month_of_the_expense_is_as_read() {
        let sent = Transactions::default();
        let mut december_changed = vec!["None"; 15];
        december_changed.push("ConditionalCheckFailed");
        let december_changed: &'static [&'static str] = december_changed.leak();
        let books = books(&[
            &get(None),
            &transact(&sent).then_output(committed),
            &get(None),
            &transact(&sent).then_error(canceled(december_changed)),
        ])
        .await;
        let month = |month| Month::of(NaiveDate::from_ymd_opt(2026, month, 1).unwrap());
        let paid = SideTotals {
            debit: 1_000,
            credit: 0,
        };
        let mut totals: BTreeMap<_, _> = (1..=12)
            .map(|n| (month(n), SideTotals::default()))
            .collect();
        totals.insert(month(12), paid);
        let write = BusinessSharesWrite {
            year: year(2026, ConsumptionTaxMethod::General),
            based_on_version: 0,
            shares: shares(60),
            expense_totals: MonthlyTotalsRead {
                account_title_id: expense_u("書籍代").id(),
                totals,
            },
            entry: entry(1_000),
        };

        assert_eq!(books.write_business_shares(&write).await, Ok(()));
        assert_eq!(
            books.write_business_shares(&write).await,
            Err(WriteError::Conflict)
        );

        let sent = sent.lock().unwrap();
        let keys = keys(&sent[0]);
        assert_eq!(keys[0], "BS#2026");
        assert!(keys[1].starts_with("TX#"));
        assert_eq!(keys[2..4], ["FY#2026", "AT#expense_u"]);
        let months: Vec<_> = (1..=12).map(|n| format!("MS#2026-{n:02}")).collect();
        assert_eq!(keys[4..], months);
        let january = sent[0][4].condition_check().unwrap();
        assert_eq!(
            january.condition_expression(),
            "(attribute_not_exists(#debit) OR #debit = :debit) AND (attribute_not_exists(#credit) OR #credit = :credit)"
        );
        assert_eq!(
            january.expression_attribute_names().unwrap()["#debit"],
            "debit#expense_u"
        );
        let december = sent[0][15].update().unwrap();
        assert_eq!(
            december.condition_expression(),
            Some("#debit = :debit AND (attribute_not_exists(#credit) OR #credit = :credit)")
        );
        assert_eq!(
            december.expression_attribute_values().unwrap()[":debit"],
            n(1_000)
        );
    }
}
