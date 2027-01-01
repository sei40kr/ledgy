use std::collections::BTreeMap;
use std::future::Future;

use chrono::{DateTime, NaiveDate, Utc};
use domain::account_title::AccountTitle;
use domain::fiscal_year::{FiscalYear, OpenFiscalYear};
use domain::fixed_asset::FixedAsset;
use domain::ids::{
    AccountTitleId, FiscalYearId, PartnerId, RevisionNumber, SupportingDocumentId, TagId, TenantId,
    TransactionId,
};
use domain::monthly_summary::{AccountTitleTotals, Month, MonthlySummary};
use domain::partner::Partner;
use domain::supporting_document::{LiveSupportingDocument, SupportingDocument};
use domain::tag::Tag;
use domain::transaction::{
    LiveTransaction, ReferenceChanges, Revision, SystemTransactionSource, Transaction,
    TransactionContent, UserTransaction,
};

use crate::principal::TenantAccess;

/// Opens one tenant's books. The AWS adapter assumes the tenant role with a
/// `tenant_id` session tag here, and every access through the returned
/// [`Books`] uses those credentials.
pub trait Ledger: Sync {
    type Books: Books;

    fn open(
        &self,
        access: &TenantAccess,
    ) -> impl Future<Output = Result<Self::Books, StorageError>> + Send;
}

/// Names tenants. It reads none of their books, so the AWS adapter asks
/// Cognito with the function's own credentials rather than the tenant role.
pub trait TenantDirectory: Sync {
    /// The name of tenant `id`, or `None` when it has none or the directory
    /// does not know the tenant.
    fn tenant_name(
        &self,
        id: &TenantId,
    ) -> impl Future<Output = Result<Option<String>, StorageError>> + Send;
}

/// One tenant's books.
pub trait Books: Send + Sync {
    /// Writes the year with its depreciation entry, or nothing. Refused as
    /// [`WriteError::Exists`] if the tenant has a fiscal year with its ID. The
    /// register moves to the next version, so a register write that did not see
    /// the year is refused.
    fn create_fiscal_year(
        &self,
        creation: &FiscalYearCreation,
    ) -> impl Future<Output = Result<(), WriteError>> + Send;

    /// Every fiscal year of the tenant, in no particular order.
    fn fiscal_years(
        &self,
    ) -> impl Future<Output = Result<Vec<Versioned<FiscalYear>>, StorageError>> + Send;

    fn fiscal_year(
        &self,
        id: FiscalYearId,
    ) -> impl Future<Output = Result<Option<Versioned<FiscalYear>>, StorageError>> + Send;

    /// Replaces the stored year `read` with `updated`, the same year after one
    /// change.
    fn update_fiscal_year(
        &self,
        read: &Versioned<FiscalYear>,
        updated: &FiscalYear,
    ) -> impl Future<Output = Result<(), UpdateError>> + Send;

    /// Replaces the stored year `read` with `updated`, the same year after one
    /// household apportionment changed, and applies `entry` with it.
    fn update_household_apportionment(
        &self,
        read: &Versioned<FiscalYear>,
        updated: &FiscalYear,
        entry: &HouseholdApportionmentEntry,
    ) -> impl Future<Output = Result<(), UpdateError>> + Send;

    /// The tenant's own account titles that are not deleted, in no particular
    /// order. The standard ones are not stored.
    fn account_titles(
        &self,
    ) -> impl Future<Output = Result<Vec<AccountTitle>, StorageError>> + Send;

    /// The tenant's own account title with this ID, unless it is deleted.
    fn account_title(
        &self,
        id: &AccountTitleId,
    ) -> impl Future<Output = Result<Option<Stored<AccountTitle>>, StorageError>> + Send;

    /// Adds one of the tenant's own account titles, only if no other one that
    /// is not deleted has its name.
    fn add_account_title(
        &self,
        account_title: &AccountTitle,
    ) -> impl Future<Output = Result<(), AddError>> + Send;

    /// Replaces `read` with `renamed`, the same account title under another
    /// name, only if it is unchanged and unused since it was read and no other
    /// one that is not deleted has the new name.
    fn rename_account_title(
        &self,
        read: &AccountTitle,
        renamed: &AccountTitle,
    ) -> impl Future<Output = Result<(), RenameError>> + Send;

    /// Soft-deletes `read`, only if it is unchanged and unused since it was
    /// read, and frees its name.
    fn delete_account_title(
        &self,
        read: &AccountTitle,
    ) -> impl Future<Output = Result<(), UpdateError>> + Send;

