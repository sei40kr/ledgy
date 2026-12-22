//! Supporting documents and their files.
//!
//! A file is the S3 object `<tenant ID>/<supporting document ID>` in the
//! documents bucket, under the prefix the tenant role may read and write.
//! The client stores it with a presigned `PutObject` that signs its
//! `Content-Type`, its `Content-Length`, and `If-None-Match: *`, so S3 takes
//! only that file and only if the object does not exist yet. Nothing deletes
//! an object.
//!
//! An upload's item, at sort key `UP#<supporting document ID>`, holds what the
//! member asked to upload:
//!
//! - `file_name` (string).
//! - `content_type` (string), the media type.
//! - `size` (number of bytes).
//! - `uploaded_by` (string, the user ID) and `uploaded_at` (string, RFC 3339).
//!
//! It is put on `attribute_not_exists(sk)` and never changes. Registering the
//! upload puts the supporting document's item at `SD#<supporting document
//! ID>` on `attribute_not_exists(sk)`, with the same attributes and `refs` and
//! `deleted` as the tenant's own items have ([`crate::own`]). Deleting it sets
//! `deleted` on condition `deleted = :false AND refs = :zero`, so it and a
//! transaction write that starts referencing it cannot both succeed.

use std::time::Duration;

use application::ports::{SignedRequest, StorageError, StoredFile};
use aws_sdk_dynamodb::types::AttributeValue;
use aws_sdk_s3::error::SdkError;
use aws_sdk_s3::presigning::{PresignedRequest, PresigningConfig};
use chrono::{DateTime, SecondsFormat, Utc};
use domain::ids::{SupportingDocumentId, UserId};
use domain::supporting_document::{ContentType, LiveSupportingDocument, SupportingDocument};

use crate::item::{Item, malformed, number, s, string};
use crate::{DynamoDbBooks, storage_error};

const UPLOADS_PREFIX: &str = "UP#";

pub(crate) const PREFIX: &str = "SD#";

/// How long a client has to send the request that stores a file.
const UPLOAD_EXPIRY: Duration = Duration::from_secs(15 * 60);

/// How long a client has to start reading a file.
const DOWNLOAD_EXPIRY: Duration = Duration::from_secs(5 * 60);

pub(crate) fn upload_sk(id: &SupportingDocumentId) -> String {
    format!("{UPLOADS_PREFIX}{}", id.as_str())
}

pub(crate) fn sk(id: &SupportingDocumentId) -> String {
    format!("{PREFIX}{}", id.as_str())
}

fn attributes(document: &LiveSupportingDocument) -> Item {
    Item::from([
        ("file_name".to_owned(), s(document.file_name())),
        (
            "content_type".to_owned(),
            s(document.content_type().media_type()),
        ),
        (
            "size".to_owned(),
            AttributeValue::N(document.size().to_string()),
        ),
        ("uploaded_by".to_owned(), s(document.uploaded_by().as_str())),
        (
            "uploaded_at".to_owned(),
            s(document
                .uploaded_at()
                .to_rfc3339_opts(SecondsFormat::AutoSi, true)),
        ),
    ])
}

/// The document an upload's or a supporting document's item holds, as if it
/// were not deleted.
pub(crate) fn live(item: &Item) -> Result<LiveSupportingDocument, StorageError> {
    let sk = string(item, "sk")?;
    let id = sk
        .strip_prefix(UPLOADS_PREFIX)
        .or_else(|| sk.strip_prefix(PREFIX))
        .and_then(|id| SupportingDocumentId::new(id).ok())
        .ok_or_else(|| malformed(item, "the sort key holds no supporting document ID"))?;
    let content_type = ContentType::from_media_type(string(item, "content_type")?)
        .map_err(|_| malformed(item, "unsupported content type"))?;
    let uploaded_by = UserId::new(string(item, "uploaded_by")?)
        .map_err(|_| malformed(item, "no user uploaded the file"))?;
    let uploaded_at = DateTime::parse_from_rfc3339(string(item, "uploaded_at")?)
        .map_err(|_| malformed(item, "uploaded_at is not RFC 3339"))?
        .with_timezone(&Utc);
    LiveSupportingDocument::new(
        id,
        string(item, "file_name")?.to_owned(),
        content_type,
        number(item, "size")?,
        uploaded_by,
        uploaded_at,
    )
    .map_err(|error| malformed(item, &format!("{error:?}")))
}

