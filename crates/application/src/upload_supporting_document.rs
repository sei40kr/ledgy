//! Uploading a supporting document in two steps: the client asks for a signed
//! request that stores its file, sends it, and then registers the stored file
//! as a supporting document.

use chrono::{DateTime, Utc};
use domain::ids::{SupportingDocumentId, TenantId};
use domain::supporting_document::{
    ContentType, LiveSupportingDocument, SupportingDocument, SupportingDocumentError,
};

use crate::ports::{
    Books, ConflictError, CreateError, Ledger, SignedRequest, StorageError, StoredFile,
};
use crate::principal::{NotAMemberError, Principal};

/// A file as the client describes it before uploading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInput {
    pub file_name: String,
    pub content_type: ContentType,
    /// The size in bytes.
    pub size: u64,
}

/// A requested upload: the supporting document its file is to become, and the
/// request that stores the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    pub document: LiveSupportingDocument,
    pub request: SignedRequest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestUploadError {
    NotAMember(NotAMemberError),
    Invalid(SupportingDocumentError),
    /// Another upload took the ID first.
    Conflict(ConflictError),
    Storage(StorageError),
}

/// The tenant has no upload with this ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadNotFoundError {
    pub id: SupportingDocumentId,
}

/// The upload is already registered, by another request than a retry of its
/// uploader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportingDocumentAlreadyRegisteredError {
    pub id: SupportingDocumentId,
}

/// No file is stored for the upload yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileNotUploadedError {
    pub id: SupportingDocumentId,
}

/// The stored file differs from the one the upload asked for. It stays
/// stored, since a file is never overwritten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadedFileMismatchError {
    pub id: SupportingDocumentId,
    pub expected_size: u64,
    pub expected_content_type: ContentType,
    pub stored: StoredFile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegisterSupportingDocumentError {
    NotAMember(NotAMemberError),
    NotFound(UploadNotFoundError),
    AlreadyRegistered(SupportingDocumentAlreadyRegisteredError),
    NotUploaded(FileNotUploadedError),
    Mismatch(UploadedFileMismatchError),
    Storage(StorageError),
}

/// Records an upload of `file` by the principal at `at` under `id`, and
/// returns the request that stores the file.
pub async fn request_supporting_document_upload<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: SupportingDocumentId,
    file: FileInput,
    at: DateTime<Utc>,
) -> Result<Upload, RequestUploadError> {
    use RequestUploadError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let document = LiveSupportingDocument::new(
        id,
        file.file_name,
        file.content_type,
        file.size,
        principal.user_id().clone(),
        at,
    )
    .map_err(E::Invalid)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    books
        .add_upload(&document)
        .await
        .map_err(|error| match error {
            CreateError::Exists => E::Conflict(ConflictError),
            CreateError::Storage(error) => E::Storage(error),
        })?;
    let request = books
        .upload_request(&document, at)
        .await
        .map_err(E::Storage)?;
    Ok(Upload { document, request })
}

