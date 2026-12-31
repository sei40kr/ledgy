use application::delete_supporting_document::{self, DeleteSupportingDocumentError};
use application::download_supporting_document::{self, DownloadSupportingDocumentError};
use application::list_supporting_documents::{self, ListSupportingDocumentsError};
use application::ports::{Ledger, SignedRequest, TenantDirectory};
use application::upload_supporting_document::{
    self, FileInput, RegisterSupportingDocumentError, RequestUploadError,
};
use chrono::{DateTime, SecondsFormat, Utc};
use domain::ids::SupportingDocumentId;
use domain::supporting_document::{
    ContentType, LiveSupportingDocument, MAX_FILE_SIZE, SupportingDocumentError,
};
use http::request::Parts;
use rmcp::{
    ErrorData,
    handler::server::{tool::Extension, wrapper::Parameters},
    model::CallToolResult,
    tool, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{
    LedgyServer, TenantParams, answer, conflict, new_id, not_a_member, one_of, principal,
    read_failure, refused, tenant_id, write_failure,
};

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct RequestUploadParams {
    /// The tenant (set of books) to upload the file to.
    tenant_id: String,
    /// The file's name, such as 領収書.pdf.
    file_name: String,
    /// The file's media type: application/pdf, image/jpeg, image/png, or image/webp.
    content_type: String,
    /// The file's size in bytes. The upload must send exactly this many.
    #[schemars(range(min = 1, max = MAX_FILE_SIZE))]
    size: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SupportingDocumentParams {
    /// The tenant (set of books) the supporting document belongs to.
    tenant_id: String,
    /// The supporting document's ID, as request_supporting_document_upload returned it.
    supporting_document_id: String,
}

#[tool_router(router = supporting_document_router, vis = "pub(super)")]
impl<L: Ledger + Send + 'static, D: TenantDirectory + Send + 'static> LedgyServer<L, D> {
    #[tool(
        description = "Start uploading a supporting document, a file such as a receipt or an invoice: a PDF, JPEG, PNG, or WebP of at most 20 MiB. Returns the new supportingDocumentId and a signed uploadUrl. Send the file's bytes to uploadUrl with the returned method and exactly the returned headers before expiresAt, then call register_supporting_document. The URL stores only a file of this size and content type, and only once."
    )]
    async fn request_supporting_document_upload(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<RequestUploadParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let content_type = match ContentType::from_media_type(&params.content_type) {
            Ok(content_type) => content_type,
            Err(error) => {
                let media_types = ContentType::ALL.map(ContentType::media_type);
                return refused(format!(
                    "ファイル形式「{}」は登録できません。{}",
                    error.media_type,
                    one_of(&media_types)
                ));
            }
        };
        let file = FileInput {
            file_name: params.file_name.trim().to_owned(),
            content_type,
            size: params.size,
        };
        let id = SupportingDocumentId::new(new_id()).expect("a UUID is not empty");
        let result = upload_supporting_document::request_supporting_document_upload(
            &*self.ledger,
            &principal,
            &tenant_id,
            id,
            file,
            Utc::now(),
        )
        .await;
        match result {
            Ok(upload) => answer(json!({
                "supportingDocumentId": upload.document.id().as_str(),
                "uploadUrl": upload.request.url,
                "method": "PUT",
                "headers": headers(&upload.request),
                "expiresAt": time(upload.request.expires_at),
            })),
            Err(RequestUploadError::NotAMember(error)) => not_a_member(error),
            Err(RequestUploadError::Invalid(error)) => refused(match error {
                SupportingDocumentError::FileNameBlank => {
                    "ファイル名を入力してください。".to_owned()
                }
                SupportingDocumentError::FileEmpty => "空のファイルは登録できません。".to_owned(),
                SupportingDocumentError::FileTooLarge { size } => format!(
                    "ファイルは{MAX_FILE_SIZE}バイト（20MiB）以下にしてください（{size}バイトあります）。"
                ),
            }),
            Err(RequestUploadError::Conflict(_)) => conflict(),
            Err(RequestUploadError::Storage(error)) => {
                write_failure("request_supporting_document_upload", error)
            }
        }
    }

    #[tool(
        description = "Register a file sent to the uploadUrl of request_supporting_document_upload as a supporting document, once the stored file has the size and content type the upload asked for. Calling it again after it succeeded returns the same supporting document."
    )]
    async fn register_supporting_document(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<SupportingDocumentParams>,
    ) -> Result<CallToolResult, ErrorData> {
        use RegisterSupportingDocumentError as E;
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = supporting_document_id(params.supporting_document_id)?;
        let result = upload_supporting_document::register_supporting_document(
            &*self.ledger,
            &principal,
            &tenant_id,
            id,
        )
        .await;
        refused(match result {
            Ok(registered) => return answer(document(&registered)),
            Err(E::NotAMember(error)) => return not_a_member(error),
            Err(E::Storage(error)) => {
                return write_failure("register_supporting_document", error);
            }
            Err(E::NotFound(error)) => format!(
                "証憑ID「{}」のアップロードはありません。request_supporting_document_upload が返した supportingDocumentId を指定してください。",
                error.id.as_str()
            ),
            Err(E::AlreadyRegistered(error)) => {
                format!("証憑「{}」はすでに登録されています。", error.id.as_str())
            }
            Err(E::NotUploaded(error)) => format!(
                "証憑「{}」のファイルがまだアップロードされていません。uploadUrl にファイルを送ってから、もう一度お試しください。",
                error.id.as_str()
            ),
            Err(E::Mismatch(error)) => format!(
                "アップロードされたファイル（{}、{}バイト）が、申請した形式（{}、{}バイト）と一致しないため登録できません。もう一度アップロードからやり直してください。",
                error.stored.media_type.as_deref().unwrap_or("形式不明"),
                error.stored.size,
                error.expected_content_type.media_type(),
                error.expected_size
            ),
        })
    }

    #[tool(description = "List the tenant's supporting documents, oldest upload first.")]
    async fn list_supporting_documents(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<TenantParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let result = list_supporting_documents::list_supporting_documents(
            &*self.ledger,
            &principal,
            &tenant_id,
        )
        .await;
        match result {
            Ok(documents) => answer(json!({
                "supportingDocuments": documents.iter().map(document).collect::<Vec<_>>(),
            })),
            Err(ListSupportingDocumentsError::NotAMember(error)) => not_a_member(error),
            Err(ListSupportingDocumentsError::Storage(error)) => {
                read_failure("list_supporting_documents", error)
            }
        }
    }

    #[tool(
        description = "Get a signed URL that downloads a supporting document's file with GET before expiresAt, a few minutes away. A deleted supporting document stays downloadable, since earlier revisions of transactions reference it."
    )]
    async fn get_supporting_document_download_url(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<SupportingDocumentParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = supporting_document_id(params.supporting_document_id)?;
        let result = download_supporting_document::download_supporting_document(
            &*self.ledger,
            &principal,
            &tenant_id,
            id,
            Utc::now(),
        )
        .await;
        match result {
            Ok(request) => answer(json!({
                "downloadUrl": request.url,
                "expiresAt": time(request.expires_at),
            })),
            Err(DownloadSupportingDocumentError::NotAMember(error)) => not_a_member(error),
            Err(DownloadSupportingDocumentError::NotFound(error)) => refused(not_found(&error.id)),
            Err(DownloadSupportingDocumentError::Storage(error)) => {
                read_failure("get_supporting_document_download_url", error)
            }
        }
    }

    #[tool(
        description = "Delete a supporting document. One a transaction references cannot be deleted. Its file is kept and stays downloadable."
    )]
    async fn delete_supporting_document(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(params): Parameters<SupportingDocumentParams>,
    ) -> Result<CallToolResult, ErrorData> {
        use DeleteSupportingDocumentError as E;
        let principal = principal(&parts)?;
        let tenant_id = tenant_id(params.tenant_id)?;
        let id = supporting_document_id(params.supporting_document_id)?;
        let result = delete_supporting_document::delete_supporting_document(
            &*self.ledger,
            &principal,
            &tenant_id,
            id,
        )
        .await;
        match result {
            Ok(deleted) => answer(json!({ "id": deleted.id().as_str(), "deleted": true })),
            Err(E::NotAMember(error)) => not_a_member(error),
            Err(E::NotFound(error)) => refused(not_found(&error.id)),
            Err(E::Referenced(error)) => refused(format!(
                "証憑「{}」は取引から参照されているため、削除できません。",
                error.id.as_str()
            )),
            Err(E::Conflict(_)) => conflict(),
            Err(E::Storage(error)) => write_failure("delete_supporting_document", error),
        }
    }
}

