//! Monthly summaries: one per tenant and month, holding every account title's
//! debit and credit totals, updated by the same write as the transaction
//! (ADR 0003).

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};

use crate::concurrency::{ConcurrencyVersion, Versioned};
use crate::ids::{AccountTitleId, FiscalYearId};
use crate::transaction::TransactionContent;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Month {
    year: FiscalYearId,
    month: u8,
}

impl Month {
    pub fn of(date: NaiveDate) -> Self {
        Self {
            year: FiscalYearId::of(date),
            month: date.month() as u8,
        }
    }

    pub fn all_of(year: FiscalYearId) -> impl Iterator<Item = Self> {
        (1..=12).map(move |month| Self { year, month })
    }

    pub fn year(self) -> i32 {
        self.year.year()
    }

    /// The month of the year, from 1 to 12.
    pub fn month(self) -> u8 {
        self.month
    }

    pub fn fiscal_year(self) -> FiscalYearId {
        self.year
    }
}

/// An account title's debit and credit totals, in yen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SideTotals {
    pub debit: i64,
    pub credit: i64,
}

/// Each account title's debit and credit totals. An account title with
/// nothing to total is absent.
pub type AccountTitleTotals = BTreeMap<AccountTitleId, SideTotals>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthlySummary {
    pub month: Month,
    pub version: ConcurrencyVersion,
    pub totals: AccountTitleTotals,
}

impl MonthlySummary {
    pub fn empty(month: Month) -> Self {
        Self {
            month,
            version: ConcurrencyVersion::UNVERSIONED,
            totals: AccountTitleTotals::new(),
        }
    }
}

impl Versioned for MonthlySummary {
    fn version(&self) -> ConcurrencyVersion {
        self.version
    }

    fn at_version(self, version: ConcurrencyVersion) -> Self {
        Self { version, ..self }
    }
}

/// What one write to a transaction adds to each month's summary, given its
/// content before the write (`None` for a creation) and after it (`None` for a
/// deletion). A month or an account title the write leaves unchanged is
/// absent, so moving a transaction to another month touches two months and
/// editing only a memo touches none.
pub fn summary_deltas(
    previous: Option<&TransactionContent>,
    next: Option<&TransactionContent>,
) -> BTreeMap<Month, AccountTitleTotals> {
    let mut deltas: BTreeMap<Month, AccountTitleTotals> = BTreeMap::new();
    for (content, sign) in [(previous, -1), (next, 1)] {
        let Some(content) = content else {
            continue;
        };
        let month = deltas.entry(content.month()).or_default();
        for line in content.lines() {
            if let Some(side) = line.sides.debit() {
                let totals = month.entry(side.account_title_id()).or_default();
                totals.debit += sign * side.amount().value();
            }
            if let Some(side) = line.sides.credit() {
                let totals = month.entry(side.account_title_id()).or_default();
                totals.credit += sign * side.amount().value();
            }
        }
    }
    without_zeros(deltas)
}

pub fn merged_deltas(
    writes: impl IntoIterator<Item = BTreeMap<Month, AccountTitleTotals>>,
) -> BTreeMap<Month, AccountTitleTotals> {
    let mut merged: BTreeMap<Month, AccountTitleTotals> = BTreeMap::new();
    for (month, totals) in writes.into_iter().flatten() {
        let month = merged.entry(month).or_default();
        for (id, delta) in totals {
            let totals = month.entry(id).or_default();
            totals.debit += delta.debit;
            totals.credit += delta.credit;
        }
    }
    without_zeros(merged)
}

