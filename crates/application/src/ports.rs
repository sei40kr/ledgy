use std::future::Future;

use domain::fiscal_year::OpenFiscalYear;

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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateError {
    Exists,
    Storage(StorageError),
}

/// A failure of the storage behind a port. It carries what an operator needs
/// in the logs, never text for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageError {
    pub message: String,
}