/// Registers upload `id` as a supporting document once its file is stored with
/// the size and content type it asked for. Its uploader retrying gets the
/// registered supporting document back.
pub async fn register_supporting_document<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: SupportingDocumentId,
) -> Result<LiveSupportingDocument, RegisterSupportingDocumentError> {
    use RegisterSupportingDocumentError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let upload = books
        .upload(&id)
        .await
        .map_err(E::Storage)?
        .ok_or_else(|| E::NotFound(UploadNotFoundError { id: id.clone() }))?;
    let stored = books
        .stored_file(&id)
        .await
        .map_err(E::Storage)?
        .ok_or_else(|| E::NotUploaded(FileNotUploadedError { id: id.clone() }))?;
    let media_type = upload.content_type().media_type();
    if stored.size != upload.size() || stored.media_type.as_deref() != Some(media_type) {
        return Err(E::Mismatch(UploadedFileMismatchError {
            id,
            expected_size: upload.size(),
            expected_content_type: upload.content_type(),
            stored,
        }));
    }
    match books.add_supporting_document(&upload).await {
        Ok(()) => Ok(upload),
        Err(CreateError::Exists) => {
            let registered = books.supporting_document(&id).await.map_err(E::Storage)?;
            match registered.map(|stored| stored.value) {
                Some(SupportingDocument::Live(document))
                    if document.uploaded_by() == principal.user_id() =>
                {
                    Ok(document)
                }
                _ => Err(E::AlreadyRegistered(
                    SupportingDocumentAlreadyRegisteredError { id },
                )),
            }
        }
        Err(CreateError::Storage(error)) => Err(E::Storage(error)),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use domain::ids::UserId;
    use domain::supporting_document::MAX_FILE_SIZE;

    use super::*;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::list_supporting_documents::list_supporting_documents;
    use crate::record_transaction::tests::at;

    pub(crate) fn document_id(id: &str) -> SupportingDocumentId {
        SupportingDocumentId::new(id).unwrap()
    }

    fn alice() -> Principal {
        member_of(&[TENANT_A])
    }

    async fn request(
        ledger: &InMemoryLedger,
        id: &str,
        file_name: &str,
        size: u64,
    ) -> Result<Upload, RequestUploadError> {
        request_supporting_document_upload(
            ledger,
            &alice(),
            &tenant(TENANT_A),
            document_id(id),
            pdf_file(file_name, size),
            at(1),
        )
        .await
    }

    fn pdf_file(file_name: &str, size: u64) -> FileInput {
        FileInput {
            file_name: file_name.to_owned(),
            content_type: ContentType::Pdf,
            size,
        }
    }

    fn pdf(size: u64) -> StoredFile {
        StoredFile {
            size,
            media_type: Some("application/pdf".to_owned()),
        }
    }

    async fn register(
        ledger: &InMemoryLedger,
        principal: &Principal,
        id: &str,
    ) -> Result<LiveSupportingDocument, RegisterSupportingDocumentError> {
        register_supporting_document(ledger, principal, &tenant(TENANT_A), document_id(id)).await
    }

    /// Uploads and registers a 1,000-byte PDF as supporting document `id` of
    /// tenant `TENANT_A`.
    pub(crate) async fn add_document(ledger: &InMemoryLedger, id: &str) -> SupportingDocumentId {
        request(ledger, id, "receipt.pdf", 1_000).await.unwrap();
        ledger.store_file(&tenant(TENANT_A), &document_id(id), pdf(1_000));
        register(ledger, &alice(), id).await.unwrap();
        document_id(id)
    }

    #[tokio::test]
    async fn issues_a_request_for_the_file_and_registers_it_once_it_is_stored() {
        let ledger = InMemoryLedger::default();

        let upload = request(&ledger, "d-1", "receipt.pdf", 1_000).await.unwrap();
        ledger.store_file(&tenant(TENANT_A), &document_id("d-1"), pdf(1_000));
        let registered = register(&ledger, &alice(), "d-1").await;

        let expected = LiveSupportingDocument::new(
            document_id("d-1"),
            "receipt.pdf".to_owned(),
            ContentType::Pdf,
            1_000,
            UserId::new("alice").unwrap(),
            at(1),
        )
        .unwrap();
        assert_eq!(upload.document, expected);
        assert_eq!(
            upload.request.url,
            format!("https://files.example/{TENANT_A}/d-1")
        );
        assert_eq!(registered, Ok(expected.clone()));
        let listed = list_supporting_documents(&ledger, &alice(), &tenant(TENANT_A)).await;
        assert_eq!(listed, Ok(vec![expected]));
    }

    #[tokio::test]
    async fn refuses_what_the_domain_refuses_without_recording_an_upload() {
        let ledger = InMemoryLedger::default();

        let blank = request(&ledger, "d-1", " ", 1).await;
        let empty = request(&ledger, "d-1", "receipt.pdf", 0).await;
        let large = request(&ledger, "d-1", "receipt.pdf", MAX_FILE_SIZE + 1).await;

        assert_eq!(
            blank,
            Err(RequestUploadError::Invalid(
                SupportingDocumentError::FileNameBlank
            ))
        );
        assert_eq!(
            empty,
            Err(RequestUploadError::Invalid(
                SupportingDocumentError::FileEmpty
            ))
        );
        assert_eq!(
            large,
            Err(RequestUploadError::Invalid(
                SupportingDocumentError::FileTooLarge {
                    size: MAX_FILE_SIZE + 1
                }
            ))
        );
        assert_eq!(
            register(&ledger, &alice(), "d-1").await,
            Err(RegisterSupportingDocumentError::NotFound(
                UploadNotFoundError {
                    id: document_id("d-1")
                }
            ))
        );
    }

    #[tokio::test]
    async fn refuses_to_register_a_file_not_stored_or_unlike_the_one_asked_for() {
        let ledger = InMemoryLedger::default();
        request(&ledger, "d-1", "receipt.pdf", 1_000).await.unwrap();

        let missing = register(&ledger, &alice(), "d-1").await;
        let png = StoredFile {
            size: 1_000,
            media_type: Some("image/png".to_owned()),
        };
        ledger.store_file(&tenant(TENANT_A), &document_id("d-1"), png.clone());
        let other_type = register(&ledger, &alice(), "d-1").await;
        ledger.store_file(&tenant(TENANT_A), &document_id("d-1"), pdf(999));
        let other_size = register(&ledger, &alice(), "d-1").await;

        assert_eq!(
            missing,
            Err(RegisterSupportingDocumentError::NotUploaded(
                FileNotUploadedError {
                    id: document_id("d-1")
                }
            ))
        );
        let mismatch = |stored| {
            Err(RegisterSupportingDocumentError::Mismatch(
                UploadedFileMismatchError {
                    id: document_id("d-1"),
                    expected_size: 1_000,
                    expected_content_type: ContentType::Pdf,
                    stored,
                },
            ))
        };
        assert_eq!(other_type, mismatch(png));
        assert_eq!(other_size, mismatch(pdf(999)));
        let listed = list_supporting_documents(&ledger, &alice(), &tenant(TENANT_A)).await;
        assert_eq!(listed, Ok(vec![]));
    }

    #[tokio::test]
    async fn returns_the_document_to_its_uploader_retrying_and_refuses_anyone_else() {
        let ledger = InMemoryLedger::default();
        let bob = Principal::new(UserId::new("bob").unwrap(), vec![tenant(TENANT_A)]);
        add_document(&ledger, "d-1").await;

        let retry = register(&ledger, &alice(), "d-1").await;
        let other = register(&ledger, &bob, "d-1").await;

        assert_eq!(
            retry.map(|document| document.id().clone()),
            Ok(document_id("d-1"))
        );
        assert_eq!(
            other,
            Err(RegisterSupportingDocumentError::AlreadyRegistered(
                SupportingDocumentAlreadyRegisteredError {
                    id: document_id("d-1")
                }
            ))
        );
        let listed = list_supporting_documents(&ledger, &alice(), &tenant(TENANT_A)).await;
        assert_eq!(listed.map(|documents| documents.len()), Ok(1));
    }

    #[tokio::test]
    async fn keeps_each_tenants_uploads_apart() {
        let ledger = InMemoryLedger::default();
        let bob = member_of(&[TENANT_B]);
        request(&ledger, "d-1", "receipt.pdf", 1_000).await.unwrap();
        ledger.store_file(&tenant(TENANT_A), &document_id("d-1"), pdf(1_000));

        let registered =
            register_supporting_document(&ledger, &bob, &tenant(TENANT_B), document_id("d-1"))
                .await;

        assert_eq!(
            registered,
            Err(RegisterSupportingDocumentError::NotFound(
                UploadNotFoundError {
                    id: document_id("d-1")
                }
            ))
        );
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();
        let not_a_member = NotAMemberError {
            tenant_id: tenant(TENANT_B),
        };

        let requested = request_supporting_document_upload(
            &ledger,
            &alice(),
            &tenant(TENANT_B),
            document_id("d-1"),
            pdf_file("receipt.pdf", 1),
            at(1),
        )
        .await;
        let registered =
            register_supporting_document(&ledger, &alice(), &tenant(TENANT_B), document_id("d-1"))
                .await;

        assert_eq!(
            requested,
            Err(RequestUploadError::NotAMember(not_a_member.clone()))
        );
        assert_eq!(
            registered,
            Err(RegisterSupportingDocumentError::NotAMember(not_a_member))
        );
        assert!(ledger.opened().is_empty());
    }
}
