//! `Ledger` over the real in-memory fake with a scheduling point before each atomic storage operation.
use application::{fakes::*, ports::*, principal::TenantAccess};
use chrono::{DateTime, Utc};
use domain::{account_title::AccountTitle, fiscal_year::*, ids::*, monthly_summary::*, partner::Partner, supporting_document::*, tag::Tag, transaction::*};
use crate::sched::{choose, step};

#[derive(Clone, Default)]
pub struct Opts {
    /// Query reads each summary item at its own moment (read committed, not a snapshot).
    pub torn_summaries: Vec<Month>,
    /// The SDK may resend a conditional put whose first response was lost.
    pub lost_response: bool,
    /// Mutations that disable a guard, to check that the checker notices.
    pub drop_year_check: bool,
    pub drop_ref_counts: bool,
}
#[derive(Clone)]
pub struct SteppedLedger { pub inner: InMemoryLedger, pub opts: Opts }
pub struct SteppedBooks { inner: InMemoryBooks, opts: Opts }
impl Ledger for SteppedLedger {
    type Books = SteppedBooks;
    async fn open(&self, access: &TenantAccess) -> Result<SteppedBooks, StorageError> {
        Ok(SteppedBooks { inner: self.inner.open(access).await?, opts: self.opts.clone() })
    }
}
impl Books for SteppedBooks {
    async fn update_fiscal_year(&self, read: &FiscalYear, updated: &FiscalYear) -> Result<(), UpdateError> {
        step().await;
        let first = self.inner.update_fiscal_year(read, updated).await;
        if self.opts.lost_response && choose(2) == 1 { step().await; return self.inner.update_fiscal_year(read, updated).await; }
        first
    }
    async fn monthly_summaries(&self) -> Result<Vec<MonthlySummary>, StorageError> {
        if self.opts.torn_summaries.is_empty() { step().await; return self.inner.monthly_summaries().await; }
        let mut read = Vec::new();
        for month in &self.opts.torn_summaries {
            step().await;
            read.extend(self.inner.monthly_summaries().await?.into_iter().filter(|s| s.month == *month));
        }
        Ok(read)
    }
    async fn own_items(&self) -> Result<OwnItems, StorageError> { step().await; self.inner.own_items().await }
    async fn write_transaction(&self, write: &TransactionWrite) -> Result<(), WriteError> {
        step().await;
        let mut write = write.clone();
        if self.opts.drop_year_check { write.years.clear(); }
        if self.opts.drop_ref_counts { write.references = Default::default(); }
        self.inner.write_transaction(&write).await
    }
    async fn create_fiscal_year(&self, year: &OpenFiscalYear) -> Result<(), CreateError> { step().await; self.inner.create_fiscal_year(year).await }
    async fn fiscal_years(&self) -> Result<Vec<FiscalYear>, StorageError> { step().await; self.inner.fiscal_years().await }
    async fn fiscal_year(&self, id: FiscalYearId) -> Result<Option<FiscalYear>, StorageError> { step().await; self.inner.fiscal_year(id).await }
    async fn account_titles(&self) -> Result<Vec<AccountTitle>, StorageError> { step().await; self.inner.account_titles().await }
    async fn account_title(&self, id: &AccountTitleId) -> Result<Option<Stored<AccountTitle>>, StorageError> { step().await; self.inner.account_title(id).await }
    async fn add_account_title(&self, account_title: &AccountTitle) -> Result<(), AddError> { step().await; self.inner.add_account_title(account_title).await }
    async fn rename_account_title(&self, read: &AccountTitle, renamed: &AccountTitle) -> Result<(), RenameError> { step().await; self.inner.rename_account_title(read, renamed).await }
    async fn delete_account_title(&self, read: &AccountTitle) -> Result<(), UpdateError> { step().await; self.inner.delete_account_title(read).await }
    async fn partners(&self) -> Result<Vec<Partner>, StorageError> { step().await; self.inner.partners().await }
    async fn partner(&self, id: &PartnerId) -> Result<Option<Stored<Partner>>, StorageError> { step().await; self.inner.partner(id).await }
    async fn add_partner(&self, partner: &Partner) -> Result<(), AddError> { step().await; self.inner.add_partner(partner).await }
    async fn rename_partner(&self, read: &Partner, renamed: &Partner) -> Result<(), RenameError> { step().await; self.inner.rename_partner(read, renamed).await }
    async fn delete_partner(&self, read: &Partner) -> Result<(), UpdateError> { step().await; self.inner.delete_partner(read).await }
    async fn tags(&self) -> Result<Vec<Tag>, StorageError> { step().await; self.inner.tags().await }
    async fn tag(&self, id: &TagId) -> Result<Option<Stored<Tag>>, StorageError> { step().await; self.inner.tag(id).await }
    async fn add_tag(&self, tag: &Tag) -> Result<(), AddError> { step().await; self.inner.add_tag(tag).await }
    async fn rename_tag(&self, read: &Tag, renamed: &Tag) -> Result<(), RenameError> { step().await; self.inner.rename_tag(read, renamed).await }
    async fn delete_tag(&self, read: &Tag) -> Result<(), UpdateError> { step().await; self.inner.delete_tag(read).await }
    async fn transaction(&self, id: &TransactionId) -> Result<Option<Transaction>, StorageError> { step().await; self.inner.transaction(id).await }
    async fn revisions(&self, id: &TransactionId) -> Result<Vec<Revision>, StorageError> { step().await; self.inner.revisions(id).await }
    async fn live_transactions(&self, query: &TransactionQuery) -> Result<TransactionPage, StorageError> { step().await; self.inner.live_transactions(query).await }
    async fn add_upload(&self, document: &LiveSupportingDocument) -> Result<(), CreateError> { step().await; self.inner.add_upload(document).await }
    async fn upload(&self, id: &SupportingDocumentId) -> Result<Option<LiveSupportingDocument>, StorageError> { step().await; self.inner.upload(id).await }
    async fn upload_request(&self, document: &LiveSupportingDocument, at: DateTime<Utc>) -> Result<SignedRequest, StorageError> { step().await; self.inner.upload_request(document, at).await }
    async fn stored_file(&self, id: &SupportingDocumentId) -> Result<Option<StoredFile>, StorageError> { step().await; self.inner.stored_file(id).await }
    async fn add_supporting_document(&self, document: &LiveSupportingDocument) -> Result<(), CreateError> { step().await; self.inner.add_supporting_document(document).await }
    async fn supporting_documents(&self) -> Result<Vec<LiveSupportingDocument>, StorageError> { step().await; self.inner.supporting_documents().await }
    async fn supporting_document(&self, id: &SupportingDocumentId) -> Result<Option<Stored<SupportingDocument>>, StorageError> { step().await; self.inner.supporting_document(id).await }
    async fn delete_supporting_document(&self, read: &LiveSupportingDocument) -> Result<(), UpdateError> { step().await; self.inner.delete_supporting_document(read).await }
    async fn download_request(&self, id: &SupportingDocumentId, at: DateTime<Utc>) -> Result<SignedRequest, StorageError> { step().await; self.inner.download_request(id, at).await }
}
