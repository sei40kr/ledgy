use domain::blue_return::{self, BlueReturn};
use domain::ids::{FiscalYearId, TenantId};

use crate::ports::Ledger;
use crate::principal::Principal;
use crate::trial_balance::{GetBalancesError, chart_rows};

/// The 青色申告決算書 (一般用) of `year`, from the tenant's monthly summaries.
pub async fn get_blue_return<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
) -> Result<BlueReturn, GetBalancesError> {
    use GetBalancesError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let (rows, _, _) = chart_rows(&books, &year).await?;
    Ok(blue_return::blue_return(&rows))
}

#[cfg(test)]
mod tests {
    use domain::account_title::RevenueLine;
    use domain::blue_return::Columns;

    use super::*;
    use crate::change_fiscal_year::FiscalYearNotFoundError;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, account_title, member_of, tenant, year_id};
    use crate::principal::NotAMemberError;
    use crate::record_transaction::tests::alice;
    use crate::trial_balance::tests::two_years;

    async fn get(ledger: &InMemoryLedger, year: i32) -> BlueReturn {
        get_blue_return(ledger, &alice(), &tenant(TENANT_A), year_id(year))
            .await
            .unwrap()
    }

    fn columns(opening: i64, closing: i64) -> Columns {
        Columns { opening, closing }
    }

    #[tokio::test]
    async fn opens_the_balance_sheet_with_the_balances_derived_from_earlier_years() {
        let ledger = two_years().await;

        let first = get(&ledger, 2025).await;
        let second = get(&ledger, 2026).await;

        let (statement, sheet) = (&second.income_statement, &second.balance_sheet);
        assert_eq!(statement.revenues[0], (RevenueLine::Sales, 5_000));
        assert_eq!(statement.income(), 5_000);
        assert_eq!(first.income_statement.expenses_total(), 3_000);
        assert_eq!(first.income_statement.income(), 7_000);
        assert_eq!(
            sheet.assets,
            [(account_title("現金"), columns(7_000, 12_000))]
        );
        assert_eq!(sheet.capital, columns(7_000, 7_000));
        assert_eq!(sheet.income, columns(0, 5_000));
        assert_eq!(sheet.assets_total(), columns(7_000, 12_000));
        assert_eq!(sheet.liabilities_and_capital_total(), sheet.assets_total());
    }

    #[tokio::test]
    async fn refuses_a_non_member_before_opening_the_ledger_and_a_year_the_tenant_lacks() {
        let (empty, ledger) = (InMemoryLedger::default(), two_years().await);
        let (t1, year) = (tenant(TENANT_A), year_id(2024));

        let outsider = get_blue_return(&empty, &member_of(&[TENANT_B]), &t1, year.clone()).await;
        let missing = get_blue_return(&ledger, &alice(), &t1, year).await;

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
