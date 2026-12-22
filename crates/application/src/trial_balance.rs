use std::collections::BTreeMap;

use domain::account_title::AccountTitle;
use domain::balances::{self, AccountTitleActivity, TrialBalanceRow};
use domain::fiscal_year::Period;
use domain::ids::{AccountTitleId, EquityAccountTitleId, FiscalYearId, TenantId};
use domain::monthly_summary::{MonthlySummary, SideTotals};
use domain::standard_account_titles::standard_account_titles;

use crate::change_account_title::AccountTitleNotFoundError;
use crate::change_fiscal_year::FiscalYearNotFoundError;
use crate::ports::{Books, Ledger, OwnItems, StorageError};
use crate::principal::{NotAMemberError, Principal};

/// Why a report over a fiscal year's balances was refused. Only the general
/// ledger refuses with `AccountTitleNotFound`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GetBalancesError {
    NotAMember(NotAMemberError),
    FiscalYearNotFound(FiscalYearNotFoundError),
    AccountTitleNotFound(AccountTitleNotFoundError),
    Storage(StorageError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrialBalance {
    /// Each account title with an opening balance or bookings in the year,
    /// beside its row: the standard ones in chart order, then the tenant's
    /// own, deleted ones included, by category and then name.
    pub rows: Vec<(AccountTitle, TrialBalanceRow)>,
    pub totals: SideTotals,
}

/// The trial balance of `year`, from the tenant's monthly summaries.
pub async fn get_trial_balance<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
) -> Result<TrialBalance, GetBalancesError> {
    let access = principal
        .require_member(tenant_id)
        .map_err(GetBalancesError::NotAMember)?;
    let books = ledger
        .open(&access)
        .await
        .map_err(GetBalancesError::Storage)?;
    let (mut rows, _, _) = chart_rows(&books, &year).await?;
    rows.retain(|(_, row)| !row.is_blank());
    let totals = balances::totals(rows.iter().map(|(_, row)| row));
    Ok(TrialBalance { rows, totals })
}

/// The tenant's whole chart over its monthly summaries, read for one fiscal
/// year.
pub(crate) struct ChartActivities {
    /// The standard account titles in chart order, then the tenant's own,
    /// deleted ones included, by category and then name.
    pub(crate) activities: Vec<AccountTitleActivity>,
    pub(crate) capital: EquityAccountTitleId,
    pub(crate) own: OwnItems,
    pub(crate) period: Period,
}

/// The trial balance rows of fiscal year `year` over the tenant's whole chart,
/// each beside its account title, the tenant's own items, and the year's
/// period. A year the tenant does not have is refused.
pub(crate) async fn chart_rows<B: Books>(
    books: &B,
    year: &FiscalYearId,
) -> Result<(Vec<(AccountTitle, TrialBalanceRow)>, OwnItems, Period), GetBalancesError> {
    let chart = chart_activities(books, year).await?;
    let rows = balances::trial_balance(chart.period, &chart.capital, &chart.activities);
    let account_titles = chart.activities.into_iter().map(|a| a.account_title);
    Ok((account_titles.zip(rows).collect(), chart.own, chart.period))
}

