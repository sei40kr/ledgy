mod account_titles;
mod documents;
mod fiscal_years;
mod fixed_assets;
mod item;
mod own;
mod tenants;
mod transactions;

pub use tenants::CognitoTenantDirectory;

use application::ports::{
    AddError, Books, CreateError, DepreciationEntry, FiscalYearCreation, FixedAssetRegisterWrite,
    Ledger, OwnItem, OwnItems, RenameError, SignedRequest, StorageError, Stored, StoredFile,
    SystemTransactionWrite, TransactionPage, TransactionQuery, TransactionWrite, UpdateError,
    WriteError,
};
use application::principal::TenantAccess;
use aws_sdk_dynamodb::config::Credentials;
use aws_sdk_dynamodb::error::{BuildError, DisplayErrorContext};
use aws_sdk_dynamodb::types::{AttributeValue, ConditionCheck, Put, TransactWriteItem, Update};
use aws_sdk_sts::types::Tag as SessionTag;
use aws_types::SdkConfig;
use chrono::{DateTime, Utc};
use domain::account_title::AccountTitle;
use domain::concurrency::Versioned;
use domain::fiscal_year::{FiscalYear, OpenFiscalYear};
use domain::fixed_asset::FixedAssetRegister;
use domain::ids::{
    AccountTitleId, FiscalYearId, PartnerId, SupportingDocumentId, TagId, TenantId, TransactionId,
    UserId,
};
use domain::monthly_summary::MonthlySummary;
use domain::partner::Partner;
use domain::supporting_document::{LiveSupportingDocument, SupportingDocument};
use domain::tag::Tag;
use domain::transaction::{Revision, SystemTransaction, SystemTransactionSource, Transaction};

use crate::item::{Item, number, s, unchanged};
use crate::own::{ACCOUNT_TITLES, PARTNERS, TAGS};
use crate::transactions::{Action, system_transaction_id};

/// Opens a tenant's books by assuming the tenant role with a `tenant_id`
/// session tag, so IAM limits every access to that tenant's partition and to
/// its prefix of the documents bucket.
pub struct DynamoDbLedger {
    sts: aws_sdk_sts::Client,
    dynamodb: aws_sdk_dynamodb::Config,
    s3: aws_sdk_s3::Config,
    tenant_role_arn: String,
    table_name: String,
    documents_bucket: String,
}

/// One tenant's books, read and written only with the tenant role's
/// credentials.
pub struct DynamoDbBooks {
    dynamodb: aws_sdk_dynamodb::Client,
    s3: aws_sdk_s3::Client,
    table_name: String,
    documents_bucket: String,
    tenant_id: TenantId,
}

impl DynamoDbLedger {
    pub fn new(
        config: &SdkConfig,
        tenant_role_arn: String,
        table_name: String,
        documents_bucket: String,
    ) -> Self {
        Self {
            sts: aws_sdk_sts::Client::new(config),
            dynamodb: aws_sdk_dynamodb::Config::new(config),
            s3: aws_sdk_s3::Config::new(config),
            tenant_role_arn,
            table_name,
            documents_bucket,
        }
    }
}

impl Ledger for DynamoDbLedger {
    type Books = DynamoDbBooks;

    async fn open(&self, access: &TenantAccess) -> Result<DynamoDbBooks, StorageError> {
        let tag = SessionTag::builder()
            .key("tenant_id")
            .value(access.tenant_id().as_str())
            .build()
            .map_err(storage_error)?;
        let output = self
            .sts
            .assume_role()
            .role_arn(&self.tenant_role_arn)
            .role_session_name(session_name(access.user_id()))
            .tags(tag)
            .send()
            .await
            .map_err(storage_error)?;
        let credentials = output.credentials().ok_or_else(|| StorageError {
            message: "AssumeRole returned no credentials".to_owned(),
        })?;
        let credentials = Credentials::new(
            credentials.access_key_id(),
            credentials.secret_access_key(),
            Some(credentials.session_token().to_owned()),
            None,
            "tenant-role",
        );
        let dynamodb = self
            .dynamodb
            .to_builder()
            .credentials_provider(credentials.clone())
            .build();
        let s3 = self
            .s3
            .to_builder()
            .credentials_provider(credentials)
            .build();
        Ok(DynamoDbBooks {
            dynamodb: aws_sdk_dynamodb::Client::from_conf(dynamodb),
            s3: aws_sdk_s3::Client::from_conf(s3),
            table_name: self.table_name.clone(),
            documents_bucket: self.documents_bucket.clone(),
            tenant_id: access.tenant_id().clone(),
        })
    }
}

impl Books for DynamoDbBooks {
    async fn create_fiscal_year(
        &self,
        creation: &FiscalYearCreation,
    ) -> Result<OpenFiscalYear, WriteError> {
        self.apply(self.creation_actions(creation)).await?;
        let year = creation.depreciation_entry.year.clone();
        let stored = year.version().next();
        Ok(year.at_version(stored))
    }

    async fn fiscal_years(&self) -> Result<Vec<FiscalYear>, StorageError> {
        let items = self.query(fiscal_years::PREFIX).await?;
        items.iter().map(fiscal_years::parse).collect()
    }

    async fn fiscal_year(&self, id: &FiscalYearId) -> Result<Option<FiscalYear>, StorageError> {
        let item = self.get(fiscal_years::sk(id)).await?;
        item.as_ref().map(fiscal_years::parse).transpose()
    }

    async fn update_fiscal_year(&self, updated: &FiscalYear) -> Result<FiscalYear, UpdateError> {
        let put = self
            .year_put(updated)
            .map_err(|error| UpdateError::Storage(storage_error(error)))?;
        self.update_if_unchanged(put).await?;
        Ok(updated.clone().at_version(updated.version().next()))
    }

    async fn update_household_apportionments(
        &self,
        updated: &OpenFiscalYear,
        write: &SystemTransactionWrite,
    ) -> Result<(), UpdateError> {
        let written = async {
            let change = self.system_change_as_read(write).await?;
            let actions = || {
                let put = self.year_put(&updated.clone().into())?;
                let mut actions = vec![(put, Some(WriteError::Conflict))];
                actions.extend(self.system_actions(&[], &[change], &write.summaries)?);
                Ok(actions)
            };
            self.apply(actions()).await
        };
        written.await.map_err(|error| match error {
            WriteError::Storage(error) => UpdateError::Storage(error),
            WriteError::TooLarge => UpdateError::Storage(StorageError {
                message: "the household apportionments take too many actions".to_owned(),
            }),
            WriteError::Exists
            | WriteError::Stale
            | WriteError::FiscalYearChanged(_)
            | WriteError::AccountTitleDeleted(_)
            | WriteError::PartnerDeleted(_)
            | WriteError::TagDeleted(_)
            | WriteError::SupportingDocumentDeleted(_)
            | WriteError::Conflict => UpdateError::Conflict,
        })
    }

    async fn account_titles(&self) -> Result<Vec<AccountTitle>, StorageError> {
        self.live(&ACCOUNT_TITLES, account_titles::parse).await
    }