    /// The tenant's partners that are not deleted, in no particular order.
    fn partners(&self) -> impl Future<Output = Result<Vec<Partner>, StorageError>> + Send;

    fn partner(
        &self,
        id: &PartnerId,
    ) -> impl Future<Output = Result<Option<Stored<Partner>>, StorageError>> + Send;

    /// Adds a partner, only if no other one that is not deleted has its name.
    fn add_partner(&self, partner: &Partner) -> impl Future<Output = Result<(), AddError>> + Send;

    /// Like [`Books::rename_account_title`], for a partner.
    fn rename_partner(
        &self,
        read: &Partner,
        renamed: &Partner,
    ) -> impl Future<Output = Result<(), RenameError>> + Send;

    /// Like [`Books::delete_account_title`], for a partner.
    fn delete_partner(
        &self,
        read: &Partner,
    ) -> impl Future<Output = Result<(), UpdateError>> + Send;

    /// The tenant's tags that are not deleted, in no particular order.
    fn tags(&self) -> impl Future<Output = Result<Vec<Tag>, StorageError>> + Send;

    fn tag(
        &self,
        id: &TagId,
    ) -> impl Future<Output = Result<Option<Stored<Tag>>, StorageError>> + Send;

    /// Adds a tag, only if no other one that is not deleted has its name.
    fn add_tag(&self, tag: &Tag) -> impl Future<Output = Result<(), AddError>> + Send;

    /// Like [`Books::rename_account_title`], for a tag.
    fn rename_tag(
        &self,
        read: &Tag,
        renamed: &Tag,
    ) -> impl Future<Output = Result<(), RenameError>> + Send;

    /// Like [`Books::delete_account_title`], for a tag.
    fn delete_tag(&self, read: &Tag) -> impl Future<Output = Result<(), UpdateError>> + Send;

    /// Every one of the tenant's own account titles, deleted ones included, in no
    /// particular order.
    fn account_titles_including_deleted(
        &self,
    ) -> impl Future<Output = Result<Vec<OwnItem<AccountTitle>>, StorageError>> + Send;

    /// Every one of the tenant's partners, deleted ones included, in no
    /// particular order.
    fn partners_including_deleted(
        &self,
    ) -> impl Future<Output = Result<Vec<OwnItem<Partner>>, StorageError>> + Send;

    /// Every one of the tenant's tags, deleted ones included, in no
    /// particular order.
    fn tags_including_deleted(
        &self,
    ) -> impl Future<Output = Result<Vec<OwnItem<Tag>>, StorageError>> + Send;

    /// Every one of the tenant's supporting documents, deleted ones included, in no
    /// particular order.
    fn supporting_documents_including_deleted(
        &self,
    ) -> impl Future<Output = Result<Vec<SupportingDocument>, StorageError>> + Send;

    /// Every one of the tenant's own account titles, partners, tags, and
    /// supporting documents, deleted ones included, in no particular order.
    fn own_items(&self) -> impl Future<Output = Result<OwnItems, StorageError>> + Send;

    /// The transaction with this ID as it stands: a user's, live or deleted, or
    /// a system transaction that is not deleted.
    fn transaction(
        &self,
        id: &TransactionId,
    ) -> impl Future<Output = Result<Option<Transaction>, StorageError>> + Send;

    /// Every revision of the transaction with this ID, oldest first. A system
    /// transaction has none.
    fn revisions(
        &self,
        id: &TransactionId,
    ) -> impl Future<Output = Result<Vec<Revision>, StorageError>> + Send;

    /// One page of the live transactions `query` selects, by date and then
    /// ID.
    fn live_transactions(
        &self,
        query: &TransactionQuery,
    ) -> impl Future<Output = Result<TransactionPage, StorageError>> + Send;

    /// Every monthly summary of the tenant, in no particular order.
    fn monthly_summaries(
        &self,
    ) -> impl Future<Output = Result<Vec<Versioned<MonthlySummary>>, StorageError>> + Send;

    /// Applies `write` all at once, or nothing of it.
    fn write_transaction(
        &self,
        write: &TransactionWrite,
    ) -> impl Future<Output = Result<(), WriteError>> + Send;

    fn system_transaction(
        &self,
        year: FiscalYearId,
        source: &SystemTransactionSource,
    ) -> impl Future<Output = Result<Versioned<Option<TransactionContent>>, StorageError>> + Send;