/// The activities of the tenant's whole chart for fiscal year `year`. A year
/// the tenant does not have is refused.
pub(crate) async fn chart_activities<B: Books>(
    books: &B,
    year: &FiscalYearId,
) -> Result<ChartActivities, GetBalancesError> {
    use GetBalancesError as E;
    let period = books
        .fiscal_year(year)
        .await
        .map_err(E::Storage)?
        .ok_or_else(|| E::FiscalYearNotFound(FiscalYearNotFoundError { id: year.clone() }))?
        .period();
    let own = books.own_items().await.map_err(E::Storage)?;
    let summaries = books.monthly_summaries().await.map_err(E::Storage)?;
    let mut own_titles: Vec<_> = own
        .account_titles
        .iter()
        .map(|item| item.value.clone())
        .collect();
    own_titles.sort_by(|a, b| (a.category(), a.name()).cmp(&(b.category(), b.name())));
    let chart = standard_account_titles().into_iter().chain(own_titles);
    let (activities, capital) = activities(chart.collect(), &summaries).map_err(|error| {
        E::Storage(StorageError {
            message: format!("the monthly summaries do not fit the chart: {error:?}"),
        })
    })?;
    Ok(ChartActivities {
        activities,
        capital,
        own,
        period,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BalanceError {
    /// A monthly summary names an account title missing from the chart.
    UnknownAccountTitle { id: AccountTitleId },
    /// No account title in the chart is equity, so there is no 元入金 to fold
    /// net income into.
    NoCapitalAccountTitle,
}

/// Each account title of the chart `account_titles`, in that order, with its
/// monthly totals from the tenant's summaries, and 元入金: the first equity
/// account title in the chart.
pub fn activities(
    account_titles: Vec<AccountTitle>,
    summaries: &[MonthlySummary],
) -> Result<(Vec<AccountTitleActivity>, EquityAccountTitleId), BalanceError> {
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
    Ok((activities, capital))
}

#[cfg(test)]
pub(crate) mod tests {
    use domain::money::Balance;
    use domain::monthly_summary::Month;

    use super::*;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{
        TENANT_A, TENANT_B, account_title, calendar_year, chart, member_of, open_year, tenant,
        year_id,
    };
    use crate::record_transaction::tests::{
        alice, day, id_of, input, journal, ledger, record_as, supplies, transaction_id,
    };

    /// Tenant `TENANT_A`'s books over 2025 and 2026: 10,000 yen of 売上高 and
    /// 3,000 yen of 消耗品費 in cash in 2025, then 5,000 yen of 売上高 in cash
    /// in 2026.
    pub(crate) async fn two_years() -> InMemoryLedger {
        let ledger = ledger();
        ledger.put_fiscal_year(&tenant(TENANT_A), open_year(2025).into());
        let sale =
            |date, amount| input(date, vec![journal(id_of("現金"), id_of("売上高"), amount)]);
        for (n, content) in [
            (1, sale(day(2025, 3, 1), 10_000)),
            (2, supplies(day(2025, 6, 1), 3_000)),
            (3, sale(day(2026, 2, 1), 5_000)),
        ] {
            record_as(&ledger, transaction_id(n), content)
                .await
                .unwrap();
        }
        ledger
    }

    /// Each row of the trial balance of `year` as its account title's name,
    /// opening balance, debit, credit, and closing balance, and the totals.
    async fn figures(
        ledger: &InMemoryLedger,
        year: i32,
    ) -> (Vec<(String, i64, i64, i64, i64)>, SideTotals) {
        let trial_balance = get_trial_balance(ledger, &alice(), &tenant(TENANT_A), year_id(year))
            .await
            .unwrap();
        let rows = trial_balance
            .rows
            .iter()
            .map(|(account_title, row)| {
                (
                    account_title.name().to_owned(),
                    row.opening.value(),
                    row.debit,
                    row.credit,
                    row.closing.value(),
                )
            })
            .collect();
        (rows, trial_balance.totals)
    }

    fn row(
        name: &str,
        opening: i64,
        debit: i64,
        credit: i64,
        closing: i64,
    ) -> (String, i64, i64, i64, i64) {
        (name.to_owned(), opening, debit, credit, closing)
    }

    #[tokio::test]
    async fn carries_the_balance_sheet_forward_and_folds_net_income_into_capital() {
        let ledger = two_years().await;

        let first = figures(&ledger, 2025).await;
        let second = figures(&ledger, 2026).await;

        assert_eq!(
            first,
            (
                vec![
                    row("現金", 0, 10_000, 3_000, 7_000),
                    row("売上高", 0, 0, 10_000, -10_000),
                    row("消耗品費", 0, 3_000, 0, 3_000),
                ],
                SideTotals {
                    debit: 13_000,
                    credit: 13_000
                }
            )
        );
        assert_eq!(
            second,
            (
                vec![
                    row("現金", 7_000, 5_000, 0, 12_000),
                    row("元入金", -7_000, 0, 0, -7_000),
                    row("売上高", 0, 0, 5_000, -5_000),
                ],
                SideTotals {
                    debit: 5_000,
                    credit: 5_000
                }
            )
        );
    }

    #[tokio::test]
    async fn refuses_a_non_member_before_opening_the_ledger_and_a_year_the_tenant_lacks() {
        let (empty, ledger) = (InMemoryLedger::default(), two_years().await);
        let (t1, year) = (tenant(TENANT_A), year_id(2024));

        let outsider = get_trial_balance(&empty, &member_of(&[TENANT_B]), &t1, year.clone()).await;
        let missing = get_trial_balance(&ledger, &alice(), &t1, year).await;

        assert_eq!(
            outsider,
            Err(GetBalancesError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_A)
            }))
        );
        assert!(empty.opened().is_empty());
        assert_eq!(
            missing,
            Err(GetBalancesError::FiscalYearNotFound(
                FiscalYearNotFoundError { id: year_id(2024) }
            ))
        );
    }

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
        let (activities, capital) = activities(chart(), &summaries).unwrap();
        let rows = balances::trial_balance(calendar_year(2026), &capital, &activities);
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
            activities(chart(), &[summary]),
            Err(BalanceError::UnknownAccountTitle { id: unknown })
        );
    }

    #[test]
    fn refuses_a_chart_without_a_capital_account_title() {
        let chart = vec![account_title("現金"), account_title("売上高")];
        let summaries = [summary("2025-01", &[("現金", 100, 0), ("売上高", 0, 100)])];
        assert_eq!(
            activities(chart, &summaries),
            Err(BalanceError::NoCapitalAccountTitle)
        );
    }
}
