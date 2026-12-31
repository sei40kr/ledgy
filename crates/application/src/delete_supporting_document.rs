use domain::ids::{SupportingDocumentId, TenantId};
use domain::supporting_document::{DeletedSupportingDocument, SupportingDocument};

use crate::download_supporting_document::SupportingDocumentNotFoundError;
use crate::ports::{Books, ConflictError, Ledger, StorageError, UpdateError};
use crate::principal::{NotAMemberError, Principal};

/// The current revision of a live transaction references the supporting
/// document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportingDocumentReferencedError {
    pub id: SupportingDocumentId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteSupportingDocumentError {
    NotAMember(NotAMemberError),
    /// The tenant has no supporting document with the ID, or it is deleted.
    NotFound(SupportingDocumentNotFoundError),
    Referenced(SupportingDocumentReferencedError),
    Conflict(ConflictError),
    Storage(StorageError),
}

/// Soft-deletes supporting document `id`, refusing while a live transaction
/// references it. Its file stays stored and readable.
pub async fn delete_supporting_document<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: SupportingDocumentId,
) -> Result<DeletedSupportingDocument, DeleteSupportingDocumentError> {
    use DeleteSupportingDocumentError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let stored = books.supporting_document(&id).await.map_err(E::Storage)?;
    let Some(stored) = stored else {
        return Err(E::NotFound(SupportingDocumentNotFoundError { id }));
    };
    let SupportingDocument::Live(read) = stored.value else {
        return Err(E::NotFound(SupportingDocumentNotFoundError { id }));
    };
    if stored.in_use {
        return Err(E::Referenced(SupportingDocumentReferencedError { id }));
    }
    books
        .delete_supporting_document(&read)
        .await
        .map_err(|error| match error {
            UpdateError::Conflict => E::Conflict(ConflictError),
            UpdateError::Storage(error) => E::Storage(error),
        })?;
    Ok(read.delete())
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use domain::ids::RevisionNumber;

    use super::*;
    use crate::change_transaction::update_transaction;
    use crate::download_supporting_document::download_supporting_document;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::list_supporting_documents::list_supporting_documents;
    use crate::record_transaction::ContentInput;
    use crate::record_transaction::tests::{
        alice, at, day, ledger, record, record_as, supplies, transaction_id,
    };
    use crate::upload_supporting_document::tests::{add_document, document_id};

    use DeleteSupportingDocumentError as E;

    async fn delete(
        ledger: &InMemoryLedger,
        id: &SupportingDocumentId,
    ) -> Result<DeletedSupportingDocument, E> {
        delete_supporting_document(ledger, &alice(), &tenant(TENANT_A), id.clone()).await
    }

    fn evidenced(ids: &[&SupportingDocumentId]) -> ContentInput {
        ContentInput {
            supporting_documents: ids.iter().map(|id| (*id).clone()).collect(),
            ..supplies(day(2026, 1, 15), 1_000)
        }
    }

    #[tokio::test]
    async fn refuses_while_a_live_transaction_references_it_and_deletes_it_after() {
        let ledger = ledger();
        let id = add_document(&ledger, "d-1").await;
        record(&ledger, evidenced(&[&id])).await.unwrap();

        let referenced = delete(&ledger, &id).await;
        let base = RevisionNumber::new(NonZeroU64::new(1).unwrap());
        update_transaction(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            transaction_id(1),
            base,
            evidenced(&[]),
            at(2),
        )
        .await
        .unwrap();
        let unreferenced = delete(&ledger, &id).await;
        let again = delete(&ledger, &id).await;

        assert_eq!(
            referenced,
            Err(E::Referenced(SupportingDocumentReferencedError {
                id: id.clone()
            }))
        );
        assert_eq!(
            unreferenced.map(|deleted| deleted.id().clone()),
            Ok(id.clone())
        );
        assert_eq!(
            again,
            Err(E::NotFound(SupportingDocumentNotFoundError {
                id: id.clone()
            }))
        );
        let listed = list_supporting_documents(&ledger, &alice(), &tenant(TENANT_A)).await;
        assert_eq!(listed, Ok(vec![]));
        let download =
            download_supporting_document(&ledger, &alice(), &tenant(TENANT_A), id.clone(), at(3))
                .await;
        assert!(download.is_ok(), "{download:?}");
        let named = record_as(&ledger, transaction_id(2), evidenced(&[&id])).await;
        assert!(named.is_err(), "{named:?}");
    }

    #[tokio::test]
    async fn refuses_a_document_the_tenant_lacks_as_not_found() {
        let ledger = ledger();
        add_document(&ledger, "d-1").await;
        let bob = member_of(&[TENANT_B]);

        let unknown = delete(&ledger, &document_id("d-9")).await;
        let others =
            delete_supporting_document(&ledger, &bob, &tenant(TENANT_B), document_id("d-1")).await;

        assert_eq!(
            unknown,
            Err(E::NotFound(SupportingDocumentNotFoundError {
                id: document_id("d-9")
            }))
        );
        assert_eq!(
            others,
            Err(E::NotFound(SupportingDocumentNotFoundError {
                id: document_id("d-1")
            }))
        );
        let listed = list_supporting_documents(&ledger, &alice(), &tenant(TENANT_A)).await;
        assert_eq!(listed.map(|documents| documents.len()), Ok(1));
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let deleted =
            delete_supporting_document(&ledger, &alice(), &tenant(TENANT_B), document_id("d-1"))
                .await;

        assert_eq!(
            deleted,
            Err(E::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
