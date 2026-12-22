use std::future::Future;

use domain::account_title::AccountTitle;
use domain::fiscal_year::{FiscalYear, OpenFiscalYear};
use domain::ids::{AccountTitleId, FiscalYearId, PartnerId, TagId};
use domain::partner::Partner;
use domain::tag::Tag;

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

/// One tenant's books.
pub trait Books: Send {
    /// Writes the year only if the tenant has no fiscal year with its ID.
    fn create_fiscal_year(
        &self,
        year: &OpenFiscalYear,
    ) -> impl Future<Output = Result<(), CreateError>> + Send;

    /// Every fiscal year of the tenant, in no particular order.
    fn fiscal_years(&self) -> impl Future<Output = Result<Vec<FiscalYear>, StorageError>> + Send;

    fn fiscal_year(
        &self,
        id: FiscalYearId,
    ) -> impl Future<Output = Result<Option<FiscalYear>, StorageError>> + Send;

    /// Replaces the stored year `read` with `updated`, the same year after one
    /// change, only if no other write changed it since it was read.
    fn update_fiscal_year(
        &self,
        read: &FiscalYear,
        updated: &FiscalYear,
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
}

/// One of the tenant's own account titles, partners, or tags that is not
/// deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored<T> {
    pub value: T,
    /// Whether the current revision of a live transaction references it.
    pub in_use: bool,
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
