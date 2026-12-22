use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear, Period};
use domain::ids::{FiscalYearId, TenantId};

use crate::ports::{self, Books, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

/// The period overlaps another fiscal year of the tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalYearOverlapsError {
    pub period: Period,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateFiscalYearError {
    NotAMember(NotAMemberError),
    Overlaps(FiscalYearOverlapsError),
    Storage(StorageError),
}

/// Adds a fiscal year over `period` to a tenant's books under `id`, which the
/// server issued, open and with no closing records.
pub async fn create_fiscal_year<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: FiscalYearId,
    period: Period,
    consumption_tax_method: ConsumptionTaxMethod,
) -> Result<OpenFiscalYear, CreateFiscalYearError> {
    let access = principal
        .require_member(tenant_id)
        .map_err(CreateFiscalYearError::NotAMember)?;
    let books = ledger
        .open(&access)
        .await
        .map_err(CreateFiscalYearError::Storage)?;
    let fiscal_year = OpenFiscalYear::new(id, period, consumption_tax_method);
    books
        .create_fiscal_year(&fiscal_year)
        .await
        .map_err(|error| match error {
            ports::CreateFiscalYearError::Overlaps => {
                CreateFiscalYearError::Overlaps(FiscalYearOverlapsError { period })
            }
            ports::CreateFiscalYearError::Storage(error) => CreateFiscalYearError::Storage(error),
        })?;
    Ok(fiscal_year)
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;

    use super::*;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, calendar_year, member_of, tenant, year_id};

    fn stored(ledger: &InMemoryLedger, tenant_id: &str, year: i32) -> Option<OpenFiscalYear> {
        let year = ledger.fiscal_year(&tenant(tenant_id), &year_id(year))?;
        Some(year.into_open().unwrap())
    }

    /// Creates fiscal year [`year_id`]`(id)` over `period`.
    async fn create(
        ledger: &InMemoryLedger,
        principal: &Principal,
        tenant_id: &str,
        id: i32,
        period: Period,
        method: ConsumptionTaxMethod,
    ) -> Result<OpenFiscalYear, CreateFiscalYearError> {
        create_fiscal_year(
            ledger,
            principal,
            &tenant(tenant_id),
            year_id(id),
            period,
            method,
        )
        .await
    }

    /// Compiles only if the usecase's future is `Send` for every ledger, as a
    /// multi-threaded runtime needs.
    fn _is_send<L: Ledger>(ledger: &L, principal: &Principal, tenant_id: &TenantId) -> impl Send {
        create_fiscal_year(
            ledger,
            principal,
            tenant_id,
            year_id(2026),
            calendar_year(2026),
            ConsumptionTaxMethod::Exempt,
        )
    }

    #[tokio::test]
    async fn a_member_adds_an_open_year_to_the_tenants_books() {
        let ledger = InMemoryLedger::default();

        let year = create(
            &ledger,
            &member_of(&[TENANT_A]),
            TENANT_A,
            2026,
            calendar_year(2026),
            ConsumptionTaxMethod::Simplified,
        )
        .await
        .unwrap();

        assert_eq!(year.id(), &year_id(2026));
        assert_eq!(year.period(), calendar_year(2026));
        assert_eq!(
            year.consumption_tax_method(),
            ConsumptionTaxMethod::Simplified
        );
        assert!(year.closing_records().is_empty());
        assert_eq!(stored(&ledger, TENANT_A, 2026), Some(year));
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let result = create(
            &ledger,
            &member_of(&[TENANT_A]),
            TENANT_B,
            2026,
            calendar_year(2026),
            ConsumptionTaxMethod::Exempt,
        )
        .await;

        assert_eq!(
            result,
            Err(CreateFiscalYearError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
        assert_eq!(stored(&ledger, TENANT_B, 2026), None);
    }

    #[tokio::test]
    async fn refuses_a_period_overlapping_another_year_and_accepts_the_next_one() {
        let ledger = InMemoryLedger::default();
        let principal = member_of(&[TENANT_A]);
        let first = create(
            &ledger,
            &principal,
            TENANT_A,
            2026,
            calendar_year(2026),
            ConsumptionTaxMethod::Exempt,
        )
        .await
        .unwrap();
        let day = |year, month, day| NaiveDate::from_ymd_opt(year, month, day).unwrap();
        let straddling = Period::new(day(2026, 12, 1), day(2027, 11, 30)).unwrap();

        let overlapping = create(
            &ledger,
            &principal,
            TENANT_A,
            2027,
            straddling,
            ConsumptionTaxMethod::General,
        )
        .await;
        let next = create(
            &ledger,
            &principal,
            TENANT_A,
            2027,
            calendar_year(2027),
            ConsumptionTaxMethod::General,
        )
        .await;

        assert_eq!(
            overlapping,
            Err(CreateFiscalYearError::Overlaps(FiscalYearOverlapsError {
                period: straddling
            }))
        );
        assert_eq!(stored(&ledger, TENANT_A, 2026), Some(first));
        assert_eq!(next.map(|year| year.period()), Ok(calendar_year(2027)));
    }

    #[tokio::test]
    async fn another_tenants_year_over_the_same_period_does_not_block_creation() {
        let ledger = InMemoryLedger::default();
        let principal = member_of(&[TENANT_A, TENANT_B]);
        create(
            &ledger,
            &principal,
            TENANT_B,
            2025,
            calendar_year(2026),
            ConsumptionTaxMethod::General,
        )
        .await
        .unwrap();

        let year = create(
            &ledger,
            &principal,
            TENANT_A,
            2026,
            calendar_year(2026),
            ConsumptionTaxMethod::Exempt,
        )
        .await
        .unwrap();

        assert_eq!(stored(&ledger, TENANT_A, 2026), Some(year));
        assert_eq!(
            stored(&ledger, TENANT_B, 2025).map(|y| y.consumption_tax_method()),
            Some(ConsumptionTaxMethod::General)
        );
    }
}
