use std::collections::BTreeMap;

use chrono::NaiveDate;

use crate::account_title::{AccountTitle, AssetLine, Category, LiabilityLine};
use crate::fiscal_year::Period;
use crate::ids::{AccountTitleId, EquityAccountTitleId, TransactionId};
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
    fn totals(&self, counted: impl Fn(Month) -> bool) -> SideTotals {
        let mut sum = SideTotals::default();
        for (month, totals) in &self.monthly_totals {
            if counted(*month) {
                sum.debit += totals.debit;
                sum.credit += totals.credit;
            }
        }
        sum
    }
}

/// The balances a year over `period` opens with, derived from the monthly
/// totals of every month before it (ADR 0004). Months of the period and later
/// are ignored.
///
/// A balance sheet account title carries its balance forward. Revenues,
/// expenses, 事業主貸, and 事業主借 start every year at zero: their balances
/// fold into 元入金, the account title `capital` names.
pub fn opening_balances(
    period: Period,
    capital: &EquityAccountTitleId,
    activities: &[AccountTitleActivity],
) -> Balances {
    let mut balances = Balances::new();
    let mut folded = Balance::ZERO;
    for activity in activities {
        let SideTotals { debit, credit } =
            activity.totals(|month| month.first_day() < period.first_day());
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

impl TrialBalanceRow {
    /// Whether the row has neither a balance nor bookings.
    pub fn is_blank(&self) -> bool {
        self.opening == Balance::ZERO
            && self.debit == 0
            && self.credit == 0
            && self.closing == Balance::ZERO
    }
}

/// The trial balance of the year over `period`: a row for each of
/// `activities`, in that order, with its opening balance, the debit and credit
/// totals of the period's months, and its closing balance. Given the months up
/// to some month only, it is the trial balance as of that month.
pub fn trial_balance(
    period: Period,
    capital: &EquityAccountTitleId,
    activities: &[AccountTitleActivity],
) -> Vec<TrialBalanceRow> {
    let opening = opening_balances(period, capital, activities);
    activities
        .iter()
        .map(|activity| {
            let id = activity.account_title.id();
            let opening = opening.get(&id).copied().unwrap_or_default();
            let SideTotals { debit, credit } =
                activity.totals(|month| period.contains_month(month));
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

/// One month of a year: a trial balance row for each account title, opening
/// where the month before closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthlyTrend {
    pub month: Month,
    pub rows: Vec<TrialBalanceRow>,
}

impl MonthlyTrend {
    /// The month's revenue: credits minus debits of its revenue account
    /// titles.
    pub fn revenue(&self) -> i64 {
        self.flow(Category::Revenue)
            .map(|row| row.credit - row.debit)
            .sum()
    }

    /// The month's expenses: debits minus credits of its expense account
    /// titles.
    pub fn expense(&self) -> i64 {
        self.flow(Category::Expense)
            .map(|row| row.debit - row.credit)
            .sum()
    }

    pub fn profit(&self) -> i64 {
        self.revenue() - self.expense()
    }

    fn flow(&self, category: Category) -> impl Iterator<Item = &TrialBalanceRow> {
        self.rows
            .iter()
            .filter(move |row| row.account_title_id.category() == category)
    }
}

/// The trend of the year over `period`: a [`MonthlyTrend`] for each month of
/// the period, oldest first, each with a row for each of `activities`, in that
/// order. The first month opens with the year's [`opening_balances`], so a
/// revenue's or expense's balance runs on from the start of the year.
pub fn monthly_trends(
    period: Period,
    capital: &EquityAccountTitleId,
    activities: &[AccountTitleActivity],
) -> Vec<MonthlyTrend> {
    let opening = opening_balances(period, capital, activities);
    let mut balances: Vec<Balance> = activities
        .iter()
        .map(|activity| {
            let id = activity.account_title.id();
            opening.get(&id).copied().unwrap_or_default()
        })
        .collect();
    period
        .months()
        .map(|month| {
            let rows = activities
                .iter()
                .zip(&mut balances)
                .map(|(activity, balance)| {
                    let SideTotals { debit, credit } = activity
                        .monthly_totals
                        .get(&month)
                        .copied()
                        .unwrap_or_default();
                    let opening = *balance;
                    *balance = opening.after(debit, credit);
                    TrialBalanceRow {
                        account_title_id: activity.account_title.id(),
                        opening,
                        debit,
                        credit,
                        closing: *balance,
                    }
                })
                .collect();
            MonthlyTrend { month, rows }
        })
        .collect()
}

/// The debit and credit totals of `rows`, equal when the books balance.
pub fn totals<'a>(rows: impl IntoIterator<Item = &'a TrialBalanceRow>) -> SideTotals {
    let mut sum = SideTotals::default();
    for row in rows {
        sum.debit += row.debit;
        sum.credit += row.credit;
    }
    sum
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerEntry {
    pub transaction_id: TransactionId,
    pub date: NaiveDate,
    /// The memos of the lines booked to the account title, in line order.
    pub memos: Vec<String>,
    /// The account titles booked against it, in line order: the other sides
    /// of its lines, or, when those have none, every side of the transaction
    /// opposite one booked to it.
    pub counterparts: Vec<AccountTitleId>,
    pub debit: i64,
    pub credit: i64,
    /// The balance after this entry.
    pub balance: Balance,
}

/// The general ledger of one account title: an entry for each of
/// `transactions` booked to it, by date and then ID, with the balance running
/// on from `opening`.
pub fn general_ledger(
    account_title_id: &AccountTitleId,
    opening: Balance,
    transactions: &[LiveTransaction],
) -> Vec<LedgerEntry> {
    let mut transactions: Vec<_> = transactions.iter().collect();
    transactions.sort_by_key(|t| (t.current.content.date(), &t.id));
    let on_it =
        |side: Option<&Side>| side.is_some_and(|s| s.account_title_id() == *account_title_id);
    let yen = |side: Option<&Side>| {
        side.filter(|_| on_it(side))
            .map_or(0, |s| s.amount().value())
    };
    let mut balance = opening;
    let mut entries = Vec::new();
    for transaction in transactions {
        let lines = transaction.current.content.lines();
        let (mut memos, mut debit, mut credit) = (Vec::new(), 0, 0);
        let (mut on_its_lines, mut opposite) = (Vec::new(), Vec::new());
        let debited = lines.iter().any(|line| on_it(line.sides.debit()));
        let credited = lines.iter().any(|line| on_it(line.sides.credit()));
        if !debited && !credited {
            continue;
        }
        for line in lines {
            let (d, c) = (line.sides.debit(), line.sides.credit());
            if on_it(d) || on_it(c) {
                memos.push(line.memo.clone());
                debit += yen(d);
                credit += yen(c);
                on_its_lines.extend(if on_it(d) { c } else { d });
            }
            if debited {
                opposite.extend(c);
            }
            if credited {
                opposite.extend(d);
            }
        }
        let others = |sides: Vec<&Side>| {
            let mut ids: Vec<AccountTitleId> = Vec::new();
            for id in sides.into_iter().map(Side::account_title_id) {
                if id != *account_title_id && !ids.contains(&id) {
                    ids.push(id);
                }
            }
            ids
        };
        let mut counterparts = others(on_its_lines);
        if counterparts.is_empty() {
            counterparts = others(opposite);
        }
        balance = balance.after(debit, credit);
        entries.push(LedgerEntry {
            transaction_id: transaction.id.clone(),
            date: transaction.current.content.date(),
            memos,
            counterparts,
            debit,
            credit,
            balance,
        });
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
        opening_balances(calendar_year(year), &capital_id(), &books())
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
    fn splits_the_months_at_a_period_that_starts_mid_year() {
        let period = Period::new(date(2025, 7, 1), date(2026, 6, 30)).unwrap();

        let rows = trial_balance(period, &capital_id(), &books());

        let cash = rows
            .iter()
            .find(|row| row.account_title_id == account_title_id("現金"))
            .unwrap();
        assert_eq!(
            opening_balances(period, &capital_id(), &books()),
            opening(2026)
        );
        assert_eq!(
            (cash.opening, cash.debit, cash.credit),
            (Balance::new(1_100_000), 0, 3_000)
        );
    }

    #[test]
    fn totals_the_year_on_top_of_its_opening_balances() {
        let rows = trial_balance(calendar_year(2025), &capital_id(), &books());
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
        assert_eq!(
            totals(&rows),
            SideTotals {
                debit: 1_470_000,
                credit: 1_470_000
            }
        );
    }

    #[test]
    fn runs_each_months_balances_on_from_the_years_opening() {
        let trends = monthly_trends(calendar_year(2025), &capital_id(), &books());
        let closings = |name| -> Vec<i64> {
            let id = account_title_id(name);
            trends
                .iter()
                .map(|trend| {
                    let row = trend.rows.iter().find(|row| row.account_title_id == id);
                    row.unwrap().closing.value()
                })
                .collect()
        };
        let june = &trends[5];
        let cash = june
            .rows
            .iter()
            .find(|row| row.account_title_id == account_title_id("現金"));

        assert_eq!(trends.len(), 12);
        assert_eq!((june.month.year(), june.month.month()), (2025, 6));
        assert_eq!(
            closings("現金"),
            [[500_000; 5].as_slice(), &[1_100_000; 7]].concat()
        );
        assert_eq!(
            closings("売上高"),
            [[0; 5].as_slice(), &[-1_000_000; 7]].concat()
        );
        assert_eq!(
            cash.map(|row| (row.opening.value(), row.debit, row.credit)),
            Some((500_000, 1_000_000, 400_000))
        );
        assert_eq!(
            (june.revenue(), june.expense(), june.profit()),
            (1_000_000, 170_000, 830_000)
        );
        assert_eq!(
            (trends[6].revenue(), trends[6].expense(), trends[6].profit()),
            (0, 0, 0)
        );
    }

    #[test]
    fn opens_the_first_month_as_the_year_opens_and_closes_the_last_as_it_closes() {
        for period in [
            calendar_year(2026),
            Period::new(date(2025, 7, 1), date(2026, 6, 30)).unwrap(),
        ] {
            let trends = monthly_trends(period, &capital_id(), &books());
            let year = trial_balance(period, &capital_id(), &books());

            let first = &trends.first().unwrap().rows;
            let last = &trends.last().unwrap().rows;
            let opening: Vec<_> = year.iter().map(|row| row.opening).collect();
            let closing: Vec<_> = year.iter().map(|row| row.closing).collect();
            assert_eq!(
                first.iter().map(|row| row.opening).collect::<Vec<_>>(),
                opening
            );
            assert_eq!(
                last.iter().map(|row| row.closing).collect::<Vec<_>>(),
                closing
            );
            assert_eq!(trends.len(), period.months().count());
        }
    }

    #[test]
    fn runs_the_balance_of_one_account_title_by_date_then_id() {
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
            3,
            content(date(2026, 1, 5), vec![journal(&cash, &sales(), 5_000)]),
        );
        let compound = transaction(
            2,
            content(
                date(2026, 1, 5),
                vec![
                    Line {
                        memo: "釣銭".to_owned(),
                        ..debit(&cash, 1_000)
                    },
                    debit(&cash, 100),
                    credit(&sales(), 1_100),
                ],
            ),
        );
        let elsewhere = transaction(
            4,
            content(date(2026, 1, 15), vec![journal(&rent(), &payable(), 700)]),
        );
        let entry = |n, day, memos: &[&str], counterpart: &AccountTitle, debit, credit, balance| {
            LedgerEntry {
                transaction_id: transaction_id(n),
                date: date(2026, 1, day),
                memos: memos.iter().map(|&memo| memo.to_owned()).collect(),
                counterparts: vec![counterpart.id()],
                debit,
                credit,
                balance: Balance::new(balance),
            }
        };

        let entries = general_ledger(
            &cash.id(),
            Balance::new(10_000),
            &[late, early, compound.clone(), elsewhere],
        );
        let sales_entries = general_ledger(&sales().id(), Balance::ZERO, &[compound]);

        assert_eq!(
            entries,
            [
                entry(2, 5, &["釣銭", ""], &sales(), 1_100, 0, 11_100),
                entry(3, 5, &[""], &sales(), 5_000, 0, 16_100),
                entry(1, 20, &["コピー用紙"], &supplies(), 0, 1_000, 15_100),
            ]
        );
        assert_eq!(sales_entries, [entry(2, 5, &[""], &cash, 0, 1_100, -1_100)]);
    }
}
