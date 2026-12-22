use std::collections::BTreeMap;

use chrono::NaiveDate;

use crate::account_title::{AccountTitle, AssetLine, LiabilityLine};
use crate::ids::{AccountTitleId, EquityAccountTitleId, FiscalYearId, TransactionId};
use crate::money::Balance;
use crate::monthly_summary::{Month, SideTotals};
use crate::transaction::{LiveTransaction, Side};

/// Each account title's balance. An account title with a zero balance is
/// absent.
pub type Balances = BTreeMap<AccountTitleId, Balance>;

/// An account title with its debit and credit totals in each month that has
/// any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountTitleActivity {
    pub account_title: AccountTitle,
    pub monthly_totals: BTreeMap<Month, SideTotals>,
}

impl AccountTitleActivity {
    fn totals(&self, in_year: impl Fn(FiscalYearId) -> bool) -> SideTotals {
        let mut sum = SideTotals::default();
        for (month, totals) in &self.monthly_totals {
            if in_year(month.fiscal_year()) {
                sum.debit += totals.debit;
                sum.credit += totals.credit;
            }
        }
        sum
    }
}

/// The balances `year` opens with, derived from the monthly totals of every
/// earlier year (ADR 0004). Months of `year` and later are ignored.
///
/// A balance sheet account title carries its balance forward. Revenues,
/// expenses, 事業主貸, and 事業主借 start every year at zero: their balances
/// fold into 元入金, the account title `capital` names.
pub fn opening_balances(
    year: FiscalYearId,
    capital: &EquityAccountTitleId,
    activities: &[AccountTitleActivity],
) -> Balances {
    let mut balances = Balances::new();
    let mut folded = Balance::ZERO;
    for activity in activities {
        let SideTotals { debit, credit } = activity.totals(|y| y < year);
        let carried = match &activity.account_title {
            AccountTitle::Asset(asset) => match asset.line() {
                AssetLine::Depreciation | AssetLine::BalanceSheet => true,
                AssetLine::OwnerDrawings => false,
            },
            AccountTitle::Liability(liability) => match liability.line() {
                LiabilityLine::BalanceSheet => true,
                LiabilityLine::OwnerContributions => false,
            },
            AccountTitle::Equity(_) => true,
            AccountTitle::Revenue(_) | AccountTitle::Expense(_) => false,
        };
        if carried {
            let balance = balances.entry(activity.account_title.id()).or_default();
            *balance = balance.after(debit, credit);
        } else {
            folded = folded.after(debit, credit);
        }
    }
    *balances
        .entry(AccountTitleId::Equity(capital.clone()))
        .or_default() += folded;
    balances.retain(|_, balance| *balance != Balance::ZERO);
    balances
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrialBalanceRow {
    pub account_title_id: AccountTitleId,
    pub opening: Balance,
    pub debit: i64,
    pub credit: i64,
    pub closing: Balance,
}

/// The trial balance of `year`: a row for each of `activities`, in that
/// order, with its opening balance, the debit and credit totals of the year's
/// months, and its closing balance. Given the months up to some month only,
/// it is the trial balance as of that month.
pub fn trial_balance(
    year: FiscalYearId,
    capital: &EquityAccountTitleId,
    activities: &[AccountTitleActivity],
) -> Vec<TrialBalanceRow> {
    let opening = opening_balances(year, capital, activities);
    activities
        .iter()
        .map(|activity| {
            let id = activity.account_title.id();
            let opening = opening.get(&id).copied().unwrap_or_default();
            let SideTotals { debit, credit } = activity.totals(|y| y == year);
            TrialBalanceRow {
                account_title_id: id,
                opening,
                debit,
                credit,
                closing: opening.after(debit, credit),
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerEntry {
    pub transaction_id: TransactionId,
    pub date: NaiveDate,
    pub memo: String,
    pub debit: i64,
    pub credit: i64,
    /// The balance after this entry.
    pub balance: Balance,
}

/// The general ledger of one account title: each line of `transactions`
/// booked to it, by date, with the balance running on from `opening`.
/// Transactions on the same date keep the order given.
pub fn general_ledger(
    account_title_id: &AccountTitleId,
    opening: Balance,
    transactions: &[LiveTransaction],
) -> Vec<LedgerEntry> {
    let mut transactions: Vec<_> = transactions.iter().collect();
    transactions.sort_by_key(|t| t.current.content.date());
    let amount_on = |side: Option<&Side>| {
        side.filter(|side| side.account_title_id() == *account_title_id)
            .map_or(0, |side| side.amount().value())
    };
    let mut balance = opening;
    let mut entries = Vec::new();
    for transaction in transactions {
        let content = &transaction.current.content;
        for line in content.lines() {
            let debit = amount_on(line.sides.debit());
            let credit = amount_on(line.sides.credit());
            if debit == 0 && credit == 0 {
                continue;
            }
            balance = balance.after(debit, credit);
            entries.push(LedgerEntry {
                transaction_id: transaction.id.clone(),
                date: content.date(),
                memo: line.memo.clone(),
                debit,
                credit,
                balance,
            });
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::*;
    use crate::transaction::Line;

    fn activity(
        account_title: AccountTitle,
        months: &[(i32, u8, i64, i64)],
    ) -> AccountTitleActivity {
        AccountTitleActivity {
            account_title,
            monthly_totals: months
                .iter()
                .map(|&(year, month, debit, credit)| {
                    (
                        Month::of(date(year, month.into(), 1)),
                        SideTotals { debit, credit },
                    )
                })
                .collect(),
        }
    }

    fn balances(entries: &[(&str, i64)]) -> Balances {
        entries
            .iter()
            .map(|&(name, balance)| (account_title_id(name), Balance::new(balance)))
            .collect()
    }

    fn books() -> Vec<AccountTitleActivity> {
        vec![
            activity(
                cash(),
                &[
                    (2024, 4, 500_000, 0),
                    (2025, 6, 1_000_000, 400_000),
                    (2026, 1, 0, 3_000),
                ],
            ),
            activity(drawings(), &[(2025, 6, 300_000, 0)]),
            activity(payable(), &[(2025, 6, 0, 20_000)]),
            activity(contributions(), &[(2025, 6, 0, 50_000)]),
            activity(capital(), &[(2024, 4, 0, 500_000)]),
            activity(sales(), &[(2025, 6, 0, 1_000_000)]),
            activity(supplies(), &[(2026, 1, 3_000, 0)]),
            activity(rent(), &[(2025, 6, 170_000, 0)]),
        ]
    }

    fn opening(year: i32) -> Balances {
        opening_balances(FiscalYearId::new(year), &capital_id(), &books())
    }

    #[test]
    fn opens_the_first_year_with_nothing() {
        assert_eq!(opening(2024), Balances::new());
    }

    #[test]
    fn carries_the_balance_sheet_forward() {
        assert_eq!(
            opening(2025),
            balances(&[("現金", 500_000), ("元入金", -500_000)])
        );
    }

    #[test]
    fn folds_net_income_and_the_owner_accounts_into_capital() {
        assert_eq!(
            opening(2026),
            balances(&[
                ("現金", 1_100_000),
                ("未払金", -20_000),
                ("元入金", -1_080_000),
            ])
        );
    }

    #[test]
    fn totals_the_year_on_top_of_its_opening_balances() {
        let rows = trial_balance(FiscalYearId::new(2025), &capital_id(), &books());
        let row = |name| {
            rows.iter()
                .find(|row| row.account_title_id == account_title_id(name))
                .cloned()
                .unwrap()
        };
        let expected = |name, opening, debit, credit, closing| TrialBalanceRow {
            account_title_id: account_title_id(name),
            opening: Balance::new(opening),
            debit,
            credit,
            closing: Balance::new(closing),
        };
        assert_eq!(rows.len(), books().len());
        assert_eq!(
            row("現金"),
            expected("現金", 500_000, 1_000_000, 400_000, 1_100_000)
        );
        assert_eq!(row("元入金"), expected("元入金", -500_000, 0, 0, -500_000));
        assert_eq!(
            row("売上高"),
            expected("売上高", 0, 0, 1_000_000, -1_000_000)
        );
        assert_eq!(row("消耗品費"), expected("消耗品費", 0, 0, 0, 0));
        assert_eq!(rows.iter().map(|row| row.closing.value()).sum::<i64>(), 0);
    }

    #[test]
    fn runs_the_balance_of_one_account_title_by_date() {
        let transaction =
            |n, content| LiveTransaction::create(transaction_id(n), content, user("alice"), at(0));
        let cash = cash();
        let late = transaction(
            1,
            content(
                date(2026, 1, 20),
                vec![Line {
                    memo: "コピー用紙".to_owned(),
                    ..journal(&supplies(), &cash, 1_000)
                }],
            ),
        );
        let early = transaction(
            2,
            content(date(2026, 1, 5), vec![journal(&cash, &sales(), 5_000)]),
        );
        let elsewhere = transaction(
            4,
            content(date(2026, 1, 15), vec![journal(&rent(), &payable(), 700)]),
        );

        let entries = general_ledger(&cash.id(), Balance::new(10_000), &[late, early, elsewhere]);

        assert_eq!(
            entries,
            vec![
                LedgerEntry {
                    transaction_id: transaction_id(2),
                    date: date(2026, 1, 5),
                    memo: String::new(),
                    debit: 5_000,
                    credit: 0,
                    balance: Balance::new(15_000),
                },
                LedgerEntry {
                    transaction_id: transaction_id(1),
                    date: date(2026, 1, 20),
                    memo: "コピー用紙".to_owned(),
                    debit: 0,
                    credit: 1_000,
                    balance: Balance::new(14_000),
                },
            ]
        );
    }
}
