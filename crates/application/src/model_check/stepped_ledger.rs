//! The in-memory ledger with a yield before each storage operation, where the
//! explorer switches between the tasks. A usecase therefore runs unchanged,
//! and each operation stays atomic, as DynamoDB's are.

use chrono::{DateTime, Utc};
use domain::account_title::AccountTitle;
use domain::fiscal_year::{FiscalYear, OpenFiscalYear};
use domain::ids::{
    AccountTitleId, FiscalYearId, PartnerId, SupportingDocumentId, TagId, TransactionId,
};
use domain::monthly_summary::MonthlySummary;
use domain::partner::Partner;
use domain::supporting_document::{LiveSupportingDocument, SupportingDocument};
use domain::tag::Tag;
use domain::transaction::{ReferenceChanges, Revision, Transaction};

use super::explorer::yield_now;
use crate::fakes::{InMemoryBooks, InMemoryLedger};
use crate::ports::{
    AddError, Books, CreateError, Ledger, OwnItems, RenameError, SignedRequest, StorageError,
    Stored, StoredFile, TransactionPage, TransactionQuery, TransactionWrite, UpdateError,
    WriteError,
};
use crate::principal::TenantAccess;

/// A guard taken out of every transaction write, to show that the scenarios
/// notice its absence.
#[derive(Debug, Clone, Copy)]
pub enum Mutation {
    /// The write no longer checks that its fiscal years are unchanged.
    SkipFiscalYearCheck,
    /// The write no longer counts the references it starts and stops making,
    /// nor checks that what it starts referencing is not deleted.
    SkipReferenceCounts,
}

#[derive(Clone)]
pub struct SteppedLedger {
    pub ledger: InMemoryLedger,
    pub mutation: Option<Mutation>,
}

pub struct SteppedBooks {
    books: InMemoryBooks,
    mutation: Option<Mutation>,
}

impl Ledger for SteppedLedger {
    type Books = SteppedBooks;

    async fn open(&self, access: &TenantAccess) -> Result<SteppedBooks, StorageError> {
        Ok(SteppedBooks {
            books: self.ledger.open(access).await?,
            mutation: self.mutation,
        })
    }
}

impl Books for SteppedBooks {
    async fn create_fiscal_year(&self, year: &OpenFiscalYear) -> Result<(), CreateError> {
        yield_now().await;
        self.books.create_fiscal_year(year).await
    }

    async fn fiscal_years(&self) -> Result<Vec<FiscalYear>, StorageError> {
        yield_now().await;
        self.books.fiscal_years().await
    }

    async fn fiscal_year(&self, id: FiscalYearId) -> Result<Option<FiscalYear>, StorageError> {
        yield_now().await;
        self.books.fiscal_year(id).await
    }

    async fn update_fiscal_year(
        &self,
        read: &FiscalYear,
        updated: &FiscalYear,
    ) -> Result<(), UpdateError> {
        yield_now().await;
        self.books.update_fiscal_year(read, updated).await
    }

    async fn account_titles(&self) -> Result<Vec<AccountTitle>, StorageError> {
        yield_now().await;
        self.books.account_titles().await
    }

    async fn account_title(
        &self,
        id: &AccountTitleId,
    ) -> Result<Option<Stored<AccountTitle>>, StorageError> {
        yield_now().await;
        self.books.account_title(id).await
    }

    async fn add_account_title(&self, account_title: &AccountTitle) -> Result<(), AddError> {
        yield_now().await;
        self.books.add_account_title(account_title).await
    }

    async fn rename_account_title(
        &self,
        read: &AccountTitle,
        renamed: &AccountTitle,
    ) -> Result<(), RenameError> {
        yield_now().await;
        self.books.rename_account_title(read, renamed).await
    }

    async fn delete_account_title(&self, read: &AccountTitle) -> Result<(), UpdateError> {
        yield_now().await;
        self.books.delete_account_title(read).await
    }

    async fn partners(&self) -> Result<Vec<Partner>, StorageError> {
        yield_now().await;
        self.books.partners().await
    }

    async fn partner(&self, id: &PartnerId) -> Result<Option<Stored<Partner>>, StorageError> {
        yield_now().await;
        self.books.partner(id).await
    }

    async fn add_partner(&self, partner: &Partner) -> Result<(), AddError> {
        yield_now().await;
        self.books.add_partner(partner).await
    }