/// The supporting document an item holds, live or deleted.
pub(crate) fn document(item: &Item) -> Result<SupportingDocument, StorageError> {
    let document = live(item)?;
    let deleted = item
        .get("deleted")
        .and_then(|deleted| deleted.as_bool().ok())
        .ok_or_else(|| malformed(item, "no boolean attribute deleted"))?;
    Ok(if *deleted {
        SupportingDocument::Deleted(document.delete())
    } else {
        SupportingDocument::Live(document)
    })
}

impl DynamoDbBooks {
    pub(crate) fn upload_item(&self, document: &LiveSupportingDocument) -> Item {
        let mut item = self.key(upload_sk(document.id()));
        item.extend(attributes(document));
        item
    }

    pub(crate) fn document_item(&self, document: &LiveSupportingDocument) -> Item {
        let mut item = self.key(sk(document.id()));
        item.extend(attributes(document));
        item.extend([
            ("refs".to_owned(), AttributeValue::N("0".to_owned())),
            ("deleted".to_owned(), AttributeValue::Bool(false)),
        ]);
        item
    }

    fn object_key(&self, id: &SupportingDocumentId) -> String {
        format!("{}/{}", self.tenant_id.as_str(), id.as_str())
    }

    pub(crate) async fn presign_upload(
        &self,
        document: &LiveSupportingDocument,
        at: DateTime<Utc>,
    ) -> Result<SignedRequest, StorageError> {
        let size = i64::try_from(document.size()).map_err(storage_error)?;
        let request = self
            .s3
            .put_object()
            .bucket(&self.documents_bucket)
            .key(self.object_key(document.id()))
            .content_type(document.content_type().media_type())
            .content_length(size)
            .if_none_match("*")
            .presigned(presigning(at, UPLOAD_EXPIRY)?)
            .await
            .map_err(storage_error)?;
        Ok(signed(&request, at, UPLOAD_EXPIRY))
    }

    pub(crate) async fn presign_download(
        &self,
        id: &SupportingDocumentId,
        at: DateTime<Utc>,
    ) -> Result<SignedRequest, StorageError> {
        let request = self
            .s3
            .get_object()
            .bucket(&self.documents_bucket)
            .key(self.object_key(id))
            .presigned(presigning(at, DOWNLOAD_EXPIRY)?)
            .await
            .map_err(storage_error)?;
        Ok(signed(&request, at, DOWNLOAD_EXPIRY))
    }

    /// The size and content type of the file of supporting document `id`, if
    /// it is stored.
    pub(crate) async fn head(
        &self,
        id: &SupportingDocumentId,
    ) -> Result<Option<StoredFile>, StorageError> {
        let output = self
            .s3
            .head_object()
            .bucket(&self.documents_bucket)
            .key(self.object_key(id))
            .send()
            .await;
        match output {
            Ok(output) => {
                let size = output
                    .content_length()
                    .and_then(|size| u64::try_from(size).ok())
                    .ok_or_else(|| StorageError {
                        message: format!("HeadObject gave no size for {}", self.object_key(id)),
                    })?;
                Ok(Some(StoredFile {
                    size,
                    media_type: output.content_type,
                }))
            }
            // The tenant role lacks s3:ListBucket, so S3 answers a missing
            // object with 403 rather than 404.
            Err(SdkError::ServiceError(error))
                if matches!(error.raw().status().as_u16(), 403 | 404) =>
            {
                Ok(None)
            }
            Err(error) => Err(storage_error(error)),
        }
    }
}

fn presigning(at: DateTime<Utc>, expiry: Duration) -> Result<PresigningConfig, StorageError> {
    PresigningConfig::builder()
        .start_time(at.into())
        .expires_in(expiry)
        .build()
        .map_err(storage_error)
}

