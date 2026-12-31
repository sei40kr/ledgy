use domain::fixed_asset::{FixedAsset, register_order};
use domain::ids::TenantId;

use crate::ports::{Books, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListFixedAssetsError {
    NotAMember(NotAMemberError),
    Storage(StorageError),
}

/// The tenant's fixed assets that are not deleted, disposed ones included, in
/// register order.
pub async fn list_fixed_assets<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
) -> Result<Vec<FixedAsset>, ListFixedAssetsError> {
    use ListFixedAssetsError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let mut assets = books.fixed_assets().await.map_err(E::Storage)?.assets;
    assets.sort_by(register_order);
    Ok(assets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{TENANT_B, tenant};
    use crate::record_transaction::tests::{alice, day, ledger};
    use crate::register_fixed_asset::tests::{listed, machine, register};

    #[tokio::test]
    async fn lists_the_assets_by_acquisition_day() {
        let ledger = ledger();
        let later = register(&ledger, 1, machine(day(2026, 6, 1)))
            .await
            .unwrap();
        let earlier = register(&ledger, 2, machine(day(2026, 2, 1)))
            .await
            .unwrap();

        assert_eq!(listed(&ledger).await, [earlier, later]);
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = ledger();

        let refused = list_fixed_assets(&ledger, &alice(), &tenant(TENANT_B)).await;

        assert_eq!(
            refused,
            Err(ListFixedAssetsError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
