use chrono::{DateTime, Utc};
use domain::ids::{SupportingDocumentId, TenantId};

use crate::ports::{Books, Ledger, SignedRequest, StorageError};
use crate::principal::{NotAMemberError, Principal};

/// The tenant has no supporting document with this ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportingDocumentNotFoundError {
    pub id: SupportingDocumentId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadSupportingDocumentError {
    NotAMember(NotAMemberError),
    NotFound(SupportingDocumentNotFoundError),
    Storage(StorageError),
}

/// A request, valid for a short while from `at`, that reads the file of
/// supporting document `id`. A deleted one stays readable, since the
/// revisions that reference it do.
pub async fn download_supporting_document<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: SupportingDocumentId,
    at: DateTime<Utc>,
) -> Result<SignedRequest, DownloadSupportingDocumentError> {
    use DownloadSupportingDocumentError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    if books
        .supporting_document(&id)
        .await
        .map_err(E::Storage)?
        .is_none()
    {
        return Err(E::NotFound(SupportingDocumentNotFoundError { id }));
    }
    books.download_request(&id, at).await.map_err(E::Storage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::record_transaction::tests::at;
    use crate::upload_supporting_document::tests::{add_document, document_id};

    #[tokio::test]
    async fn signs_a_read_of_a_registered_document_only() {
        let ledger = InMemoryLedger::default();
        add_document(&ledger, "d-1").await;
        let alice = member_of(&[TENANT_A, TENANT_B]);
        let (t1, t2) = (tenant(TENANT_A), tenant(TENANT_B));
        let download = |tenant_id, id| {
            download_supporting_document(&ledger, &alice, tenant_id, document_id(id), at(5))
        };

        let registered = download(&t1, "d-1").await;
        let unknown = download(&t1, "d-2").await;
        let other_tenant = download(&t2, "d-1").await;

        assert_eq!(
            registered,
            Ok(SignedRequest {
                url: format!("https://files.example/{TENANT_A}/d-1"),
                headers: Vec::new(),
                expires_at: at(5),
            })
        );
        let not_found = |id| {
            Err(DownloadSupportingDocumentError::NotFound(
                SupportingDocumentNotFoundError {
                    id: document_id(id),
                },
            ))
        };
        assert_eq!(unknown, not_found("d-2"));
        assert_eq!(other_tenant, not_found("d-1"));
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let download = download_supporting_document(
            &ledger,
            &member_of(&[TENANT_A]),
            &tenant(TENANT_B),
            document_id("d-1"),
            at(5),
        )
        .await;

        assert_eq!(
            download,
            Err(DownloadSupportingDocumentError::NotAMember(
                NotAMemberError {
                    tenant_id: tenant(TENANT_B)
                }
            ))
        );
        assert!(ledger.opened().is_empty());
    }
}