fn signed(request: &PresignedRequest, at: DateTime<Utc>, expiry: Duration) -> SignedRequest {
    SignedRequest {
        url: request.uri().to_owned(),
        headers: signed_headers(request.uri(), request.headers()),
        expires_at: at + expiry,
    }
}

/// The headers the client must send: those the URL's `X-Amz-SignedHeaders`
/// names. The SDK also attaches unsigned ones, such as the `x-amzn-trace-id`
/// it copies from the Lambda environment, which the client must not send.
fn signed_headers<'a>(
    url: &str,
    headers: impl Iterator<Item = (&'a str, &'a str)>,
) -> Vec<(String, String)> {
    let signed = url
        .split_once('?')
        .into_iter()
        .flat_map(|(_, query)| query.split('&'))
        .find_map(|pair| pair.strip_prefix("X-Amz-SignedHeaders="))
        .unwrap_or_default();
    let signed: Vec<&str> = signed.split("%3B").collect();
    headers
        .filter(|(name, _)| signed.iter().any(|s| s.eq_ignore_ascii_case(name)))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use application::ports::{Books, CreateError, Stored, UpdateError};
    use aws_sdk_dynamodb::operation::get_item::GetItemOutput;
    use aws_sdk_dynamodb::operation::put_item::{PutItemError, PutItemOutput};
    use aws_sdk_dynamodb::operation::query::QueryOutput;
    use aws_sdk_dynamodb::operation::update_item::{UpdateItemError, UpdateItemOutput};
    use aws_sdk_dynamodb::types::error::ConditionalCheckFailedException;
    use aws_sdk_s3::operation::head_object::HeadObjectOutput;
    use aws_smithy_mocks::{Rule, mock};

    use super::*;
    use crate::tests::{TENANT_A, books, books_and_files, key};

    fn at() -> DateTime<Utc> {
        DateTime::from_timestamp(1_767_225_600, 0).unwrap()
    }

    fn receipt() -> LiveSupportingDocument {
        LiveSupportingDocument::new(
            SupportingDocumentId::new("d-1").unwrap(),
            "領収書.pdf".to_owned(),
            ContentType::Pdf,
            1_000,
            UserId::new("u-1").unwrap(),
            at(),
        )
        .unwrap()
    }

    /// The URL's host and path, and its query parameters as sent.
    fn parts(url: &str) -> (&str, HashMap<&str, &str>) {
        let (path, query) = url.split_once('?').unwrap();
        let query = query
            .split('&')
            .map(|pair| pair.split_once('=').unwrap_or((pair, "")))
            .collect();
        (path, query)
    }

    fn header<'a>(request: &'a SignedRequest, name: &str) -> Option<&'a str> {
        let mut values = request.headers.iter().filter(|(n, _)| n == name);
        let value = values.next().map(|(_, value)| value.as_str());
        assert!(values.next().is_none(), "{name} twice");
        value
    }

    #[tokio::test]
    async fn signs_a_put_of_exactly_the_asked_file_that_only_creates_its_object() {
        let books = books(&[]).await;

        let request = books.upload_request(&receipt(), at()).await.unwrap();

        let (path, query) = parts(&request.url);
        assert_eq!(
            path,
            format!("https://ledgy-dev-documents.s3.ap-northeast-1.amazonaws.com/{TENANT_A}/d-1")
        );
        assert_eq!(query["X-Amz-Expires"], "900");
        assert_eq!(query["X-Amz-Date"], "20260101T000000Z");
        assert_eq!(
            query["X-Amz-SignedHeaders"],
            "content-length%3Bcontent-type%3Bhost%3Bif-none-match"
        );
        assert!(
            query["X-Amz-Credential"].starts_with("ASIATENANT%2F"),
            "{}",
            request.url
        );
        assert_eq!(query["X-Amz-Security-Token"], "tenant-a-session");
        assert!(
            !query.keys().any(|name| name.contains("checksum")),
            "{}",
            request.url
        );
        assert_eq!(header(&request, "content-type"), Some("application/pdf"));
        assert_eq!(header(&request, "content-length"), Some("1000"));
        assert_eq!(header(&request, "if-none-match"), Some("*"));
        assert_eq!(request.headers.len(), 3);
        assert_eq!(
            request.expires_at,
            DateTime::from_timestamp(1_767_225_600 + 900, 0).unwrap()
        );
    }

    #[test]
    fn returns_only_the_headers_the_url_signs() {
        let url = "https://b.s3.amazonaws.com/t-1/d-1?X-Amz-Expires=900&X-Amz-SignedHeaders=content-length%3Bcontent-type%3Bhost%3Bif-none-match&X-Amz-Signature=abc";
        let headers = [
            ("content-type", "application/pdf"),
            ("x-amzn-trace-id", "Root=1-abc"),
            ("content-length", "35"),
            ("if-none-match", "*"),
        ];

        let kept = signed_headers(url, headers.into_iter());

        assert_eq!(
            kept,
            [
                ("content-type".to_owned(), "application/pdf".to_owned()),
                ("content-length".to_owned(), "35".to_owned()),
                ("if-none-match".to_owned(), "*".to_owned()),
            ]
        );
    }

    #[tokio::test]
    async fn signs_a_short_lived_get_of_the_tenants_object() {
        let books = books(&[]).await;

        let request = books.download_request(receipt().id(), at()).await.unwrap();

        let (path, query) = parts(&request.url);
        assert_eq!(
            path,
            format!("https://ledgy-dev-documents.s3.ap-northeast-1.amazonaws.com/{TENANT_A}/d-1")
        );
        assert_eq!(query["x-id"], "GetObject");
        assert_eq!(query["X-Amz-Expires"], "300");
        assert_eq!(query["X-Amz-SignedHeaders"], "host");
        assert_eq!(query["X-Amz-Security-Token"], "tenant-a-session");
        assert!(request.headers.is_empty(), "{:?}", request.headers);
        assert_eq!(
            request.expires_at,
            DateTime::from_timestamp(1_767_225_600 + 300, 0).unwrap()
        );
    }

    fn head() -> aws_smithy_mocks::RuleBuilder<
        aws_sdk_s3::operation::head_object::HeadObjectInput,
        HeadObjectOutput,
        aws_sdk_s3::operation::head_object::HeadObjectError,
    > {
        mock!(aws_sdk_s3::Client::head_object).match_requests(|req| {
            req.bucket() == Some("ledgy-dev-documents")
                && req.key() == Some(format!("{TENANT_A}/d-1").as_str())
        })
    }

    #[tokio::test]
    async fn reads_the_stored_files_size_and_type_and_none_when_s3_finds_no_object() {
        let status = |code| head().sequence().http_status(code, None).build();
        let s3: [&Rule; 4] = [
            &head().then_output(|| {
                HeadObjectOutput::builder()
                    .content_length(1_000)
                    .content_type("application/pdf")
                    .build()
            }),
            &status(403),
            &status(404),
            &status(400),
        ];
        let books = books_and_files(&[], &s3).await;
        let id = receipt().id().clone();

        assert_eq!(
            books.stored_file(&id).await,
            Ok(Some(StoredFile {
                size: 1_000,
                media_type: Some("application/pdf".to_owned())
            }))
        );
        assert_eq!(books.stored_file(&id).await, Ok(None));
        assert_eq!(books.stored_file(&id).await, Ok(None));
        assert!(books.stored_file(&id).await.is_err());
    }

    fn upload_attributes() -> Item {
        Item::from([
            ("file_name".to_owned(), s("領収書.pdf")),
            ("content_type".to_owned(), s("application/pdf")),
            ("size".to_owned(), AttributeValue::N("1000".to_owned())),
            ("uploaded_by".to_owned(), s("u-1")),
            ("uploaded_at".to_owned(), s("2026-01-01T00:00:00Z")),
        ])
    }

    fn stored(sk: &str, extra: &[(&str, AttributeValue)]) -> Item {
        let mut item = key(sk);
        item.extend(upload_attributes());
        item.extend(
            extra
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone())),
        );
        item
    }

    #[tokio::test]
    async fn puts_an_upload_and_its_registration_once_each() {
        let put = |expected: Item| {
            mock!(aws_sdk_dynamodb::Client::put_item).match_requests(move |req| {
                req.item() == Some(&expected)
                    && req.condition_expression() == Some("attribute_not_exists(sk)")
            })
        };
        let upload = stored("UP#d-1", &[]);
        let document = stored(
            "SD#d-1",
            &[
                ("refs", AttributeValue::N("0".to_owned())),
                ("deleted", AttributeValue::Bool(false)),
            ],
        );
        let books = books(&[
            &put(upload).then_output(|| PutItemOutput::builder().build()),
            &put(document.clone()).then_output(|| PutItemOutput::builder().build()),
            &put(document).then_error(|| {
                PutItemError::ConditionalCheckFailedException(
                    ConditionalCheckFailedException::builder().build(),
                )
            }),
        ])
        .await;

        assert_eq!(books.add_upload(&receipt()).await, Ok(()));
        assert_eq!(books.add_supporting_document(&receipt()).await, Ok(()));
        assert_eq!(
            books.add_supporting_document(&receipt()).await,
            Err(CreateError::Exists)
        );
    }

    #[tokio::test]
    async fn deletes_a_document_by_marking_it_only_while_it_is_live_and_unreferenced() {
        let update = || {
            mock!(aws_sdk_dynamodb::Client::update_item).match_requests(|req| {
                let values = req.expression_attribute_values().unwrap();
                req.key() == Some(&key("SD#d-1"))
                    && req.update_expression() == Some("SET deleted = :true")
                    && req.condition_expression() == Some("deleted = :false AND refs = :zero")
                    && values[":true"] == AttributeValue::Bool(true)
                    && values[":false"] == AttributeValue::Bool(false)
                    && values[":zero"] == AttributeValue::N("0".to_owned())
            })
        };
        let books = books(&[
            &update().then_output(|| UpdateItemOutput::builder().build()),
            &update().then_error(|| {
                UpdateItemError::ConditionalCheckFailedException(
                    ConditionalCheckFailedException::builder().build(),
                )
            }),
        ])
        .await;

        assert_eq!(books.delete_supporting_document(&receipt()).await, Ok(()));
        assert_eq!(
            books.delete_supporting_document(&receipt()).await,
            Err(UpdateError::Conflict)
        );
    }

    #[tokio::test]
    async fn reads_back_uploads_and_documents_deleted_or_not() {
        let get = |sk: &'static str, item: Item| {
            mock!(aws_sdk_dynamodb::Client::get_item)
                .match_requests(move |req| req.key() == Some(&key(sk)))
                .then_output(move || {
                    GetItemOutput::builder()
                        .set_item(Some(item.clone()))
                        .build()
                })
        };
        let referenced = stored(
            "SD#d-1",
            &[
                ("refs", AttributeValue::N("2".to_owned())),
                ("deleted", AttributeValue::Bool(false)),
            ],
        );
        let deleted = stored(
            "SD#d-2",
            &[
                ("refs", AttributeValue::N("0".to_owned())),
                ("deleted", AttributeValue::Bool(true)),
            ],
        );
        let listed = vec![referenced.clone(), deleted];
        let books = books(&[
            &get("UP#d-1", stored("UP#d-1", &[])),
            &get("SD#d-1", referenced),
            &mock!(aws_sdk_dynamodb::Client::query)
                .match_requests(|req| {
                    req.expression_attribute_values().unwrap()[":prefix"] == s("SD#")
                })
                .then_output(move || {
                    QueryOutput::builder()
                        .set_items(Some(listed.clone()))
                        .build()
                }),
        ])
        .await;
        let id = receipt().id().clone();

        assert_eq!(books.upload(&id).await, Ok(Some(receipt())));
        assert_eq!(
            books.supporting_document(&id).await,
            Ok(Some(Stored {
                value: SupportingDocument::Live(receipt()),
                in_use: true
            }))
        );
        assert_eq!(books.supporting_documents().await, Ok(vec![receipt()]));
    }
}
