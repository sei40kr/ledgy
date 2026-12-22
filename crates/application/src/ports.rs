use std::future::Future;

use domain::fiscal_year::{FiscalYear, OpenFiscalYear};
use domain::ids::FiscalYearId;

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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateError {
    Exists,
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