    /// Makes `content`, dated in `year`, the content of the system transaction
    /// made from `source` in `year`, or leaves the source without one when
    /// `content` is `None`, whatever is stored before. The monthly summaries
    /// and the references follow.
    fn set_system_transaction(
        &self,
        year: &Versioned<OpenFiscalYear>,
        source: &SystemTransactionSource,
        content: Option<&TransactionContent>,
    ) -> impl Future<Output = Result<(), WriteError>> + Send;

    /// The tenant's fixed assets that are not deleted, in no particular order.
    fn fixed_assets(
        &self,
    ) -> impl Future<Output = Result<Versioned<Vec<FixedAsset>>, StorageError>> + Send;

    /// Applies `write` all at once, or nothing of it. The register moves to the
    /// next version even when no asset changes. The entries replace whatever is
    /// booked before, and the monthly summaries and the references follow.
    fn write_fixed_asset_register(
        &self,
        write: &FixedAssetRegisterWrite,
    ) -> impl Future<Output = Result<(), WriteError>> + Send;

    /// Records the upload of the file `document` is to hold, only if the
    /// tenant has no upload with its ID. It never changes.
    fn add_upload(
        &self,
        document: &LiveSupportingDocument,
    ) -> impl Future<Output = Result<(), CreateError>> + Send;

    /// The upload with this ID, registered or not.
    fn upload(
        &self,
        id: &SupportingDocumentId,
    ) -> impl Future<Output = Result<Option<LiveSupportingDocument>, StorageError>> + Send;

    /// A request, valid for a short while from `at`, that stores the file of
    /// `document`: only a file of its size and content type, and only if none
    /// is stored for its ID yet.
    fn upload_request(
        &self,
        document: &LiveSupportingDocument,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<SignedRequest, StorageError>> + Send;

    /// The file stored for supporting document `id`, if any.
    fn stored_file(
        &self,
        id: &SupportingDocumentId,
    ) -> impl Future<Output = Result<Option<StoredFile>, StorageError>> + Send;

    /// Registers `document`, only if the tenant has no supporting document
    /// with its ID.
    fn add_supporting_document(
        &self,
        document: &LiveSupportingDocument,
    ) -> impl Future<Output = Result<(), CreateError>> + Send;

    /// The tenant's supporting documents that are not deleted, in no
    /// particular order.
    fn supporting_documents(
        &self,
    ) -> impl Future<Output = Result<Vec<LiveSupportingDocument>, StorageError>> + Send;

    /// The registered supporting document with this ID, deleted or not.
    fn supporting_document(
        &self,
        id: &SupportingDocumentId,
    ) -> impl Future<Output = Result<Option<Stored<SupportingDocument>>, StorageError>> + Send;

    /// Soft-deletes `read`, only if it is still not deleted and no live
    /// transaction references it. Its file stays stored.
    fn delete_supporting_document(
        &self,
        read: &LiveSupportingDocument,
    ) -> impl Future<Output = Result<(), UpdateError>> + Send;

    /// A request, valid for a short while from `at`, that reads the file of
    /// supporting document `id`.
    fn download_request(
        &self,
        id: &SupportingDocumentId,
        at: DateTime<Utc>,
    ) -> impl Future<Output = Result<SignedRequest, StorageError>> + Send;
}

/// Every write moves what it writes on to the next version, and is refused
/// unless what it is based on is still at the version read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConcurrencyVersion(u64);

impl ConcurrencyVersion {
    /// Of what is not stored, or was stored before versions were.
    pub const UNVERSIONED: Self = Self(0);

    pub fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn get(self) -> u64 {
        self.0
    }

