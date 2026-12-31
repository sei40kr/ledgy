use std::collections::BTreeMap;

use domain::ids::{SupportingDocumentId, TenantId};

use crate::get_account_title_names::GetNamesError;
use crate::ports::{Books, Ledger};
use crate::principal::Principal;

/// The file name of each of the tenant's supporting documents, deleted ones included: a revision keeps naming what it named
/// when it was recorded.
pub async fn get_supporting_document_file_names<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
) -> Result<BTreeMap<SupportingDocumentId, String>, GetNamesError> {
    use GetNamesError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let own = books
        .supporting_documents_including_deleted()
        .await
        .map_err(E::Storage)?;
    Ok(own
        .iter()
        .map(|document| (document.id().clone(), document.file_name().to_owned()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delete_supporting_document::delete_supporting_document;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::principal::NotAMemberError;
    use crate::record_transaction::tests::alice;
    use crate::upload_supporting_document::tests::add_document;

    #[tokio::test]
    async fn names_the_tenants_own_deleted_or_not() {
        let ledger = InMemoryLedger::default();
        let live = add_document(&ledger, "d-1").await;
        let deleted = add_document(&ledger, "d-2").await;
        delete_supporting_document(&ledger, &alice(), &tenant(TENANT_A), deleted.clone())
            .await
            .unwrap();

        let names = get_supporting_document_file_names(&ledger, &alice(), &tenant(TENANT_A))
            .await
            .unwrap();
        let others =
            get_supporting_document_file_names(&ledger, &member_of(&[TENANT_B]), &tenant(TENANT_B))
                .await
                .unwrap();

        assert_eq!(
            names,
            BTreeMap::from([
                (live, "receipt.pdf".to_owned()),
                (deleted, "receipt.pdf".to_owned()),
            ])
        );
        assert!(others.is_empty());
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let refused =
            get_supporting_document_file_names(&ledger, &member_of(&[TENANT_A]), &tenant(TENANT_B))
                .await;

        assert_eq!(
            refused,
            Err(GetNamesError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
