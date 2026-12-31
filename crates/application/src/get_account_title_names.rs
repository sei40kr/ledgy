use std::collections::BTreeMap;

use domain::ids::{AccountTitleId, TenantId};
use domain::standard_account_titles::standard_account_titles;

use crate::ports::{Books, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

/// Why the names of a tenant's account titles, partners, or tags, or the file
/// names of its supporting documents, were refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GetNamesError {
    NotAMember(NotAMemberError),
    Storage(StorageError),
}

/// The name of every standard account title and of each of the tenant's own,
/// deleted ones included: a revision keeps naming what it named when it was
/// recorded.
pub async fn get_account_title_names<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
) -> Result<BTreeMap<AccountTitleId, String>, GetNamesError> {
    use GetNamesError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let own = books
        .account_titles_including_deleted()
        .await
        .map_err(E::Storage)?;
    Ok(standard_account_titles()
        .into_iter()
        .chain(own.into_iter().map(|item| item.value))
        .map(|account_title| (account_title.id(), account_title.name().to_owned()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change_account_title::delete_account_title;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::record_transaction::tests::{add_books, alice, id_of};

    #[tokio::test]
    async fn names_the_standard_ones_and_the_tenants_own_deleted_since() {
        let ledger = InMemoryLedger::default();
        let books = add_books(&ledger).await;
        delete_account_title(&ledger, &alice(), &tenant(TENANT_A), books.clone())
            .await
            .unwrap();

        let names = get_account_title_names(&ledger, &alice(), &tenant(TENANT_A))
            .await
            .unwrap();
        let others = get_account_title_names(&ledger, &member_of(&[TENANT_B]), &tenant(TENANT_B))
            .await
            .unwrap();

        assert_eq!(names[&id_of("現金")], "現金");
        assert_eq!(names[&books], "書籍代");
        assert!(!others.contains_key(&books));
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let refused =
            get_account_title_names(&ledger, &member_of(&[TENANT_A]), &tenant(TENANT_B)).await;

        assert_eq!(
            refused,
            Err(GetNamesError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
