use std::collections::BTreeMap;

use domain::ids::{TagId, TenantId};

use crate::get_account_title_names::GetNamesError;
use crate::ports::{Books, Ledger};
use crate::principal::Principal;

/// The name of each of the tenant's tags, deleted ones included: a revision keeps naming what it named
/// when it was recorded.
pub async fn get_tag_names<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
) -> Result<BTreeMap<TagId, String>, GetNamesError> {
    use GetNamesError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let own = books.tags_including_deleted().await.map_err(E::Storage)?;
    Ok(own
        .into_iter()
        .map(|item| (item.value.id, item.value.name.as_str().to_owned()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change_tag::delete_tag;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::principal::NotAMemberError;
    use crate::record_transaction::tests::{add_tag, alice};

    #[tokio::test]
    async fn names_the_tenants_own_deleted_or_not() {
        let ledger = InMemoryLedger::default();
        let live = add_tag(&ledger, "t-1").await;
        let deleted = add_tag(&ledger, "t-2").await;
        delete_tag(&ledger, &alice(), &tenant(TENANT_A), deleted.clone())
            .await
            .unwrap();

        let names = get_tag_names(&ledger, &alice(), &tenant(TENANT_A))
            .await
            .unwrap();
        let others = get_tag_names(&ledger, &member_of(&[TENANT_B]), &tenant(TENANT_B))
            .await
            .unwrap();

        assert_eq!(
            names,
            BTreeMap::from([
                (live, "タグt-1".to_owned()),
                (deleted, "タグt-2".to_owned()),
            ])
        );
        assert!(others.is_empty());
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let refused = get_tag_names(&ledger, &member_of(&[TENANT_A]), &tenant(TENANT_B)).await;

        assert_eq!(
            refused,
            Err(GetNamesError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
