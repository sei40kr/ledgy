use std::collections::BTreeSet;

use domain::balances::{self, MonthlyTrend};
use domain::ids::{FiscalYearId, TenantId};

use crate::names::Names;
use crate::ports::Ledger;
use crate::principal::Principal;
use crate::trial_balance::{GetBalancesError, chart_activities};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthlyTrends {
    /// Each month of the year's period, oldest first, with a row for each
    /// account title with an opening balance or bookings in the year: the
    /// standard ones in chart order, then the tenant's own, deleted ones
    /// included, by category and then name.
    pub months: Vec<MonthlyTrend>,
    pub names: Names,
}

/// The monthly trends of `year`, from the tenant's monthly summaries.
pub async fn get_monthly_trends<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
) -> Result<MonthlyTrends, GetBalancesError> {
    use GetBalancesError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let chart = chart_activities(&books, &year).await?;
    let mut months = balances::monthly_trends(chart.period, &chart.capital, &chart.activities);
    let shown: BTreeSet<_> = months
        .iter()
        .flat_map(|month| &month.rows)
        .filter(|row| !row.is_blank())
        .map(|row| row.account_title_id.clone())
        .collect();
    for month in &mut months {
        month
            .rows
            .retain(|row| shown.contains(&row.account_title_id));
    }
    Ok(MonthlyTrends {
        months,
        names: Names::new(&chart.own),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change_fiscal_year::FiscalYearNotFoundError;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant, year_id};
    use crate::principal::NotAMemberError;
    use crate::record_transaction::tests::alice;
    use crate::trial_balance::tests::two_years;

    type Row = (String, i64, i64, i64);

    /// Each month of `year` as its month, each row's account title name,
    /// debit, credit, and closing balance, and its revenue, expenses, and
    /// profit.
    async fn figures(ledger: &InMemoryLedger, year: i32) -> Vec<((i32, u8), Vec<Row>, [i64; 3])> {
        let trends = get_monthly_trends(ledger, &alice(), &tenant(TENANT_A), year_id(year))
            .await
            .unwrap();
        trends
            .months
            .iter()
            .map(|month| {
                let rows = month
                    .rows
                    .iter()
                    .map(|row| {
                        let name = trends.names.account_titles[&row.account_title_id].clone();
                        (name, row.debit, row.credit, row.closing.value())
                    })
                    .collect();
                let flows = [month.revenue(), month.expense(), month.profit()];
                ((month.month.year(), month.month.month()), rows, flows)
            })
            .collect()
    }

    fn row(name: &str, debit: i64, credit: i64, closing: i64) -> Row {
        (name.to_owned(), debit, credit, closing)
    }

    #[tokio::test]
    async fn runs_the_derived_opening_balances_through_each_month_of_the_year() {
        let ledger = two_years().await;

        let first = figures(&ledger, 2025).await;
        let second = figures(&ledger, 2026).await;

        assert_eq!(first.len(), 12);
        assert_eq!(
            first[5],
            (
                (2025, 6),
                vec![
                    row("現金", 0, 3_000, 7_000),
                    row("売上高", 0, 0, -10_000),
                    row("消耗品費", 3_000, 0, 3_000),
                ],
                [0, 3_000, -3_000]
            )
        );
        assert_eq!(first[2].2, [10_000, 0, 10_000]);
        assert_eq!(
            second[..2],
            [
                (
                    (2026, 1),
                    vec![
                        row("現金", 0, 0, 7_000),
                        row("元入金", 0, 0, -7_000),
                        row("売上高", 0, 0, 0),
                    ],
                    [0, 0, 0]
                ),
                (
                    (2026, 2),
                    vec![
                        row("現金", 5_000, 0, 12_000),
                        row("元入金", 0, 0, -7_000),
                        row("売上高", 0, 5_000, -5_000),
                    ],
                    [5_000, 0, 5_000]
                ),
            ]
        );
        assert_eq!(
            second[11],
            (
                (2026, 12),
                vec![
                    row("現金", 0, 0, 12_000),
                    row("元入金", 0, 0, -7_000),
                    row("売上高", 0, 0, -5_000),
                ],
                [0, 0, 0]
            )
        );
    }

    #[tokio::test]
    async fn refuses_a_non_member_before_opening_the_ledger_and_a_year_the_tenant_lacks() {
        let (empty, ledger) = (InMemoryLedger::default(), two_years().await);
        let (t1, year) = (tenant(TENANT_A), year_id(2024));

        let outsider = get_monthly_trends(&empty, &member_of(&[TENANT_B]), &t1, year.clone()).await;
        let missing = get_monthly_trends(&ledger, &alice(), &t1, year).await;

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
}
