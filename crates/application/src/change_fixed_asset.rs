use domain::fixed_asset::{FixedAsset, FixedAssetContent};
use domain::ids::{FixedAssetId, TenantId};

use crate::ports::{Books, Ledger};
use crate::principal::Principal;
use crate::register_fixed_asset::{
    WriteFixedAssetError, check_account_title_depreciates, check_small_amount_cap_with, find, open,
    open_changed_years, write,
};

use WriteFixedAssetError as E;

pub async fn correct_fixed_asset<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: FixedAssetId,
    content: FixedAssetContent,
) -> Result<FixedAsset, WriteFixedAssetError> {
    let books = open(ledger, principal, tenant_id).await?;
    let register = books.fixed_assets().await.map_err(E::Storage)?;
    let before = find(&register, &id)?;
    let after = FixedAsset::new(id, content).map_err(E::Invalid)?;
    check_account_title_depreciates(&books, &after).await?;
    check_small_amount_cap_with(&register, &after)?;
    let years = open_changed_years(&books, Some(before), Some(&after)).await?;
    write(&books, &register, after, false, years).await
}

pub async fn delete_fixed_asset<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: &FixedAssetId,
) -> Result<(), WriteFixedAssetError> {
    let books = open(ledger, principal, tenant_id).await?;
    let register = books.fixed_assets().await.map_err(E::Storage)?;
    let before = find(&register, id)?;
    let years = open_changed_years(&books, Some(before), None).await?;
    write(&books, &register, before.clone(), true, years)
        .await
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use domain::fiscal_year::{ConsumptionTaxMethod, FiscalYearClosedError, OpenFiscalYear};
    use domain::fixed_asset::SmallAmountCapExceededError;
    use domain::ids::{FiscalYearId, UserId};
    use domain::name::Name;

    use super::*;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, tenant};
    use crate::principal::NotAMemberError;
    use crate::record_transaction::tests::{alice, at, day, ledger};
    use crate::register_fixed_asset::FixedAssetNotFoundError;
    use crate::register_fixed_asset::tests::{fixed_asset_id, listed, machine, register, small};

    async fn correct(
        ledger: &InMemoryLedger,
        n: u8,
        content: FixedAssetContent,
    ) -> Result<FixedAsset, E> {
        let id = fixed_asset_id(n);
        correct_fixed_asset(ledger, &alice(), &tenant(TENANT_A), id, content).await
    }

    async fn delete(ledger: &InMemoryLedger, n: u8) -> Result<(), E> {
        delete_fixed_asset(ledger, &alice(), &tenant(TENANT_A), &fixed_asset_id(n)).await
    }

    fn close(ledger: &InMemoryLedger, year: i32) {
        let open =
            OpenFiscalYear::new(FiscalYearId::new(year), ConsumptionTaxMethod::Exempt).unwrap();
        let closed = open.close(UserId::new("bob").unwrap(), at(0));
        ledger.put_fiscal_year(&tenant(TENANT_A), closed.into());
    }

    #[tokio::test]
    async fn records_a_disposal_and_keeps_the_asset() {
        let ledger = ledger();
        register(&ledger, 1, machine(day(2026, 6, 1)))
            .await
            .unwrap();
        let disposed = FixedAssetContent {
            disposed_on: Some(day(2026, 11, 30)),
            ..machine(day(2026, 6, 1))
        };

        let corrected = correct(&ledger, 1, disposed.clone()).await.unwrap();

        assert_eq!(corrected.content(), &disposed);
        assert_eq!(listed(&ledger).await, [corrected]);
    }

    #[tokio::test]
    async fn refuses_an_asset_that_is_deleted_or_was_never_registered() {
        let ledger = ledger();
        register(&ledger, 1, machine(day(2026, 6, 1)))
            .await
            .unwrap();

        delete(&ledger, 1).await.unwrap();

        let not_found = |n| {
            E::NotFound(FixedAssetNotFoundError {
                id: fixed_asset_id(n),
            })
        };
        assert_eq!(listed(&ledger).await, []);
        assert_eq!(delete(&ledger, 1).await, Err(not_found(1)));
        assert_eq!(
            correct(&ledger, 2, machine(day(2026, 6, 1))).await,
            Err(not_found(2))
        );
    }

    #[tokio::test]
    async fn counts_a_corrected_asset_once_toward_the_small_amount_cap() {
        let ledger = ledger();
        for n in 1..=10 {
            register(&ledger, n, small(290_000)).await.unwrap();
        }
        register(&ledger, 11, small(100_000)).await.unwrap();

        let same = correct(&ledger, 11, small(100_000)).await;
        let over = correct(&ledger, 11, small(100_001)).await;

        assert!(same.is_ok());
        assert_eq!(
            over,
            Err(E::SmallAmountCapExceeded(SmallAmountCapExceededError {
                year: FiscalYearId::new(2026),
                total: 3_000_001,
                cap: 3_000_000,
            }))
        );
    }

    #[tokio::test]
    async fn refuses_a_write_that_changes_the_depreciation_of_a_closed_year() {
        let ledger = ledger();
        let old = machine(day(2025, 4, 1));
        register(&ledger, 1, old.clone()).await.unwrap();
        close(&ledger, 2025);
        let renamed = FixedAssetContent {
            name: Name::new("フライス盤").unwrap(),
            ..old.clone()
        };

        let registered = register(&ledger, 2, old.clone()).await;
        let corrected = correct(&ledger, 1, renamed).await;
        let deleted = delete(&ledger, 1).await;

        let closed = FiscalYearClosedError {
            id: FiscalYearId::new(2025),
        };
        assert_eq!(registered, Err(E::FiscalYearClosed(closed.clone())));
        assert_eq!(corrected, Err(E::FiscalYearClosed(closed.clone())));
        assert_eq!(deleted, Err(E::FiscalYearClosed(closed)));
        assert_eq!(listed(&ledger).await[0].content(), &old);
    }

    #[tokio::test]
    async fn records_a_disposal_after_a_closed_year() {
        let ledger = ledger();
        let old = machine(day(2025, 4, 1));
        register(&ledger, 1, old.clone()).await.unwrap();
        close(&ledger, 2025);

        let disposed = FixedAssetContent {
            disposed_on: Some(day(2026, 3, 31)),
            ..old
        };

        assert!(correct(&ledger, 1, disposed).await.is_ok());
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = ledger();
        let (tenant_b, id) = (tenant(TENANT_B), fixed_asset_id(1));
        let content = machine(day(2026, 1, 1));

        let corrected =
            correct_fixed_asset(&ledger, &alice(), &tenant_b, id.clone(), content).await;
        let deleted = delete_fixed_asset(&ledger, &alice(), &tenant_b, &id).await;

        let not_a_member = E::NotAMember(NotAMemberError {
            tenant_id: tenant_b,
        });
        assert_eq!(corrected, Err(not_a_member.clone()));
        assert_eq!(deleted, Err(not_a_member));
        assert!(ledger.opened().is_empty());
    }
}
