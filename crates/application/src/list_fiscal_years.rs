use domain::fiscal_year::FiscalYear;
use domain::ids::TenantId;

use crate::ports::{Books, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListFiscalYearsError {
    NotAMember(NotAMemberError),
    Storage(StorageError),
}

/// Every fiscal year of a tenant, oldest first.
pub async fn list_fiscal_years<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
) -> Result<Vec<FiscalYear>, ListFiscalYearsError> {
    let access = principal
        .require_member(tenant_id)
        .map_err(ListFiscalYearsError::NotAMember)?;
    let books = ledger
        .open(&access)
        .await
        .map_err(ListFiscalYearsError::Storage)?;
    let years = books
        .fiscal_years()
        .await
        .map_err(ListFiscalYearsError::Storage)?;
    let mut years: Vec<_> = years.into_iter().map(|year| year.value).collect();
    years.sort_by_key(FiscalYear::id);
    Ok(years)
}

#[cfg(test)]
mod tests {
    use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear};
    use domain::ids::FiscalYearId;

    use super::*;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};

    fn year(year: i32) -> FiscalYear {
        OpenFiscalYear::new(FiscalYearId::new(year), ConsumptionTaxMethod::Exempt)
            .unwrap()
            .into()
    }

    #[tokio::test]
    async fn lists_the_tenants_years_oldest_first() {
        let ledger = InMemoryLedger::default();
        for id in [2026, 2024, 2025] {
            ledger.put_fiscal_year(&tenant(TENANT_A), year(id));
        }
        ledger.put_fiscal_year(&tenant(TENANT_B), year(2023));

        let years = list_fiscal_years(
            &ledger,
            &member_of(&[TENANT_A, TENANT_B]),
            &tenant(TENANT_A),
        )
        .await
        .unwrap();

        assert_eq!(years, [year(2024), year(2025), year(2026)]);
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();
        ledger.put_fiscal_year(&tenant(TENANT_B), year(2026));

        let result = list_fiscal_years(&ledger, &member_of(&[TENANT_A]), &tenant(TENANT_B)).await;

        assert_eq!(
            result,
            Err(ListFiscalYearsError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
