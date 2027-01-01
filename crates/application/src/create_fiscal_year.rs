use domain::fiscal_year::{ConsumptionTaxMethod, FiscalYearOutOfRangeError, OpenFiscalYear};
use domain::fixed_asset::depreciation_rows;
use domain::ids::{FiscalYearId, TenantId};

use crate::book_depreciation::{DepreciationNotBookableError, entry_for};
use crate::change_account_title::AccountTitleNotFoundError;
use crate::ports::{
    Books, ConflictError, FiscalYearCreation, Ledger, StorageError, Versioned, WriteError,
};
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
    DepreciationNotBookable(DepreciationNotBookableError),
    /// A fixed asset that depreciates in the year has a deleted account title.
    AccountTitleNotFound(AccountTitleNotFoundError),
    Conflict(ConflictError),
    Storage(StorageError),
}

/// Adds fiscal year `year` to a tenant's books, open, with no closing records,
/// and with the depreciation of the fixed asset register booked.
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
    let register = books
        .fixed_assets()
        .await
        .map_err(CreateFiscalYearError::Storage)?;
    let rows = depreciation_rows(&register.value, year);
    let creation = FiscalYearCreation {
        register_version: register.version,
        depreciation_entry: entry_for(Versioned::unversioned(fiscal_year.clone()), &rows)
            .map_err(CreateFiscalYearError::DepreciationNotBookable)?,
    };
    match books.create_fiscal_year(&creation).await {
        Ok(()) => Ok(fiscal_year),
        Err(error) => Err(refusal(year, error)),
    }
}

fn refusal(year: FiscalYearId, error: WriteError) -> CreateFiscalYearError {
    match error {
        WriteError::Exists => CreateFiscalYearError::Exists(FiscalYearExistsError { id: year }),
        WriteError::AccountTitleDeleted(id) => {
            CreateFiscalYearError::AccountTitleNotFound(AccountTitleNotFoundError { id })
        }
        WriteError::Storage(error) => CreateFiscalYearError::Storage(error),
        WriteError::Stale
        | WriteError::FiscalYearChanged(_)
        | WriteError::PartnerDeleted(_)
        | WriteError::TagDeleted(_)
        | WriteError::SupportingDocumentDeleted(_)
        | WriteError::TooLarge
        | WriteError::Conflict => CreateFiscalYearError::Conflict(ConflictError),
    }
}

#[cfg(test)]
mod tests {
    use domain::account_title::TaxCategory;
    use domain::fixed_asset::FixedAssetContent;
    use domain::ids::{AccountTitleId, AccountTitleIdSuffix, AssetAccountTitleId};
    use domain::monthly_summary::{AccountTitleTotals, Month, SideTotals};
    use domain::name::Name;

    use super::*;
    use crate::add_account_title::add_account_title;
    use crate::change_account_title::delete_account_title;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::ports::FixedAssetRegisterWrite;
    use crate::record_transaction::tests::{alice, day, id_of, ledger};
    use crate::register_fixed_asset::tests::{machine, register};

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

    fn december(ledger: &InMemoryLedger, year: i32) -> AccountTitleTotals {
        ledger.monthly_summary(&tenant(TENANT_A), Month::of(day(year, 12, 1)))
    }

    async fn create_2027(ledger: &InMemoryLedger) -> Result<OpenFiscalYear, CreateFiscalYearError> {
        let method = ConsumptionTaxMethod::Exempt;
        create(ledger, &alice(), TENANT_A, 2027, method).await
    }

    #[tokio::test]
    async fn books_the_depreciation_of_assets_registered_before_the_year() {
        let ledger = ledger();
        register(&ledger, 1, machine(day(2026, 10, 1)))
            .await
            .unwrap();

        create_2027(&ledger).await.unwrap();

        let side = |debit, credit| SideTotals { debit, credit };
        assert_eq!(
            december(&ledger, 2027),
            AccountTitleTotals::from([
                (id_of("減価償却費"), side(150_000, 0)),
                (id_of("機械装置"), side(0, 150_000)),
            ])
        );
    }

    #[tokio::test]
    async fn refuses_a_register_write_that_did_not_see_the_new_year() {
        let ledger = ledger();
        let access = alice().require_member(&tenant(TENANT_A)).unwrap();
        let books = ledger.open(&access).await.unwrap();
        let read = books.fixed_assets().await.unwrap();
        create_2027(&ledger).await.unwrap();

        let refused = books
            .write_fixed_asset_register(&FixedAssetRegisterWrite {
                register_version: read.version,
                changed_asset: None,
                depreciation_entries: Vec::new(),
            })
            .await;

        assert_eq!(refused, Err(WriteError::Conflict));
    }

    #[tokio::test]
    async fn adds_no_year_while_an_asset_depreciating_in_it_has_a_deleted_account_title() {
        let ledger = ledger();
        let suffix = AccountTitleIdSuffix::new("own").unwrap();
        let own = AssetAccountTitleId::new(suffix);
        let id = AccountTitleId::Asset(own.clone());
        add_account_title(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id.clone(),
            Name::new("測定機器").unwrap(),
            "depreciation",
            Some(TaxCategory::Taxable10),
        )
        .await
        .unwrap();
        let asset = FixedAssetContent {
            account_title_id: own,
            ..machine(day(2027, 1, 1))
        };
        register(&ledger, 1, asset).await.unwrap();
        delete_account_title(&ledger, &alice(), &tenant(TENANT_A), id.clone())
            .await
            .unwrap();

        let refused = create_2027(&ledger).await;

        assert_eq!(
            refused,
            Err(CreateFiscalYearError::AccountTitleNotFound(
                AccountTitleNotFoundError { id }
            ))
        );
        assert_eq!(stored(&ledger, TENANT_A, 2027), None);
    }
}
