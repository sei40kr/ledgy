use domain::fixed_asset::{
    Depreciation, DepreciationEntryError, depreciation_entry, depreciation_rows,
};
use domain::ids::{FiscalYearId, TenantId};
use domain::money::MonetaryAmountOutOfRangeError;
use domain::transaction::{SystemTransactionSource, TransactionContent};

use crate::ports::{Books, Ledger};
use crate::principal::Principal;
use crate::record_transaction::{WriteTransactionError, open, open_year};
use crate::system_transaction::set_system_transaction;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookedDepreciation {
    /// The year's 減価償却費の計算.
    pub rows: Vec<Depreciation>,
    /// The content of the year's depreciation entry, or `None` when nothing
    /// depreciates.
    pub entry: Option<TransactionContent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BookDepreciationError {
    /// The year's depreciation is more yen than a side carries.
    AmountOutOfRange(MonetaryAmountOutOfRangeError),
    Write(WriteTransactionError),
}

/// Makes the depreciation entry of open fiscal year `year` match the
/// register, whatever was booked before.
pub async fn book_depreciation<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
) -> Result<BookedDepreciation, BookDepreciationError> {
    use BookDepreciationError as E;
    let books = open(ledger, principal, tenant_id).await.map_err(E::Write)?;
    open_year(&books, year).await.map_err(E::Write)?;
    let register = books
        .fixed_assets()
        .await
        .map_err(|error| E::Write(WriteTransactionError::Storage(error)))?;
    let rows = depreciation_rows(&register.assets, year);
    let entry = depreciation_entry(year, &rows).map_err(|error| match error {
        DepreciationEntryError::AmountOutOfRange(error) => E::AmountOutOfRange(error),
        DepreciationEntryError::Invalid(error) => E::Write(WriteTransactionError::Invalid(error)),
    })?;
    let source = SystemTransactionSource::Depreciation;
    set_system_transaction(&books, year, &source, entry.as_ref())
        .await
        .map_err(E::Write)?;
    Ok(BookedDepreciation { rows, entry })
}

#[cfg(test)]
mod tests {
    use domain::fiscal_year::{ConsumptionTaxMethod, FiscalYearClosedError, OpenFiscalYear};
    use domain::fixed_asset::{BusinessShare, FixedAssetContent};
    use domain::ids::UserId;
    use domain::monthly_summary::{AccountTitleTotals, Month, SideTotals};

    use super::*;
    use crate::change_fiscal_year::FiscalYearNotFoundError;
    use crate::change_fixed_asset::{correct_fixed_asset, delete_fixed_asset};
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, tenant};
    use crate::principal::NotAMemberError;
    use crate::record_transaction::tests::{alice, at, day, id_of, ledger};
    use crate::register_fixed_asset::tests::{fixed_asset_id, machine, register};

    async fn book(
        ledger: &InMemoryLedger,
        year: i32,
    ) -> Result<BookedDepreciation, BookDepreciationError> {
        let year = FiscalYearId::new(year);
        book_depreciation(ledger, &alice(), &tenant(TENANT_A), year).await
    }

    fn december(ledger: &InMemoryLedger) -> AccountTitleTotals {
        ledger.monthly_summary(&tenant(TENANT_A), Month::of(day(2026, 12, 1)))
    }

    fn debit(debit: i64) -> SideTotals {
        SideTotals { debit, credit: 0 }
    }

    fn credit(credit: i64) -> SideTotals {
        SideTotals { debit: 0, credit }
    }

    fn car(business_share: u64) -> FixedAssetContent {
        FixedAssetContent {
            business_share: BusinessShare::new(business_share).unwrap(),
            ..machine(day(2026, 10, 1))
        }
    }

    #[tokio::test]
    async fn books_the_business_part_as_expense_and_the_rest_as_drawings() {
        let ledger = ledger();
        register(&ledger, 1, car(60)).await.unwrap();

        let booked = book(&ledger, 2026).await.unwrap();

        // 600,000 × 0.250 × 3/12 = 37,500, 60% of it business.
        assert_eq!(booked.rows.len(), 1);
        assert_eq!(booked.entry.unwrap().date(), day(2026, 12, 31));
        assert_eq!(
            december(&ledger),
            AccountTitleTotals::from([
                (id_of("減価償却費"), debit(22_500)),
                (id_of("事業主貸"), debit(15_000)),
                (id_of("機械装置"), credit(37_500)),
            ])
        );
    }

    #[tokio::test]
    async fn books_a_year_once_however_often_it_runs() {
        let ledger = ledger();
        register(&ledger, 1, car(60)).await.unwrap();

        let first = book(&ledger, 2026).await;
        let after_first = december(&ledger);
        let again = book(&ledger, 2026).await;

        assert_eq!(again, first);
        assert_eq!(december(&ledger), after_first);
    }

    #[tokio::test]
    async fn follows_the_register_as_assets_are_corrected_and_deleted() {
        let ledger = ledger();
        let (tenant_id, id) = (tenant(TENANT_A), fixed_asset_id(1));
        register(&ledger, 1, car(60)).await.unwrap();
        book(&ledger, 2026).await.unwrap();

        correct_fixed_asset(&ledger, &alice(), &tenant_id, id.clone(), car(100))
            .await
            .unwrap();
        book(&ledger, 2026).await.unwrap();
        let corrected = december(&ledger);
        delete_fixed_asset(&ledger, &alice(), &tenant_id, &id)
            .await
            .unwrap();
        let emptied = book(&ledger, 2026).await.unwrap();

        assert_eq!(
            corrected,
            AccountTitleTotals::from([
                (id_of("減価償却費"), debit(37_500)),
                (id_of("機械装置"), credit(37_500)),
            ])
        );
        assert_eq!(emptied.entry, None);
        assert_eq!(december(&ledger), AccountTitleTotals::new());
    }

    #[tokio::test]
    async fn refuses_a_year_that_is_closed_or_does_not_exist() {
        let ledger = ledger();
        register(&ledger, 1, car(100)).await.unwrap();
        let open =
            OpenFiscalYear::new(FiscalYearId::new(2026), ConsumptionTaxMethod::Exempt).unwrap();
        let closed = open.close(UserId::new("bob").unwrap(), at(0));
        ledger.put_fiscal_year(&tenant(TENANT_A), closed.into());

        let refused = |error| Err(BookDepreciationError::Write(error));
        assert_eq!(
            book(&ledger, 2026).await,
            refused(WriteTransactionError::FiscalYearClosed(
                FiscalYearClosedError {
                    id: FiscalYearId::new(2026)
                }
            ))
        );
        assert_eq!(
            book(&ledger, 2027).await,
            refused(WriteTransactionError::FiscalYearNotFound(
                FiscalYearNotFoundError {
                    id: FiscalYearId::new(2027)
                }
            ))
        );
        assert_eq!(december(&ledger), AccountTitleTotals::new());
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = ledger();
        let (tenant_b, year) = (tenant(TENANT_B), FiscalYearId::new(2026));

        let refused = book_depreciation(&ledger, &alice(), &tenant_b, year).await;

        assert_eq!(
            refused,
            Err(BookDepreciationError::Write(
                WriteTransactionError::NotAMember(NotAMemberError {
                    tenant_id: tenant_b
                })
            ))
        );
        assert!(ledger.opened().is_empty());
    }
}
