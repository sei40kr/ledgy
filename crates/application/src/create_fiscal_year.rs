use domain::fiscal_year::{ConsumptionTaxMethod, FiscalYearOutOfRangeError, OpenFiscalYear};
use domain::ids::{FiscalYearId, TenantId};

use crate::ports::{Books, CreateError, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

/// The tenant already has a fiscal year with this ID, and the two would cover
/// the same dates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalYearExistsError {
    pub id: FiscalYearId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateFiscalYearError {
    NotAMember(NotAMemberError),
    OutOfRange(FiscalYearOutOfRangeError),
    Exists(FiscalYearExistsError),
    Storage(StorageError),
}

/// Adds fiscal year `year` to a tenant's books, open and with no closing
/// records.
pub async fn create_fiscal_year<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
    consumption_tax_method: ConsumptionTaxMethod,
) -> Result<OpenFiscalYear, CreateFiscalYearError> {
    let access = principal
        .require_member(tenant_id)
        .map_err(CreateFiscalYearError::NotAMember)?;
    let fiscal_year = OpenFiscalYear::new(year, consumption_tax_method)
        .map_err(CreateFiscalYearError::OutOfRange)?;
    let books = ledger
        .open(&access)
        .await
        .map_err(CreateFiscalYearError::Storage)?;
    books
        .create_fiscal_year(&fiscal_year)
        .await
        .map_err(|error| match error {
            CreateError::Exists => {
                CreateFiscalYearError::Exists(FiscalYearExistsError { id: year })
            }
            CreateError::Storage(error) => CreateFiscalYearError::Storage(error),
        })?;
    Ok(fiscal_year)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};

    fn stored(ledger: &InMemoryLedger, tenant_id: &str, year: i32) -> Option<OpenFiscalYear> {
        let year = ledger.fiscal_year(&tenant(tenant_id), FiscalYearId::new(year))?;
        Some(year.into_open().unwrap())
    }

    async fn create(
        ledger: &InMemoryLedger,
        principal: &Principal,
        tenant_id: &str,
        year: i32,
        method: ConsumptionTaxMethod,
    ) -> Result<OpenFiscalYear, CreateFiscalYearError> {
        create_fiscal_year(
            ledger,
            principal,
            &tenant(tenant_id),
            FiscalYearId::new(year),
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
            FiscalYearId::new(2026),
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
            ConsumptionTaxMethod::Simplified,
        )
        .await
        .unwrap();

        assert_eq!(year.id(), FiscalYearId::new(2026));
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
    async fn refuses_a_year_out_of_range_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let result = create(
            &ledger,
            &member_of(&[TENANT_A]),
            TENANT_A,
            2101,
            ConsumptionTaxMethod::Exempt,
        )
        .await;

        assert_eq!(
            result,
            Err(CreateFiscalYearError::OutOfRange(
                FiscalYearOutOfRangeError {
                    id: FiscalYearId::new(2101)
                }
            ))
        );
        assert!(ledger.opened().is_empty());
    }

    #[tokio::test]
    async fn refuses_a_year_the_tenant_already_has_and_keeps_the_stored_one() {
        let ledger = InMemoryLedger::default();
        let principal = member_of(&[TENANT_A]);
        let first = create(
            &ledger,
            &principal,
            TENANT_A,
            2026,
            ConsumptionTaxMethod::Exempt,
        )
        .await
        .unwrap();

        let second = create(
            &ledger,
            &principal,
            TENANT_A,
            2026,
            ConsumptionTaxMethod::General,
        )
        .await;

        assert_eq!(
            second,
            Err(CreateFiscalYearError::Exists(FiscalYearExistsError {
                id: FiscalYearId::new(2026)
            }))
        );
        assert_eq!(stored(&ledger, TENANT_A, 2026), Some(first));
    }

    #[tokio::test]
    async fn another_tenants_year_with_the_same_id_does_not_block_creation() {
        let ledger = InMemoryLedger::default();
        let principal = member_of(&[TENANT_A, TENANT_B]);
        create(
            &ledger,
            &principal,
            TENANT_B,
            2026,
            ConsumptionTaxMethod::General,
        )
        .await
        .unwrap();

        let year = create(
            &ledger,
            &principal,
            TENANT_A,
            2026,
            ConsumptionTaxMethod::Exempt,
        )
        .await
        .unwrap();

        assert_eq!(stored(&ledger, TENANT_A, 2026), Some(year));
        assert_eq!(
            stored(&ledger, TENANT_B, 2026).map(|y| y.consumption_tax_method()),
            Some(ConsumptionTaxMethod::General)
        );
    }
}