    async fn rename_partner(&self, read: &Partner, renamed: &Partner) -> Result<(), RenameError> {
        yield_now().await;
        self.books.rename_partner(read, renamed).await
    }

    async fn delete_partner(&self, read: &Partner) -> Result<(), UpdateError> {
        yield_now().await;
        self.books.delete_partner(read).await
    }

    async fn tags(&self) -> Result<Vec<Tag>, StorageError> {
        yield_now().await;
        self.books.tags().await
    }

    async fn tag(&self, id: &TagId) -> Result<Option<Stored<Tag>>, StorageError> {
        yield_now().await;
        self.books.tag(id).await
    }

    async fn add_tag(&self, tag: &Tag) -> Result<(), AddError> {
        yield_now().await;
        self.books.add_tag(tag).await
    }

    async fn rename_tag(&self, read: &Tag, renamed: &Tag) -> Result<(), RenameError> {
        yield_now().await;
        self.books.rename_tag(read, renamed).await
    }

    async fn delete_tag(&self, read: &Tag) -> Result<(), UpdateError> {
        yield_now().await;
        self.books.delete_tag(read).await
    }

    async fn own_items(&self) -> Result<OwnItems, StorageError> {
        yield_now().await;
        self.books.own_items().await
    }

    async fn transaction(&self, id: &TransactionId) -> Result<Option<Transaction>, StorageError> {
        yield_now().await;
        self.books.transaction(id).await
    }

    async fn revisions(&self, id: &TransactionId) -> Result<Vec<Revision>, StorageError> {
        yield_now().await;
        self.books.revisions(id).await
    }

    async fn live_transactions(
        &self,
        query: &TransactionQuery,
    ) -> Result<TransactionPage, StorageError> {
        yield_now().await;
        self.books.live_transactions(query).await
    }

    async fn monthly_summaries(&self) -> Result<Vec<MonthlySummary>, StorageError> {
        yield_now().await;
        self.books.monthly_summaries().await
    }

    async fn write_transaction(&self, write: &TransactionWrite) -> Result<(), WriteError> {
        yield_now().await;
        let mut write = write.clone();
        match self.mutation {
            Some(Mutation::SkipFiscalYearCheck) => write.years.clear(),
            Some(Mutation::SkipReferenceCounts) => write.references = ReferenceChanges::default(),
            None => {}
        }
        self.books.write_transaction(&write).await
    }

    async fn add_upload(&self, document: &LiveSupportingDocument) -> Result<(), CreateError> {
        yield_now().await;
        self.books.add_upload(document).await
    }

    async fn upload(
        &self,
        id: &SupportingDocumentId,
    ) -> Result<Option<LiveSupportingDocument>, StorageError> {
        yield_now().await;
        self.books.upload(id).await
    }

    async fn upload_request(
        &self,
        document: &LiveSupportingDocument,
        at: DateTime<Utc>,
    ) -> Result<SignedRequest, StorageError> {
        yield_now().await;
        self.books.upload_request(document, at).await
    }

    async fn stored_file(
        &self,
        id: &SupportingDocumentId,
    ) -> Result<Option<StoredFile>, StorageError> {
        yield_now().await;
        self.books.stored_file(id).await
    }

    async fn add_supporting_document(
        &self,
        document: &LiveSupportingDocument,
    ) -> Result<(), CreateError> {
        yield_now().await;
        self.books.add_supporting_document(document).await
    }

    async fn supporting_documents(&self) -> Result<Vec<LiveSupportingDocument>, StorageError> {
        yield_now().await;
        self.books.supporting_documents().await
    }

    async fn supporting_document(
        &self,
        id: &SupportingDocumentId,
    ) -> Result<Option<Stored<SupportingDocument>>, StorageError> {
        yield_now().await;
        self.books.supporting_document(id).await
    }

    async fn delete_supporting_document(
        &self,
        read: &LiveSupportingDocument,
    ) -> Result<(), UpdateError> {
        yield_now().await;
        self.books.delete_supporting_document(read).await
    }

    async fn download_request(
        &self,
        id: &SupportingDocumentId,
        at: DateTime<Utc>,
    ) -> Result<SignedRequest, StorageError> {
        yield_now().await;
        self.books.download_request(id, at).await
    }
}