    async fn account_title(
        &self,
        id: &AccountTitleId,
    ) -> Result<Option<Stored<AccountTitle>>, StorageError> {
        let id = id.to_string();
        self.find(&ACCOUNT_TITLES, &id, account_titles::parse).await
    }

    async fn add_account_title(&self, account_title: &AccountTitle) -> Result<(), AddError> {
        let id = account_title.id().to_string();
        let attributes = account_titles::attributes(account_title);
        self.add(&ACCOUNT_TITLES, &id, account_title.name(), attributes)
            .await
    }

    async fn rename_account_title(
        &self,
        read: &AccountTitle,
        renamed: &AccountTitle,
    ) -> Result<(), RenameError> {
        let id = read.id().to_string();
        self.rename(&ACCOUNT_TITLES, &id, read.name(), renamed.name())
            .await
    }

    async fn delete_account_title(&self, read: &AccountTitle) -> Result<(), UpdateError> {
        let id = read.id().to_string();
        self.delete(&ACCOUNT_TITLES, &id, read.name()).await
    }

    async fn partners(&self) -> Result<Vec<Partner>, StorageError> {
        self.live(&PARTNERS, own::partner).await
    }

    async fn partner(&self, id: &PartnerId) -> Result<Option<Stored<Partner>>, StorageError> {
        self.find(&PARTNERS, id.as_str(), own::partner).await
    }

    async fn add_partner(&self, partner: &Partner) -> Result<(), AddError> {
        let (id, name) = (partner.id.as_str(), partner.name.as_str());
        self.add(&PARTNERS, id, name, Item::new()).await
    }

    async fn rename_partner(&self, read: &Partner, renamed: &Partner) -> Result<(), RenameError> {
        let (old, new) = (read.name.as_str(), renamed.name.as_str());
        self.rename(&PARTNERS, read.id.as_str(), old, new).await
    }

    async fn delete_partner(&self, read: &Partner) -> Result<(), UpdateError> {
        let (id, name) = (read.id.as_str(), read.name.as_str());
        self.delete(&PARTNERS, id, name).await
    }

    async fn tags(&self) -> Result<Vec<Tag>, StorageError> {
        self.live(&TAGS, own::tag).await
    }

    async fn tag(&self, id: &TagId) -> Result<Option<Stored<Tag>>, StorageError> {
        self.find(&TAGS, id.as_str(), own::tag).await
    }

    async fn add_tag(&self, tag: &Tag) -> Result<(), AddError> {
        let (id, name) = (tag.id.as_str(), tag.name.as_str());
        self.add(&TAGS, id, name, Item::new()).await
    }

    async fn rename_tag(&self, read: &Tag, renamed: &Tag) -> Result<(), RenameError> {
        let (old, new) = (read.name.as_str(), renamed.name.as_str());
        self.rename(&TAGS, read.id.as_str(), old, new).await
    }

    async fn delete_tag(&self, read: &Tag) -> Result<(), UpdateError> {
        let (id, name) = (read.id.as_str(), read.name.as_str());
        self.delete(&TAGS, id, name).await
    }

    async fn account_titles_including_deleted(
        &self,
    ) -> Result<Vec<OwnItem<AccountTitle>>, StorageError> {
        self.every(&ACCOUNT_TITLES, account_titles::parse).await
    }

    async fn partners_including_deleted(&self) -> Result<Vec<OwnItem<Partner>>, StorageError> {
        self.every(&PARTNERS, own::partner).await
    }

    async fn tags_including_deleted(&self) -> Result<Vec<OwnItem<Tag>>, StorageError> {
        self.every(&TAGS, own::tag).await
    }

    async fn supporting_documents_including_deleted(
        &self,
    ) -> Result<Vec<SupportingDocument>, StorageError> {
        let items = self.query(documents::PREFIX).await?;
        items.iter().map(documents::document).collect()
    }

    async fn own_items(&self) -> Result<OwnItems, StorageError> {
        Ok(OwnItems {
            account_titles: self.account_titles_including_deleted().await?,
            partners: self.partners_including_deleted().await?,
            tags: self.tags_including_deleted().await?,
            supporting_documents: self.supporting_documents_including_deleted().await?,
        })
    }

    async fn transaction(&self, id: &TransactionId) -> Result<Option<Transaction>, StorageError> {
        let item = self.get(transactions::sk(id)).await?;
        item.as_ref().map_or(Ok(None), transactions::transaction)
    }

    async fn revisions(&self, id: &TransactionId) -> Result<Vec<Revision>, StorageError> {
        let items = self.query(&transactions::revisions_prefix(id)).await?;
        items.iter().map(transactions::revision).collect()
    }

    async fn live_transactions(
        &self,
        query: &TransactionQuery,
    ) -> Result<TransactionPage, StorageError> {
        self.live_page(query).await
    }

    async fn monthly_summaries(&self) -> Result<Vec<MonthlySummary>, StorageError> {
        let items = self.query(transactions::SUMMARIES_PREFIX).await?;
        items.iter().map(transactions::summary).collect()
    }

    async fn write_transaction(&self, write: &TransactionWrite) -> Result<(), WriteError> {
        self.write(write).await
    }

    async fn system_transaction(
        &self,
        year: &FiscalYearId,
        source: &SystemTransactionSource,
    ) -> Result<Option<SystemTransaction>, StorageError> {
        let id = system_transaction_id(&self.tenant_id, year, source);
        Ok(self.stored_system_transaction(&id).await?.live(id))
    }

    async fn fixed_assets(&self) -> Result<FixedAssetRegister, StorageError> {
        self.register().await
    }

    async fn write_fixed_asset_register(
        &self,
        write: &FixedAssetRegisterWrite,
    ) -> Result<(), WriteError> {
        self.write_register(write).await
    }

    async fn add_upload(&self, document: &LiveSupportingDocument) -> Result<(), CreateError> {
        self.put_new(self.upload_item(document)).await
    }

    async fn upload(
        &self,
        id: &SupportingDocumentId,
    ) -> Result<Option<LiveSupportingDocument>, StorageError> {
        let item = self.get(documents::upload_sk(id)).await?;
        item.as_ref().map(documents::live).transpose()
    }

    async fn upload_request(
        &self,
        document: &LiveSupportingDocument,
        at: DateTime<Utc>,
    ) -> Result<SignedRequest, StorageError> {
        self.presign_upload(document, at).await
    }

    async fn stored_file(
        &self,
        id: &SupportingDocumentId,
    ) -> Result<Option<StoredFile>, StorageError> {
        self.head(id).await
    }

    async fn add_supporting_document(
        &self,
        document: &LiveSupportingDocument,
    ) -> Result<(), CreateError> {
        self.put_new(self.document_item(document)).await
    }

    async fn supporting_documents(&self) -> Result<Vec<LiveSupportingDocument>, StorageError> {
        let mut live = Vec::new();
        for item in self.query(documents::PREFIX).await? {
            if let SupportingDocument::Live(document) = documents::document(&item)? {
                live.push(document);
            }
        }
        Ok(live)
    }