    pub fn next(self) -> Self {
        Self(
            self.0
                .checked_add(1)
                .expect("nothing is ever written 2^64 times"),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Versioned<T> {
    pub value: T,
    pub version: ConcurrencyVersion,
}

impl<T> Versioned<T> {
    pub fn unversioned(value: T) -> Self {
        Self {
            value,
            version: ConcurrencyVersion::UNVERSIONED,
        }
    }

    pub fn try_map<U, E>(self, convert: impl FnOnce(T) -> Result<U, E>) -> Result<Versioned<U>, E> {
        Ok(Versioned {
            value: convert(self.value)?,
            version: self.version,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedAssetRegisterWrite {
    pub register_version: ConcurrencyVersion,
    pub changed_asset: Option<FixedAssetWrite>,
    pub depreciation_entries: Vec<DepreciationEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedAssetWrite {
    pub asset: FixedAsset,
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepreciationEntry {
    pub year: Versioned<OpenFiscalYear>,
    pub content: Option<TransactionContent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HouseholdApportionmentEntry {
    pub year: FiscalYearId,
    pub read: Versioned<Option<TransactionContent>>,
    pub content: Option<TransactionContent>,
    pub summary_versions: BTreeMap<Month, ConcurrencyVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalYearCreation {
    pub register_version: ConcurrencyVersion,
    pub depreciation_entry: DepreciationEntry,
}

/// An HTTP request signed for the client to send as is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedRequest {
    pub url: String,
    /// The headers the client must send, with exactly these values.
    pub headers: Vec<(String, String)>,
    /// When the request stops working.
    pub expires_at: DateTime<Utc>,
}

/// A stored file, as the storage describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFile {
    /// The size in bytes.
    pub size: u64,
    /// The media type it was stored with, if any.
    pub media_type: Option<String>,
}

/// One of the tenant's own account titles, partners, or tags that is not
/// deleted, or one of its supporting documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored<T> {
    pub value: T,
    /// Whether the current revision of a live transaction references it.
    pub in_use: bool,
}

/// One of the tenant's own account titles, partners, or tags, and whether it
/// is deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnItem<T> {
    pub value: T,
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OwnItems {
    pub account_titles: Vec<OwnItem<AccountTitle>>,
    pub partners: Vec<OwnItem<Partner>>,
    pub tags: Vec<OwnItem<Tag>>,
    pub supporting_documents: Vec<SupportingDocument>,
}

/// Which live transactions to list. Each filter left `None` selects every
/// transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionQuery {
    /// The first date, inclusive.
    pub from: Option<NaiveDate>,
    /// The last date, inclusive.
    pub to: Option<NaiveDate>,
    /// Only transactions whose current revision books to this account title.
    pub account_title_id: Option<AccountTitleId>,
    /// Only transactions whose current revision names this partner.
    pub partner_id: Option<PartnerId>,
    /// Only transactions whose current revision names this tag.
    pub tag_id: Option<TagId>,
    /// Only transactions after this position, where an earlier page ended.
    pub after: Option<Position>,
    /// The most transactions the page holds, at least 1.
    pub limit: usize,
}

/// A place in the date-then-ID order of live transactions: just after the
/// transaction with `id`, dated `date`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    pub date: NaiveDate,
    pub id: TransactionId,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionPage {
    pub transactions: Vec<LiveTransaction>,
    /// Where the next page starts, if more transactions may follow.
    pub next: Option<Position>,
}

/// One write to a user transaction: the revision it appends, and what that does
/// to the monthly summaries and to the references of the tenant's own items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionWrite {
    /// The revision the write replaces as current, or `None` when it creates
    /// the transaction.
    pub based_on: Option<RevisionNumber>,
    /// The transaction after the write, its new revision current.
    pub transaction: UserTransaction,
    /// The fiscal years the transaction's dates fall in before and after the
    /// write.
    pub years: Vec<Versioned<OpenFiscalYear>>,
    pub summary_deltas: BTreeMap<Month, AccountTitleTotals>,
    pub references: ReferenceChanges,
    pub household_apportionment_entries: Vec<HouseholdApportionmentEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteError {
    /// The write creates the transaction, and the tenant has one with its ID.
    Exists,
    /// The transaction is no longer the one the write is based on.
    Stale,
    /// The fiscal year changed after it was read.
    FiscalYearChanged(FiscalYearId),
    /// An own account title the write starts referencing is deleted.
    AccountTitleDeleted(AccountTitleId),
    /// A partner the write starts referencing is deleted.
    PartnerDeleted(PartnerId),
    /// A tag the write starts referencing is deleted.
    TagDeleted(TagId),
    /// A supporting document the write starts referencing is deleted or not
    /// registered.
    SupportingDocumentDeleted(SupportingDocumentId),
    /// The write changes more items than the storage can change at once.
    TooLarge,
    /// A concurrent write to the same items won.
    Conflict,
    Storage(StorageError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateError {
    Exists,
    Storage(StorageError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddError {
    /// Another item of the same kind that is not deleted has the name.
    NameTaken,
    Storage(StorageError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameError {
    /// Another item of the same kind that is not deleted has the new name.
    NameTaken,
    /// Another write changed the item after it was read.
    Conflict,
    Storage(StorageError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    /// Another write changed the item after it was read.
    Conflict,
    Storage(StorageError),
}

/// Another request changed what this one read before it could write, so
/// nothing was written. Trying again reads the new state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConflictError;

/// A failure of the storage behind a port. It carries what an operator needs
/// in the logs, never text for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageError {
    pub message: String,
}
