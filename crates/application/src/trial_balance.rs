use std::collections::BTreeMap;

use domain::account_title::AccountTitle;
use domain::balances::{self, AccountTitleActivity, TrialBalanceRow};
use domain::ids::{AccountTitleId, FiscalYearId};
use domain::monthly_summary::MonthlySummary;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BalanceError {
    /// A monthly summary names an account title missing from the chart.
    UnknownAccountTitle { id: AccountTitleId },
    /// No account title in the chart is equity, so there is no 元入金 to fold
    /// net income into.
    NoCapitalAccountTitle,
}

/// The trial balance of `year` over the chart `account_titles`, in that
/// order, from the tenant's monthly summaries. 元入金 is the first equity
/// account title in the chart.
pub fn trial_balance(
    year: FiscalYearId,
    account_titles: Vec<AccountTitle>,
    summaries: &[MonthlySummary],
) -> Result<Vec<TrialBalanceRow>, BalanceError> {
    let mut activities: Vec<_> = account_titles
        .into_iter()
        .map(|account_title| AccountTitleActivity {
            account_title,
            monthly_totals: BTreeMap::new(),
        })
        .collect();
    for summary in summaries {
        for (id, totals) in &summary.totals {
            let activity = activities
                .iter_mut()
                .find(|activity| activity.account_title.id() == *id)
                .ok_or_else(|| BalanceError::UnknownAccountTitle { id: id.clone() })?;
            let month = activity.monthly_totals.entry(summary.month).or_default();
            month.debit += totals.debit;
            month.credit += totals.credit;
        }
    }
    let capital = activities
        .iter()
        .find_map(|activity| match &activity.account_title {
            AccountTitle::Equity(equity) => Some(equity.id().clone()),
            _ => None,
        })
        .ok_or(BalanceError::NoCapitalAccountTitle)?;
    Ok(balances::trial_balance(year, &capital, &activities))
}

#[cfg(test)]
mod tests {
    use domain::money::Balance;
    use domain::monthly_summary::{Month, SideTotals};

    use super::*;
    use crate::fixtures::{account_title, chart};

    fn id(name: &str) -> AccountTitleId {
        account_title(name).id()
    }

    fn summary(month: &str, entries: &[(&str, i64, i64)]) -> MonthlySummary {
        MonthlySummary {
            month: Month::of(format!("{month}-01").parse().unwrap()),
            totals: entries
                .iter()
                .map(|&(name, debit, credit)| (id(name), SideTotals { debit, credit }))
                .collect(),
        }
    }

    #[test]
    fn totals_each_account_title_of_the_chart_from_the_summaries() {
        let summaries = [
            summary("2025-06", &[("現金", 1_000, 0), ("売上高", 0, 1_000)]),
            summary("2026-01", &[("消耗品費", 300, 0), ("現金", 0, 300)]),
            summary("2026-01", &[("消耗品費", 200, 0), ("現金", 0, 200)]),
        ];
        let rows = trial_balance(FiscalYearId::new(2026), chart(), &summaries).unwrap();
        let row = |name| {
            rows.iter()
                .find(|row| row.account_title_id == id(name))
                .cloned()
                .unwrap()
        };
        let expected = |name, opening, debit, credit, closing| TrialBalanceRow {
            account_title_id: id(name),
            opening: Balance::new(opening),
            debit,
            credit,
            closing: Balance::new(closing),
        };

        assert_eq!(rows.len(), chart().len());
        assert_eq!(row("現金"), expected("現金", 1_000, 0, 500, 500));
        assert_eq!(row("消耗品費"), expected("消耗品費", 0, 500, 0, 500));
        assert_eq!(row("売上高"), expected("売上高", 0, 0, 0, 0));
        assert_eq!(row("元入金"), expected("元入金", -1_000, 0, 0, -1_000));
    }

    #[test]
    fn refuses_a_summary_naming_an_account_title_outside_the_chart() {
        let unknown: AccountTitleId = "expense_謎".parse().unwrap();
        let mut summary = summary("2025-01", &[("現金", 0, 1)]);
        summary.totals.insert(
            unknown.clone(),
            SideTotals {
                debit: 1,
                credit: 0,
            },
        );
        assert_eq!(
            trial_balance(FiscalYearId::new(2025), chart(), &[summary]),
            Err(BalanceError::UnknownAccountTitle { id: unknown })
        );
    }

    #[test]
    fn refuses_a_chart_without_a_capital_account_title() {
        let chart = vec![account_title("現金"), account_title("売上高")];
        let summaries = [summary("2025-01", &[("現金", 100, 0), ("売上高", 0, 100)])];
        assert_eq!(
            trial_balance(FiscalYearId::new(2026), chart, &summaries),
            Err(BalanceError::NoCapitalAccountTitle)
        );
    }
}