fn without_zeros(
    mut deltas: BTreeMap<Month, AccountTitleTotals>,
) -> BTreeMap<Month, AccountTitleTotals> {
    for totals in deltas.values_mut() {
        totals.retain(|_, side_totals| *side_totals != SideTotals::default());
    }
    deltas.retain(|_, totals| !totals.is_empty());
    deltas
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::*;
    use crate::transaction::Line;

    fn month(year: i32, month: u8) -> Month {
        Month::of(date(year, month.into(), 1))
    }

    fn totals(entries: &[(&str, i64, i64)]) -> AccountTitleTotals {
        entries
            .iter()
            .map(|&(name, debit, credit)| (account_title_id(name), SideTotals { debit, credit }))
            .collect()
    }

    #[test]
    fn adds_a_created_transaction_to_its_month() {
        let created = content(
            date(2026, 1, 31),
            vec![
                journal(&supplies(), &cash(), 1_000),
                journal(&rent(), &cash(), 500),
            ],
        );
        assert_eq!(
            summary_deltas(None, Some(&created)),
            BTreeMap::from([(
                month(2026, 1),
                totals(&[
                    ("消耗品費", 1_000, 0),
                    ("地代家賃", 500, 0),
                    ("現金", 0, 1_500)
                ])
            )])
        );
    }

    #[test]
    fn moves_the_totals_when_the_date_changes_month() {
        let before = content(
            date(2026, 1, 31),
            vec![journal(&supplies(), &cash(), 1_000)],
        );
        let after = content(date(2026, 2, 1), vec![journal(&supplies(), &cash(), 1_200)]);
        assert_eq!(
            summary_deltas(Some(&before), Some(&after)),
            BTreeMap::from([
                (
                    month(2026, 1),
                    totals(&[("消耗品費", -1_000, 0), ("現金", 0, -1_000)])
                ),
                (
                    month(2026, 2),
                    totals(&[("消耗品費", 1_200, 0), ("現金", 0, 1_200)])
                ),
            ])
        );
    }

    #[test]
    fn keeps_only_what_changed_within_a_month() {
        let before = content(
            date(2026, 3, 1),
            vec![
                journal(&supplies(), &cash(), 1_000),
                journal(&rent(), &cash(), 500),
            ],
        );
        let after = content(
            date(2026, 3, 20),
            vec![
                journal(&supplies(), &cash(), 1_000),
                journal(&rent(), &payable(), 500),
            ],
        );
        assert_eq!(
            summary_deltas(Some(&before), Some(&after)),
            BTreeMap::from([(
                month(2026, 3),
                totals(&[("現金", 0, -500), ("未払金", 0, 500)])
            )])
        );
    }

    #[test]
    fn changes_nothing_when_only_a_memo_changes() {
        let before = content(date(2026, 3, 1), vec![journal(&supplies(), &cash(), 1_000)]);
        let after = content(
            date(2026, 3, 1),
            vec![Line {
                memo: "コピー用紙".to_owned(),
                ..journal(&supplies(), &cash(), 1_000)
            }],
        );
        assert!(summary_deltas(Some(&before), Some(&after)).is_empty());
    }

    #[test]
    fn removes_a_deleted_transaction_from_its_month() {
        let before = content(
            date(2026, 4, 10),
            vec![journal(&supplies(), &cash(), 1_000)],
        );
        assert_eq!(
            summary_deltas(Some(&before), None),
            BTreeMap::from([(
                month(2026, 4),
                totals(&[("消耗品費", -1_000, 0), ("現金", 0, -1_000)])
            )])
        );
    }

    #[test]
    fn adds_up_the_deltas_of_two_writes_to_a_month() {
        let bought = content(
            date(2026, 1, 31),
            vec![journal(&supplies(), &cash(), 1_000)],
        );
        let returned = content(date(2026, 1, 5), vec![journal(&cash(), &supplies(), 300)]);

        assert_eq!(
            merged_deltas([
                summary_deltas(None, Some(&bought)),
                summary_deltas(None, Some(&returned)),
            ]),
            BTreeMap::from([(
                month(2026, 1),
                totals(&[("消耗品費", 1_000, 300), ("現金", 300, 1_000)])
            )])
        );
    }

    #[test]
    fn leaves_out_a_month_whose_deltas_cancel_out() {
        let bought = content(
            date(2026, 1, 31),
            vec![journal(&supplies(), &cash(), 1_000)],
        );

        let merged = merged_deltas([
            summary_deltas(None, Some(&bought)),
            summary_deltas(Some(&bought), None),
        ]);

        assert_eq!(merged, BTreeMap::new());
    }
}