    async fn supporting_document(
        &self,
        id: &SupportingDocumentId,
    ) -> Result<Option<Stored<SupportingDocument>>, StorageError> {
        let Some(item) = self.get(documents::sk(id)).await? else {
            return Ok(None);
        };
        Ok(Some(Stored {
            value: documents::document(&item)?,
            in_use: number::<u64>(&item, "refs")? > 0,
        }))
    }

    async fn delete_supporting_document(
        &self,
        read: &LiveSupportingDocument,
    ) -> Result<(), UpdateError> {
        let update = Update::builder()
            .table_name(&self.table_name)
            .set_key(Some(self.key(documents::sk(read.id()))))
            .update_expression("SET deleted = :true")
            .condition_expression("deleted = :false AND refs = :zero")
            .expression_attribute_values(":true", AttributeValue::Bool(true))
            .expression_attribute_values(":false", AttributeValue::Bool(false))
            .expression_attribute_values(":zero", AttributeValue::N("0".to_owned()))
            .build()
            .map_err(|error| UpdateError::Storage(storage_error(error)))?;
        self.update_if_unchanged(TransactWriteItem::builder().update(update).build())
            .await
    }

    async fn download_request(
        &self,
        id: &SupportingDocumentId,
        at: DateTime<Utc>,
    ) -> Result<SignedRequest, StorageError> {
        self.presign_download(id, at).await
    }
}

impl DynamoDbBooks {
    fn key(&self, sk: String) -> Item {
        Item::from([
            ("tenant_id".to_owned(), s(self.tenant_id.as_str())),
            ("sk".to_owned(), s(sk)),
        ])
    }

    fn creation_actions(&self, creation: &FiscalYearCreation) -> Result<Vec<Action>, BuildError> {
        let DepreciationEntry { year, content } = &creation.depreciation_entry;
        let item = fiscal_years::item(&self.tenant_id, &year.clone().into());
        let mut actions = vec![(self.put_if_absent(item)?, None)];
        for claim in fiscal_years::month_claims(&self.tenant_id, year) {
            actions.push((self.put_if_absent(claim)?, Some(WriteError::Exists)));
        }
        actions.push(self.next_register_version(&creation.register)?);
        let source = SystemTransactionSource::Depreciation;
        let content = content.as_ref();
        let change = content.map(|content| self.first_system_change(year.id(), &source, content));
        actions.extend(self.system_actions(&[], change.as_slice(), &[])?);
        Ok(actions)
    }

    fn put_if_absent(&self, item: Item) -> Result<TransactWriteItem, BuildError> {
        let put = Put::builder()
            .table_name(&self.table_name)
            .set_item(Some(item))
            .condition_expression("attribute_not_exists(sk)")
            .build()?;
        Ok(TransactWriteItem::builder().put(put).build())
    }

    /// Puts `item` only if the tenant has no item with its sort key.
    ///
    /// A conflict with a write in progress is a storage error, not
    /// [`CreateError::Exists`]: that write may yet fail and leave no item.
    async fn put_new(&self, item: Item) -> Result<(), CreateError> {
        let put = self
            .put_if_absent(item)
            .map_err(|error| CreateError::Storage(storage_error(error)))?;
        self.transact(vec![put]).await.map_err(|error| {
            if own::condition_failed(&error, 0) {
                CreateError::Exists
            } else {
                CreateError::Storage(storage_error(error))
            }
        })
    }

    fn year_put(&self, updated: &FiscalYear) -> Result<TransactWriteItem, BuildError> {
        let item = fiscal_years::item(&self.tenant_id, updated);
        let (condition, values) = unchanged(updated);
        let put = Put::builder()
            .table_name(&self.table_name)
            .set_item(Some(item))
            .condition_expression(condition)
            .set_expression_attribute_values(values)
            .build()?;
        Ok(TransactWriteItem::builder().put(put).build())
    }

    fn year_unchanged(&self, year: &OpenFiscalYear) -> Result<TransactWriteItem, BuildError> {
        let (condition, values) = unchanged(year);
        let check = ConditionCheck::builder()
            .table_name(&self.table_name)
            .set_key(Some(self.key(fiscal_years::sk(year.id()))))
            .condition_expression(condition)
            .set_expression_attribute_values(values)
            .build()?;
        Ok(TransactWriteItem::builder().condition_check(check).build())
    }

    async fn update_if_unchanged(&self, action: TransactWriteItem) -> Result<(), UpdateError> {
        self.transact(vec![action]).await.map_err(|error| {
            if own::condition_failed(&error, 0) || own::conflicted(&error, 0) {
                UpdateError::Conflict
            } else {
                UpdateError::Storage(storage_error(error))
            }
        })
    }

    /// The item with sort key `sk`, read strongly consistent so a request
    /// sees every write that returned before it.
    async fn get(&self, sk: String) -> Result<Option<Item>, StorageError> {
        let output = self
            .dynamodb
            .get_item()
            .table_name(&self.table_name)
            .set_key(Some(self.key(sk)))
            .consistent_read(true)
            .send()
            .await
            .map_err(storage_error)?;
        Ok(output.item)
    }

    /// Every item whose sort key starts with `prefix`, across every page.
    async fn query(&self, prefix: &str) -> Result<Vec<Item>, StorageError> {
        let mut items = Vec::new();
        let mut start = None;
        loop {
            let output = self
                .dynamodb
                .query()
                .table_name(&self.table_name)
                .key_condition_expression("tenant_id = :tenant_id AND begins_with(sk, :prefix)")
                .expression_attribute_values(":tenant_id", s(self.tenant_id.as_str()))
                .expression_attribute_values(":prefix", s(prefix))
                .consistent_read(true)
                .set_exclusive_start_key(start)
                .send()
                .await
                .map_err(storage_error)?;
            items.extend(output.items.unwrap_or_default());
            start = output.last_evaluated_key;
            if start.is_none() {
                return Ok(items);
            }
        }
    }
}

