use domain::ids::TenantId;
use domain::supporting_document::LiveSupportingDocument;

use crate::ports::{Books, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListSupportingDocumentsError {
    NotAMember(NotAMemberError),
    Storage(StorageError),
}

/// The tenant's supporting documents that are not deleted, oldest upload
/// first.
pub async fn list_supporting_documents<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
) -> Result<Vec<LiveSupportingDocument>, ListSupportingDocumentsError> {
    use ListSupportingDocumentsError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let mut documents = books.supporting_documents().await.map_err(E::Storage)?;
    documents.sort_by(|a, b| (a.uploaded_at(), a.id()).cmp(&(b.uploaded_at(), b.id())));
    Ok(documents)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let listed =
            list_supporting_documents(&ledger, &member_of(&[TENANT_A]), &tenant(TENANT_B)).await;

        assert_eq!(
            listed,
            Err(ListSupportingDocumentsError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