pub(super) fn supporting_document_id(id: String) -> Result<SupportingDocumentId, ErrorData> {
    SupportingDocumentId::new(id)
        .map_err(|_| ErrorData::invalid_params("証憑IDを指定してください。", None))
}

pub(super) fn not_found(id: &SupportingDocumentId) -> String {
    format!("証憑「{}」はありません。", id.as_str())
}

fn time(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

fn headers(request: &SignedRequest) -> Value {
    let headers: Map<String, Value> = request
        .headers
        .iter()
        .map(|(name, value)| (name.clone(), json!(value)))
        .collect();
    Value::Object(headers)
}

fn document(document: &LiveSupportingDocument) -> Value {
    json!({
        "id": document.id().as_str(),
        "fileName": document.file_name(),
        "contentType": document.content_type().media_type(),
        "size": document.size(),
        "uploadedBy": document.uploaded_by().as_str(),
        "uploadedAt": time(document.uploaded_at()),
    })
}

#[cfg(test)]
pub(super) mod tests {
    use application::fakes::InMemoryLedger;
    use application::ports::StoredFile;
    use domain::fiscal_year::{ConsumptionTaxMethod, OpenFiscalYear};
    use domain::ids::{FiscalYearId, TenantId};

    use crate::testing::{TENANT_A, TENANT_B, answer, call, refusal};

    use super::*;

    fn upload(content_type: &str, size: u64) -> Value {
        json!({
            "tenantId": TENANT_A,
            "fileName": " 領収書.pdf ",
            "contentType": content_type,
            "size": size,
        })
    }

    fn key(id: &str) -> Value {
        json!({ "tenantId": TENANT_A, "supportingDocumentId": id })
    }

    /// Requests the upload of a 1,000-byte PDF and stores the file as the
    /// client would, returning the supporting document ID.
    pub(crate) async fn uploaded(ledger: &InMemoryLedger) -> String {
        let requested = call(
            ledger,
            "request_supporting_document_upload",
            upload("application/pdf", 1_000),
        )
        .await;
        let id = answer(&requested)["supportingDocumentId"]
            .as_str()
            .unwrap()
            .to_owned();
        ledger.store_file(
            &TenantId::new(TENANT_A).unwrap(),
            &SupportingDocumentId::new(id.as_str()).unwrap(),
            StoredFile {
                size: 1_000,
                media_type: Some("application/pdf".to_owned()),
            },
        );
        id
    }

    #[tokio::test]
    async fn answers_an_upload_with_the_request_that_stores_the_file() {
        let ledger = InMemoryLedger::default();

        let requested = call(
            &ledger,
            "request_supporting_document_upload",
            upload("application/pdf", 1_000),
        )
        .await;

        let requested = answer(&requested);
        let id = requested["supportingDocumentId"].as_str().unwrap();
        assert!(uuid::Uuid::parse_str(id).is_ok(), "{id}");
        assert_eq!(
            requested["uploadUrl"],
            json!(format!("https://files.example/{TENANT_A}/{id}"))
        );
        assert_eq!(requested["method"], json!("PUT"));
        assert_eq!(
            requested["headers"],
            json!({ "content-type": "application/pdf" })
        );
        let expires_at = requested["expiresAt"].as_str().unwrap();
        assert!(
            DateTime::parse_from_rfc3339(expires_at).is_ok(),
            "{expires_at}"
        );
    }

    #[tokio::test]
    async fn refuses_an_unsupported_content_type_and_an_empty_file_as_tool_errors() {
        let ledger = InMemoryLedger::default();

        let gif = call(
            &ledger,
            "request_supporting_document_upload",
            upload("image/gif", 1_000),
        )
        .await;
        let empty = call(
            &ledger,
            "request_supporting_document_upload",
            upload("application/pdf", 0),
        )
        .await;

        assert_eq!(
            refusal(&gif),
            "ファイル形式「image/gif」は登録できません。application/pdf、image/jpeg、image/png、image/webp のいずれかを指定してください。"
        );
        assert_eq!(refusal(&empty), "空のファイルは登録できません。");
    }

    #[tokio::test]
    async fn registers_a_stored_upload_and_lists_it() {
        let ledger = InMemoryLedger::default();
        let id = uploaded(&ledger).await;

        let registered = call(&ledger, "register_supporting_document", key(&id)).await;
        let retried = call(&ledger, "register_supporting_document", key(&id)).await;
        let listed = call(
            &ledger,
            "list_supporting_documents",
            json!({ "tenantId": TENANT_A }),
        )
        .await;

        let registered = answer(&registered);
        assert_eq!(registered["id"], json!(id));
        assert_eq!(registered["fileName"], json!("領収書.pdf"));
        assert_eq!(registered["contentType"], json!("application/pdf"));
        assert_eq!(registered["size"], json!(1_000));
        assert_eq!(registered["uploadedBy"], json!("u-1"));
        let uploaded_at = registered["uploadedAt"].as_str().unwrap();
        assert!(
            DateTime::parse_from_rfc3339(uploaded_at).is_ok(),
            "{uploaded_at}"
        );
        assert_eq!(answer(&retried), registered);
        assert_eq!(
            answer(&listed),
            json!({ "supportingDocuments": [registered] })
        );
    }

    #[tokio::test]
    async fn refuses_to_register_a_file_not_uploaded_yet_as_a_tool_error() {
        let ledger = InMemoryLedger::default();
        let requested = call(
            &ledger,
            "request_supporting_document_upload",
            upload("application/pdf", 1_000),
        )
        .await;
        let id = answer(&requested)["supportingDocumentId"]
            .as_str()
            .unwrap()
            .to_owned();

        let registered = call(&ledger, "register_supporting_document", key(&id)).await;

        assert_eq!(
            refusal(&registered),
            format!(
                "証憑「{id}」のファイルがまだアップロードされていません。uploadUrl にファイルを送ってから、もう一度お試しください。"
            )
        );
    }

    #[tokio::test]
    async fn refuses_a_member_of_another_tenant_listing_as_a_tool_error() {
        let ledger = InMemoryLedger::default();

        let listed = call(
            &ledger,
            "list_supporting_documents",
            json!({ "tenantId": TENANT_B }),
        )
        .await;

        assert_eq!(
            refusal(&listed),
            format!("テナント「{TENANT_B}」のメンバーではありません。")
        );
    }

    #[tokio::test]
    async fn signs_a_download_of_a_registered_document_only() {
        let ledger = InMemoryLedger::default();
        let id = uploaded(&ledger).await;
        call(&ledger, "register_supporting_document", key(&id)).await;

        let registered = call(&ledger, "get_supporting_document_download_url", key(&id)).await;
        let unknown = call(&ledger, "get_supporting_document_download_url", key("d-9")).await;

        assert_eq!(
            answer(&registered)["downloadUrl"],
            json!(format!("https://files.example/{TENANT_A}/{id}"))
        );
        assert_eq!(refusal(&unknown), "証憑「d-9」はありません。");
    }

    #[tokio::test]
    async fn refuses_to_delete_a_referenced_document_and_deletes_it_once_unreferenced() {
        let ledger = InMemoryLedger::default();
        ledger.put_fiscal_year(
            &TenantId::new(TENANT_A).unwrap(),
            OpenFiscalYear::new(FiscalYearId::new(2026), ConsumptionTaxMethod::Exempt)
                .unwrap()
                .into(),
        );
        let id = uploaded(&ledger).await;
        call(&ledger, "register_supporting_document", key(&id)).await;
        let transaction = "0192f5c4-8a3e-7b21-9c4d-5e6f7a8b9c0d";
        let content = |documents: Value| {
            json!({
                "tenantId": TENANT_A,
                "transactionId": transaction,
                "date": "2026-01-15",
                "lines": [{
                    "debit": { "accountTitleId": "expense_supplies", "amount": 1_000 },
                    "credit": { "accountTitleId": "asset_cash", "amount": 1_000 },
                }],
                "supportingDocumentIds": documents,
            })
        };
        call(&ledger, "record_transaction", content(json!([id]))).await;

        let referenced = call(&ledger, "delete_supporting_document", key(&id)).await;
        let mut dropped = content(json!([]));
        dropped["baseRevision"] = json!(1);
        call(&ledger, "update_transaction", dropped).await;
        let deleted = call(&ledger, "delete_supporting_document", key(&id)).await;
        let download = call(&ledger, "get_supporting_document_download_url", key(&id)).await;

        assert_eq!(
            refusal(&referenced),
            format!("証憑「{id}」は取引から参照されているため、削除できません。")
        );
        assert_eq!(answer(&deleted), json!({ "id": id, "deleted": true }));
        assert!(answer(&download)["downloadUrl"].is_string());
    }
}