/// The STS role session name for a user, which CloudTrail records: the user ID
/// with every character outside `[\w+=,.@-]` replaced by `-`, cut to 64
/// characters, and padded with `-` to the minimum of 2.
fn session_name(user_id: &UserId) -> String {
    let mut name: String = user_id
        .as_str()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "_+=,.@-".contains(c) {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    if name.len() < 2 {
        name.push('-');
    }
    name
}

/// Keeps the whole error chain, which a plain `Display` of an SDK error drops.
fn storage_error(error: impl std::error::Error) -> StorageError {
    StorageError {
        message: DisplayErrorContext(error).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::sync::{Arc, Mutex};

    use application::principal::Principal;
    use aws_sdk_dynamodb::config::interceptors::BeforeTransmitInterceptorContextRef;
    use aws_sdk_dynamodb::config::{ConfigBag, Intercept, RuntimeComponents};
    use aws_sdk_dynamodb::error::BoxError;
    use aws_sdk_dynamodb::operation::get_item::GetItemOutput;
    use aws_sdk_dynamodb::operation::query::QueryOutput;
    use aws_sdk_dynamodb::operation::transact_write_items::{
        TransactWriteItemsError, TransactWriteItemsInput, TransactWriteItemsOutput,
    };
    use aws_sdk_dynamodb::types::CancellationReason;
    use aws_sdk_dynamodb::types::error::{ResourceNotFoundException, TransactionCanceledException};
    use aws_sdk_sts::error::ErrorMetadata;
    use aws_sdk_sts::operation::assume_role::{AssumeRoleError, AssumeRoleOutput};
    use aws_smithy_mocks::{
        MockResponseInterceptor, Rule, RuleBuilder, RuleMode, create_mock_http_client, mock,
        mock_client,
    };
    use chrono::DateTime;
    use chrono::NaiveDate;
    use domain::account_title::{Category, TaxCategory};
    use domain::fiscal_year::{ConsumptionTaxMethod, Period};
    use domain::ids::AccountTitleIdSuffix;
    use domain::name::Name;
    use domain::supporting_document::ContentType;

    use application::ports::OwnItem;
    use domain::concurrency::ConcurrencyVersion;

    use super::*;

    /// Two tenants, each a UUID as a tenant ID must be.
    pub(crate) const TENANT_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    pub(crate) const TENANT_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

    const ROLE_ARN: &str = "arn:aws:iam::123456789012:role/ledgy-dev-tenant";

    pub(crate) fn year_id(year: i32) -> FiscalYearId {
        FiscalYearId::new(format!("00000000-0000-4000-8000-{year:012}")).unwrap()
    }

    pub(crate) fn year_sk(year: i32) -> String {
        fiscal_years::sk(&year_id(year))
    }

    pub(crate) fn calendar_year(year: i32) -> Period {
        let day = |month, day| NaiveDate::from_ymd_opt(year, month, day).unwrap();
        Period::new(day(1, 1), day(12, 31)).unwrap()
    }

    /// Fiscal year [`year_id`]`(year)` over [`calendar_year`]`(year)`, open.
    pub(crate) fn year(year: i32, method: ConsumptionTaxMethod) -> OpenFiscalYear {
        OpenFiscalYear::new(year_id(year), calendar_year(year), method)
    }

    #[test]
    fn derives_a_session_name_sts_accepts_from_any_user_id() {
        let name = |id: &str| session_name(&UserId::new(id).unwrap());

        let sub = "8a6f2c1e-3b4d-4e5f-9a0b-1c2d3e4f5a6b";
        assert_eq!(name(sub), sub);
        assert_eq!(name("a_b+c=d,e.f@g-h"), "a_b+c=d,e.f@g-h");
        assert_eq!(name("a b/c:dé"), "a-b-c-d-");
        assert_eq!(name(&"x".repeat(100)), "x".repeat(64));
        assert_eq!(name("x"), "x-");
    }

    /// Records the session token each DynamoDB request is signed with.
    #[derive(Debug, Clone, Default)]
    struct SessionTokens(Arc<Mutex<Vec<String>>>);

    impl Intercept for SessionTokens {
        fn name(&self) -> &'static str {
            "SessionTokens"
        }

        fn read_after_signing(
            &self,
            context: &BeforeTransmitInterceptorContextRef<'_>,
            _: &RuntimeComponents,
            _: &mut ConfigBag,
        ) -> Result<(), BoxError> {
            let token = context.request().headers().get("x-amz-security-token");
            self.0
                .lock()
                .unwrap()
                .push(token.unwrap_or_default().to_owned());
            Ok(())
        }
    }

    /// A ledger whose STS calls answer `assume_roles`, whose DynamoDB calls
    /// answer `dynamodb`, and whose S3 calls answer `s3`, each in order.
    fn ledger(
        assume_roles: &[&Rule],
        dynamodb: &[&Rule],
        s3: &[&Rule],
        tokens: &SessionTokens,
    ) -> DynamoDbLedger {
        let sequence = |rules: &[&Rule]| {
            let mocks = MockResponseInterceptor::new().rule_mode(RuleMode::Sequential);
            rules
                .iter()
                .fold(mocks, |mocks, rule| mocks.with_rule(rule))
        };
        DynamoDbLedger {
            sts: mock_client!(aws_sdk_sts, assume_roles),
            // Not the test defaults, which give every call the same
            // ClientRequestToken.
            dynamodb: aws_sdk_dynamodb::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_dynamodb::config::Region::new("ap-northeast-1"))
                .http_client(create_mock_http_client())
                .interceptor(sequence(dynamodb))
                .interceptor(tokens.clone())
                .build(),
            s3: aws_sdk_s3::Config::builder()
                .with_test_defaults_v2()
                .region(aws_sdk_s3::config::Region::new("ap-northeast-1"))
                .http_client(create_mock_http_client())
                // Presigning sends nothing, so it matches no rule.
                .interceptor(sequence(s3).allow_passthrough())
                .build(),
            tenant_role_arn: ROLE_ARN.to_owned(),
            table_name: "ledgy-dev".to_owned(),
            documents_bucket: "ledgy-dev-documents".to_owned(),
        }
    }

    /// AssumeRole on the tenant role, tagged with `tenant_id`, answered with
    /// credentials whose session token is `token`.
    fn assume_tenant_role(tenant_id: &'static str, token: &'static str) -> Rule {
        mock!(aws_sdk_sts::Client::assume_role)
            .match_requests(move |req| {
                req.role_arn() == Some(ROLE_ARN)
                    && req.role_session_name() == Some("u-1")
                    && req.tags().len() == 1
                    && req.tags()[0].key() == "tenant_id"
                    && req.tags()[0].value() == tenant_id
            })
            .then_output(move || {
                AssumeRoleOutput::builder()
                    .credentials(
                        aws_sdk_sts::types::Credentials::builder()
                            .access_key_id("ASIATENANT")
                            .secret_access_key("secret")
                            .session_token(token)
                            .expiration(aws_sdk_sts::primitives::DateTime::from_secs(0))
                            .build()
                            .unwrap(),
                    )
                    .build()
            })
    }

    /// The creation of `id` in books whose register was never written.
    fn creation(id: i32) -> FiscalYearCreation {
        FiscalYearCreation {
            register: FixedAssetRegister {
                version: ConcurrencyVersion::UNVERSIONED,
                assets: Vec::new(),
            },
            depreciation_entry: DepreciationEntry {
                year: year(id, ConsumptionTaxMethod::Exempt),
                content: None,
            },
        }
    }

    fn access(tenant_id: &str) -> TenantAccess {
        let tenant_id = TenantId::new(tenant_id).unwrap();
        Principal::new(UserId::new("u-1").unwrap(), vec![tenant_id.clone()])
            .require_member(&tenant_id)
            .unwrap()
    }

    #[tokio::test]
    async fn creates_a_year_and_claims_each_month_of_its_period_in_one_transaction() {
        let tokens = SessionTokens::default();
        let sent = Transactions::default();
        let ledger = ledger(
            &[&assume_tenant_role(TENANT_A, "tenant-a-session")],
            &[&transact(&sent).then_output(committed)],
            &[],
            &tokens,
        );
        let books = ledger.open(&access(TENANT_A)).await.unwrap();
        let year = creation(2026);

        assert!(books.create_fiscal_year(&year).await.is_ok());

        let sent = sent.lock().unwrap();
        let puts: Vec<_> = sent[0][..13]
            .iter()
            .map(|action| action.put().unwrap())
            .collect();
        let claims: Vec<Item> = (1..=12)
            .map(|month| {
                let mut claim = key(&format!("FYM#2026-{month:02}"));
                claim.insert("fiscal_year_id".to_owned(), s(year_id(2026).as_str()));
                claim
            })
            .collect();
        assert_eq!(
            puts[0].item(),
            &item_left_by_writing(&year.depreciation_entry.year.into())
        );
        assert_eq!(
            puts[1..]
                .iter()
                .map(|put| put.item().clone())
                .collect::<Vec<_>>(),
            claims
        );
        for put in puts {
            assert_eq!(put.table_name(), "ledgy-dev");
            assert_eq!(put.condition_expression(), Some("attribute_not_exists(sk)"));
        }
        assert_eq!(*tokens.0.lock().unwrap(), ["tenant-a-session"]);
    }

    #[tokio::test]
    async fn refuses_a_year_when_another_claims_one_of_its_months() {
        let sent = Transactions::default();
        let books = books(&[
            &transact(&sent).then_error(canceled(&["None", "None", "ConditionalCheckFailed"])),
            &transact(&sent).then_error(canceled(&["ConditionalCheckFailed", "None"])),
        ])
        .await;
        let year = creation(2026);

        let overlapping = books.create_fiscal_year(&year).await;
        let id_taken = books.create_fiscal_year(&year).await;

        assert_eq!(overlapping, Err(WriteError::Exists));
        assert!(
            matches!(id_taken, Err(WriteError::Storage(_))),
            "{id_taken:?}"
        );
    }

    #[tokio::test]
    async fn writes_each_tenant_with_its_own_credentials() {
        let tokens = SessionTokens::default();
        let sent = Transactions::default();
        let ledger = ledger(
            &[
                &assume_tenant_role(TENANT_A, "tenant-a-session"),
                &assume_tenant_role(TENANT_B, "tenant-b-session"),
            ],
            &[
                &transact(&sent).then_output(committed),
                &transact(&sent).then_output(committed),
            ],
            &[],
            &tokens,
        );
        let year = creation(2026);

        for tenant_id in [TENANT_A, TENANT_B] {
            let books = ledger.open(&access(tenant_id)).await.unwrap();
            assert!(books.create_fiscal_year(&year).await.is_ok());
        }

        let partitions: Vec<_> = sent
            .lock()
            .unwrap()
            .iter()
            .map(|actions| actions[0].put().unwrap().item()["tenant_id"].clone())
            .collect();
        assert_eq!(partitions, [s(TENANT_A), s(TENANT_B)]);
        assert_eq!(
            *tokens.0.lock().unwrap(),
            ["tenant-a-session", "tenant-b-session"]
        );
    }

    #[tokio::test]
    async fn reports_any_other_failure_with_its_cause() {
        let denied = mock!(aws_sdk_sts::Client::assume_role).then_error(|| {
            AssumeRoleError::generic(
                ErrorMetadata::builder()
                    .code("AccessDenied")
                    .message("not authorized to perform sts:TagSession")
                    .build(),
            )
        });
        let ledger_denied = ledger(&[&denied], &[], &[], &SessionTokens::default());
        let Err(error) = ledger_denied.open(&access(TENANT_A)).await else {
            panic!("AssumeRole was denied, so opening must fail");
        };
        assert!(
            error
                .message
                .contains("not authorized to perform sts:TagSession"),
            "{}",
            error.message
        );

        let missing = mock!(aws_sdk_dynamodb::Client::transact_write_items).then_error(|| {
            TransactWriteItemsError::ResourceNotFoundException(
                ResourceNotFoundException::builder()
                    .message("Requested resource not found")
                    .build(),
            )
        });
        let ledger = ledger(
            &[&assume_tenant_role(TENANT_A, "tenant-a-session")],
            &[&missing],
            &[],
            &SessionTokens::default(),
        );
        let books = ledger.open(&access(TENANT_A)).await.unwrap();
        match books.create_fiscal_year(&creation(2026)).await {
            Err(WriteError::Storage(error)) => assert!(
                error.message.contains("Requested resource not found"),
                "{}",
                error.message
            ),
            other => panic!("expected a storage error, got {other:?}"),
        }
    }

    pub(crate) async fn books(dynamodb: &[&Rule]) -> DynamoDbBooks {
        books_and_files(dynamodb, &[]).await
    }

    /// Tenant `TENANT_A`'s books, whose S3 calls answer `s3`.
    pub(crate) async fn books_and_files(dynamodb: &[&Rule], s3: &[&Rule]) -> DynamoDbBooks {
        let ledger = ledger(
            &[&assume_tenant_role(TENANT_A, "tenant-a-session")],
            dynamodb,
            s3,
            &SessionTokens::default(),
        );
        ledger.open(&access(TENANT_A)).await.unwrap()
    }

    fn at_version(year: impl Into<FiscalYear>, version: u64) -> FiscalYear {
        year.into().at_version(ConcurrencyVersion::new(version))
    }

    fn item_left_by_writing(year: &FiscalYear) -> Item {
        fiscal_years::item(&TenantId::new(TENANT_A).unwrap(), year)
    }

    #[tokio::test]
    async fn reads_one_year_by_its_key_and_none_when_absent() {
        let year = year(2026, ConsumptionTaxMethod::General);
        let item = item_left_by_writing(&at_version(year.clone(), 1));
        let stored = at_version(year, 2);
        let get = |sk: &'static str| {
            mock!(aws_sdk_dynamodb::Client::get_item).match_requests(move |req| {
                req.consistent_read() == Some(true)
                    && req.key()
                        == Some(&Item::from([
                            ("tenant_id".to_owned(), s(TENANT_A)),
                            ("sk".to_owned(), s(sk)),
                        ]))
            })
        };
        let books = books(&[
            &get("FY#00000000-0000-4000-8000-000000002026").then_output(move || {
                GetItemOutput::builder()
                    .set_item(Some(item.clone()))
                    .build()
            }),
            &get("FY#00000000-0000-4000-8000-000000002025")
                .then_output(|| GetItemOutput::builder().build()),
        ])
        .await;

        assert_eq!(books.fiscal_year(&year_id(2026)).await, Ok(Some(stored)));
        assert_eq!(books.fiscal_year(&year_id(2025)).await, Ok(None));
    }

    #[tokio::test]
    async fn lists_years_across_every_page() {
        let years: Vec<_> = (2024..=2026)
            .map(|id| at_version(year(id, ConsumptionTaxMethod::Exempt), 1))
            .collect();
        let items: Vec<Item> = years
            .iter()
            .map(|year| item_left_by_writing(&at_version(year.clone(), 0)))
            .collect();
        let first_page = items[..2].to_vec();
        let last_page = items[2..].to_vec();
        let last_key = Item::from([
            ("tenant_id".to_owned(), s(TENANT_A)),
            (
                "sk".to_owned(),
                s("FY#00000000-0000-4000-8000-000000002025"),
            ),
        ]);
        let page_key = last_key.clone();
        let query = |start: Option<Item>| {
            mock!(aws_sdk_dynamodb::Client::query).match_requests(move |req| {
                req.key_condition_expression()
                    == Some("tenant_id = :tenant_id AND begins_with(sk, :prefix)")
                    && req.expression_attribute_values()
                        == Some(&Item::from([
                            (":tenant_id".to_owned(), s(TENANT_A)),
                            (":prefix".to_owned(), s("FY#")),
                        ]))
                    && req.exclusive_start_key() == start.as_ref()
            })
        };
        let books = books(&[
            &query(None).then_output(move || {
                QueryOutput::builder()
                    .set_items(Some(first_page.clone()))
                    .set_last_evaluated_key(Some(page_key.clone()))
                    .build()
            }),
            &query(Some(last_key)).then_output(move || {
                QueryOutput::builder()
                    .set_items(Some(last_page.clone()))
                    .build()
            }),
        ])
        .await;

        assert_eq!(books.fiscal_years().await, Ok(years));
    }

    #[tokio::test]
    async fn replaces_a_year_only_if_it_is_unchanged_since_the_read() {
        let read: FiscalYear = year(2026, ConsumptionTaxMethod::Simplified)
            .close(
                UserId::new("u-1").unwrap(),
                DateTime::from_timestamp(1, 0).unwrap(),
            )
            .into();
        let updated: FiscalYear = read
            .clone()
            .into_closed()
            .unwrap()
            .reopen(
                UserId::new("u-1").unwrap(),
                DateTime::from_timestamp(2, 0).unwrap(),
            )
            .into();
        let updated = at_version(updated, 4);
        let sent = Transactions::default();
        let books = books(&[
            &transact(&sent).then_output(committed),
            &transact(&sent).then_error(canceled(&["ConditionalCheckFailed"])),
            &transact(&sent).then_error(canceled(&["TransactionConflict"])),
            &transact(&sent).then_error(canceled(&["ThrottlingError"])),
        ])
        .await;

        assert_eq!(
            books.update_fiscal_year(&updated).await,
            Ok(at_version(updated.clone(), 5))
        );
        for _ in 0..2 {
            assert_eq!(
                books.update_fiscal_year(&updated).await,
                Err(UpdateError::Conflict)
            );
        }
        assert!(matches!(
            books.update_fiscal_year(&updated).await,
            Err(UpdateError::Storage(_))
        ));

        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 4);
        for actions in sent.iter() {
            let [action] = actions.as_slice() else {
                panic!("one action per write, got {actions:?}");
            };
            let put = action.put().unwrap();
            assert_eq!(put.item(), &item_left_by_writing(&updated));
            assert_eq!(put.item()["version"], AttributeValue::N("5".to_owned()));
            assert_eq!(put.condition_expression(), Some("version = :version"));
            assert_eq!(
                put.expression_attribute_values(),
                Some(&values(&[(":version", AttributeValue::N("4".to_owned()))]))
            );
        }
    }

    #[tokio::test]
    async fn does_not_report_a_year_as_existing_when_its_creation_only_conflicted() {
        let books = books(&[
            &transact(&Transactions::default()).then_error(canceled(&["TransactionConflict"]))
        ])
        .await;

        assert_eq!(
            books.create_fiscal_year(&creation(2026)).await,
            Err(WriteError::Conflict)
        );
    }

    #[derive(Debug, Clone, Default)]
    struct RequestTokens(Arc<Mutex<Vec<String>>>);

    impl Intercept for RequestTokens {
        fn name(&self) -> &'static str {
            "RequestTokens"
        }

        fn read_before_transmit(
            &self,
            context: &BeforeTransmitInterceptorContextRef<'_>,
            _: &RuntimeComponents,
            _: &mut ConfigBag,
        ) -> Result<(), BoxError> {
            let body = context.request().body().bytes().unwrap_or_default();
            let body = std::str::from_utf8(body)?;
            let token = body
                .split_once(r#""ClientRequestToken":""#)
                .and_then(|(_, rest)| rest.split_once('"'))
                .map(|(token, _)| token.to_owned())
                .ok_or("the request has no ClientRequestToken")?;
            self.0.lock().unwrap().push(token);
            Ok(())
        }
    }

    #[tokio::test]
    async fn keeps_the_same_token_when_the_sdk_resends_a_single_item_write() {
        let resent = || {
            mock!(aws_sdk_dynamodb::Client::transact_write_items)
                .sequence()
                .http_status(500, None)
                .output(committed)
                .build()
        };
        let rules = [resent(), resent(), resent(), resent(), resent()];
        let tokens = RequestTokens::default();
        let mut ledger = ledger(
            &[&assume_tenant_role(TENANT_A, "tenant-a-session")],
            &rules.iter().collect::<Vec<_>>(),
            &[],
            &SessionTokens::default(),
        );
        ledger.dynamodb = ledger
            .dynamodb
            .to_builder()
            .interceptor(tokens.clone())
            .build();
        let books = ledger.open(&access(TENANT_A)).await.unwrap();
        let open = year(2026, ConsumptionTaxMethod::Exempt);
        let closed = open.clone().close(
            UserId::new("u-1").unwrap(),
            DateTime::from_timestamp(1, 0).unwrap(),
        );
        let document = LiveSupportingDocument::new(
            SupportingDocumentId::new("d-1").unwrap(),
            "領収書.pdf".to_owned(),
            ContentType::Pdf,
            1_000,
            UserId::new("u-1").unwrap(),
            DateTime::from_timestamp(0, 0).unwrap(),
        )
        .unwrap();

        assert!(books.create_fiscal_year(&creation(2026)).await.is_ok());
        assert_eq!(
            books.update_fiscal_year(&closed.clone().into()).await,
            Ok(at_version(closed, 1))
        );
        assert_eq!(books.add_upload(&document).await, Ok(()));
        assert_eq!(books.add_supporting_document(&document).await, Ok(()));
        assert_eq!(books.delete_supporting_document(&document).await, Ok(()));

        let tokens = tokens.0.lock().unwrap();
        assert_eq!(tokens.len(), 10);
        assert!(tokens.chunks(2).all(|call| call[0] == call[1]));
        assert_eq!(tokens.iter().collect::<HashSet<_>>().len(), 5);
    }

    pub(crate) type Transactions = Arc<Mutex<Vec<Vec<TransactWriteItem>>>>;

    /// A TransactWriteItems call, whose actions go to `sent`.
    pub(crate) fn transact(
        sent: &Transactions,
    ) -> RuleBuilder<TransactWriteItemsInput, TransactWriteItemsOutput, TransactWriteItemsError>
    {
        let sent = Arc::clone(sent);
        mock!(aws_sdk_dynamodb::Client::transact_write_items).match_requests(move |req| {
            sent.lock().unwrap().push(req.transact_items().to_vec());
            true
        })
    }

    /// The transaction was canceled with one reason code per action.
    pub(crate) fn canceled(codes: &'static [&'static str]) -> impl Fn() -> TransactWriteItemsError {
        move || {
            let reasons = codes
                .iter()
                .map(|code| CancellationReason::builder().code(*code).build())
                .collect();
            TransactWriteItemsError::TransactionCanceledException(
                TransactionCanceledException::builder()
                    .set_cancellation_reasons(Some(reasons))
                    .build(),
            )
        }
    }

    pub(crate) fn keys(actions: &[TransactWriteItem]) -> Vec<String> {
        let sk = |action: &TransactWriteItem| {
            let item = match (action.put(), action.update(), action.condition_check()) {
                (Some(put), _, _) => put.item(),
                (_, Some(update), _) => update.key(),
                (_, _, Some(check)) => check.key(),
                _ => unreachable!("{action:?}"),
            };
            item["sk"].as_s().unwrap().clone()
        };
        actions.iter().map(sk).collect()
    }

    pub(crate) fn committed() -> TransactWriteItemsOutput {
        TransactWriteItemsOutput::builder().build()
    }

    /// Expense account title `expense_u` named `name`.
    pub(crate) fn expense_u(name: &str) -> AccountTitle {
        let id = AccountTitleId::new(Category::Expense, AccountTitleIdSuffix::new("u").unwrap());
        application::add_account_title::account_title(
            id,
            Name::new(name).unwrap(),
            "otherExpenses",
            Some(TaxCategory::Taxable8),
        )
        .unwrap()
    }

    pub(crate) fn key(sk: &str) -> Item {
        Item::from([
            ("tenant_id".to_owned(), s(TENANT_A)),
            ("sk".to_owned(), s(sk)),
        ])
    }

    fn values(pairs: &[(&str, AttributeValue)]) -> Item {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect()
    }

    fn lock_put(action: &TransactWriteItem, name: &str) {
        let put = action.put().unwrap();
        let mut lock = key(&format!("NAME#AT#{name}"));
        lock.extend([
            ("holder".to_owned(), s("AT#expense_u")),
            ("released".to_owned(), AttributeValue::Bool(false)),
        ]);
        assert_eq!(put.item(), &lock);
        assert_eq!(
            put.condition_expression(),
            Some("attribute_not_exists(sk) OR released = :true")
        );
        assert_eq!(
            put.expression_attribute_values(),
            Some(&values(&[(":true", AttributeValue::Bool(true))]))
        );
    }

    fn lock_release(action: &TransactWriteItem, name: &str) {
        let update = action.update().unwrap();
        assert_eq!(update.key(), &key(&format!("NAME#AT#{name}")));
        assert_eq!(update.update_expression(), "SET released = :true");
        assert_eq!(update.condition_expression(), None);
    }

    /// The update of the account title's item, conditioned on the name read
    /// and on no use.
    fn guarded_update<'a>(action: &'a TransactWriteItem, name: &str) -> &'a Update {
        let update = action.update().unwrap();
        assert_eq!(update.key(), &key("AT#expense_u"));
        assert_eq!(
            update.condition_expression(),
            Some("#name = :name AND deleted = :false AND refs = :zero")
        );
        assert_eq!(
            update.expression_attribute_names(),
            Some(&HashMap::from([("#name".to_owned(), "name".to_owned())]))
        );
        let values = update.expression_attribute_values().unwrap();
        assert_eq!(values[":name"], s(name));
        assert_eq!(values[":false"], AttributeValue::Bool(false));
        assert_eq!(values[":zero"], AttributeValue::N("0".to_owned()));
        update
    }

    #[tokio::test]
    async fn adds_an_account_title_and_the_lock_of_its_name_in_one_transaction() {
        let sent = Transactions::default();
        let books = books(&[
            &transact(&sent).then_output(committed),
            &transact(&sent).then_error(canceled(&["None", "ConditionalCheckFailed"])),
        ])
        .await;
        let title = expense_u("書籍代");

        assert_eq!(books.add_account_title(&title).await, Ok(()));
        assert_eq!(
            books.add_account_title(&title).await,
            Err(AddError::NameTaken)
        );

        let sent = sent.lock().unwrap();
        let [item, lock] = sent[0].as_slice() else {
            panic!("{:?}", sent[0]);
        };
        let put = item.put().unwrap();
        let mut expected = key("AT#expense_u");
        expected.extend([
            ("name".to_owned(), s("書籍代")),
            ("line".to_owned(), s("otherExpenses")),
            ("default_tax_category".to_owned(), s("taxable8")),
            ("refs".to_owned(), AttributeValue::N("0".to_owned())),
            ("deleted".to_owned(), AttributeValue::Bool(false)),
        ]);
        assert_eq!(put.item(), &expected);
        assert_eq!(put.condition_expression(), Some("attribute_not_exists(sk)"));
        lock_put(lock, "書籍代");
    }

    #[tokio::test]
    async fn renames_only_an_unchanged_unused_account_title_and_moves_its_lock() {
        let sent = Transactions::default();
        let books = books(&[
            &transact(&sent).then_output(committed),
            &transact(&sent).then_error(canceled(&["ConditionalCheckFailed", "None", "None"])),
            &transact(&sent).then_error(canceled(&["None", "ConditionalCheckFailed", "None"])),
        ])
        .await;
        let (read, renamed) = (expense_u("書籍代"), expense_u("新聞図書費等"));

        assert_eq!(books.rename_account_title(&read, &renamed).await, Ok(()));
        assert_eq!(
            books.rename_account_title(&read, &renamed).await,
            Err(RenameError::Conflict)
        );
        assert_eq!(
            books.rename_account_title(&read, &renamed).await,
            Err(RenameError::NameTaken)
        );

        let sent = sent.lock().unwrap();
        let [item, lock, release] = sent[0].as_slice() else {
            panic!("{:?}", sent[0]);
        };
        let update = guarded_update(item, "書籍代");
        assert_eq!(update.update_expression(), "SET #name = :new");
        assert_eq!(
            update.expression_attribute_values().unwrap()[":new"],
            s("新聞図書費等")
        );
        lock_put(lock, "新聞図書費等");
        lock_release(release, "書籍代");
    }

    #[tokio::test]
    async fn deletes_an_account_title_by_marking_it_and_releasing_its_name() {
        let sent = Transactions::default();
        let books = books(&[
            &transact(&sent).then_output(committed),
            &transact(&sent).then_error(canceled(&["ConditionalCheckFailed", "None"])),
        ])
        .await;
        let read = expense_u("書籍代");

        assert_eq!(books.delete_account_title(&read).await, Ok(()));
        assert_eq!(
            books.delete_account_title(&read).await,
            Err(UpdateError::Conflict)
        );

        let sent = sent.lock().unwrap();
        let [item, release] = sent[0].as_slice() else {
            panic!("{:?}", sent[0]);
        };
        let update = guarded_update(item, "書籍代");
        assert_eq!(update.update_expression(), "SET deleted = :true");
        assert_eq!(
            update.expression_attribute_values().unwrap()[":true"],
            AttributeValue::Bool(true)
        );
        lock_release(release, "書籍代");
    }

    /// The item of `title` as stored, with `refs` and `deleted`.
    fn account_title_item(title: &AccountTitle, refs: u64, deleted: bool) -> Item {
        let mut item = key(&format!("AT#{}", title.id()));
        item.extend(account_titles::attributes(title));
        item.extend([
            ("name".to_owned(), s(title.name())),
            ("refs".to_owned(), AttributeValue::N(refs.to_string())),
            ("deleted".to_owned(), AttributeValue::Bool(deleted)),
        ]);
        item
    }

    #[tokio::test]
    async fn reads_only_account_titles_that_are_not_deleted_with_whether_they_are_used() {
        let used = account_title_item(&expense_u("書籍代"), 2, false);
        let deleted = account_title_item(&expense_u("研修費"), 0, true);
        let listed = vec![used.clone(), deleted.clone()];
        let books = books(&[
            &mock!(aws_sdk_dynamodb::Client::query)
                .match_requests(|req| {
                    req.expression_attribute_values().unwrap()[":prefix"] == s("AT#")
                })
                .then_output(move || {
                    QueryOutput::builder()
                        .set_items(Some(listed.clone()))
                        .build()
                }),
            &mock!(aws_sdk_dynamodb::Client::get_item).then_output(move || {
                GetItemOutput::builder()
                    .set_item(Some(used.clone()))
                    .build()
            }),
            &mock!(aws_sdk_dynamodb::Client::get_item).then_output(move || {
                GetItemOutput::builder()
                    .set_item(Some(deleted.clone()))
                    .build()
            }),
        ])
        .await;
        let id = expense_u("書籍代").id();

        assert_eq!(books.account_titles().await, Ok(vec![expense_u("書籍代")]));
        assert_eq!(
            books.account_title(&id).await,
            Ok(Some(Stored {
                value: expense_u("書籍代"),
                in_use: true
            }))
        );
        assert_eq!(books.account_title(&id).await, Ok(None));
    }

    #[tokio::test]
    async fn reads_every_own_item_with_whether_it_is_deleted() {
        let used = account_title_item(&expense_u("書籍代"), 1, false);
        let deleted = account_title_item(&expense_u("研修費"), 0, true);
        let listed = vec![used, deleted];
        let query = |prefix: &'static str| {
            mock!(aws_sdk_dynamodb::Client::query).match_requests(move |req| {
                req.expression_attribute_values().unwrap()[":prefix"] == s(prefix)
            })
        };
        let books = books(&[
            &query("AT#").then_output(move || {
                QueryOutput::builder()
                    .set_items(Some(listed.clone()))
                    .build()
            }),
            &query("PT#").then_output(|| QueryOutput::builder().build()),
            &query("TG#").then_output(|| QueryOutput::builder().build()),
            &query("SD#").then_output(|| QueryOutput::builder().build()),
        ])
        .await;

        let own = books.own_items().await.unwrap();

        assert_eq!(
            own.account_titles,
            [
                OwnItem {
                    value: expense_u("書籍代"),
                    deleted: false
                },
                OwnItem {
                    value: expense_u("研修費"),
                    deleted: true
                },
            ]
        );
        assert!(own.partners.is_empty() && own.tags.is_empty());
        assert!(own.supporting_documents.is_empty());
    }

    fn partner() -> Partner {
        Partner {
            id: PartnerId::new("p-1").unwrap(),
            name: Name::new("山田商店").unwrap(),
        }
    }

    fn tag() -> Tag {
        Tag {
            id: TagId::new("g-1").unwrap(),
            name: Name::new("出張").unwrap(),
        }
    }

    #[tokio::test]
    async fn adds_a_partner_and_a_tag_under_their_own_prefixes_with_a_name_each() {
        let sent = Transactions::default();
        let books = books(&[
            &transact(&sent).then_output(committed),
            &transact(&sent).then_output(committed),
        ])
        .await;

        assert_eq!(books.add_partner(&partner()).await, Ok(()));
        assert_eq!(books.add_tag(&tag()).await, Ok(()));

        let sent = sent.lock().unwrap();
        let items: Vec<_> = sent
            .iter()
            .flatten()
            .map(|action| action.put().unwrap().item().clone())
            .collect();
        let mut partner = key("PT#p-1");
        partner.extend([
            ("name".to_owned(), s("山田商店")),
            ("refs".to_owned(), AttributeValue::N("0".to_owned())),
            ("deleted".to_owned(), AttributeValue::Bool(false)),
        ]);
        let mut tag = key("TG#g-1");
        tag.extend([
            ("name".to_owned(), s("出張")),
            ("refs".to_owned(), AttributeValue::N("0".to_owned())),
            ("deleted".to_owned(), AttributeValue::Bool(false)),
        ]);
        assert_eq!(items[0], partner);
        assert_eq!(items[1]["sk"], s("NAME#PT#山田商店"));
        assert_eq!(items[1]["holder"], s("PT#p-1"));
        assert_eq!(items[2], tag);
        assert_eq!(items[3]["sk"], s("NAME#TG#出張"));
        assert_eq!(items[3]["holder"], s("TG#g-1"));
    }

    #[tokio::test]
    async fn reads_back_partners_and_tags_that_are_not_deleted() {
        let item = |sk: &str, name: &str, deleted: bool| {
            let mut item = key(sk);
            item.extend([
                ("name".to_owned(), s(name)),
                ("refs".to_owned(), AttributeValue::N("0".to_owned())),
                ("deleted".to_owned(), AttributeValue::Bool(deleted)),
            ]);
            item
        };
        let partners = vec![
            item("PT#p-1", "山田商店", false),
            item("PT#p-2", "佐藤商会", true),
        ];
        let tags = vec![item("TG#g-1", "出張", false)];
        let books = books(&[
            &mock!(aws_sdk_dynamodb::Client::query)
                .match_requests(|req| {
                    req.expression_attribute_values().unwrap()[":prefix"] == s("PT#")
                })
                .then_output(move || {
                    QueryOutput::builder()
                        .set_items(Some(partners.clone()))
                        .build()
                }),
            &mock!(aws_sdk_dynamodb::Client::query)
                .match_requests(|req| {
                    req.expression_attribute_values().unwrap()[":prefix"] == s("TG#")
                })
                .then_output(move || QueryOutput::builder().set_items(Some(tags.clone())).build()),
        ])
        .await;

        assert_eq!(books.partners().await, Ok(vec![partner()]));
        assert_eq!(books.tags().await, Ok(vec![tag()]));
    }
}
