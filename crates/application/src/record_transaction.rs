//! Recording a transaction, and what every write to a transaction shares:
//! parsing the content the client sent, requiring open fiscal years, and the
//! one write that appends a revision.

use std::collections::BTreeSet;

use chrono::{DateTime, NaiveDate, Utc};
use domain::account_title::{AccountTitle, PurchaseTaxCategory, SalesTaxCategory, TaxCategory};
use domain::fiscal_year::{FiscalYearClosedError, OpenFiscalYear};
use domain::household_apportionment::{
    HouseholdPartOutOfRangeError, books_to_an_apportioned_expense,
};
use domain::ids::{
    AccountTitleId, PartnerId, RevisionNumber, SupportingDocumentId, TagId, TenantId, TransactionId,
};
use domain::money::PositiveMonetaryAmount;
use domain::monthly_summary::summary_deltas;
use domain::standard_account_titles::standard_account_titles;
use domain::supporting_document::SupportingDocument;
use domain::transaction::{
    Line, LiveUserTransaction, Side, Transaction, TransactionContent, TransactionContentError,
    UserTransaction, reference_changes,
};

use crate::change_account_title::AccountTitleNotFoundError;
use crate::change_partner::PartnerNotFoundError;
use crate::change_tag::TagNotFoundError;
use crate::download_supporting_document::SupportingDocumentNotFoundError;
use crate::household_apportionment::{
    HouseholdApportionmentWriteError, household_apportionment_write,
};
use crate::ports::{
    Books, ConflictError, Ledger, OwnItems, StorageError, TransactionWrite, WriteError,
};
use crate::principal::{NotAMemberError, Principal};
use crate::retry::retry_conflicts;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaxCategoryNotAllowedError {
    pub account_title_id: AccountTitleId,
    pub tax_category: TaxCategory,
}

/// A side as the client sent it: the account title by ID, and a tax category
/// only if the client named one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideInput {
    pub account_title_id: AccountTitleId,
    pub amount: PositiveMonetaryAmount,
    pub tax_category: Option<TaxCategory>,
}

/// A transaction's content as the client sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentInput {
    pub date: NaiveDate,
    pub lines: Vec<Line<SideInput>>,
    pub partners: BTreeSet<PartnerId>,
    pub tags: BTreeSet<TagId>,
    pub supporting_documents: BTreeSet<SupportingDocumentId>,
}

/// The tenant has another transaction with the ID: one with other content, or
/// one another user recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionIdTakenError {
    pub id: TransactionId,
}

/// The tenant has no transaction with this ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionNotFoundError {
    pub id: TransactionId,
}

/// The transaction is deleted, so it changes no more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionDeletedError {
    pub id: TransactionId,
}

/// The revision a change is based on is not the transaction's current one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleRevisionError {
    pub id: TransactionId,
    pub base: RevisionNumber,
    pub current: RevisionNumber,
}

/// No fiscal year of the tenant has a period containing the date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DateOutsideFiscalYearsError {
    pub date: NaiveDate,
}

/// The write would change the references of more account titles, partners,
/// tags, and supporting documents than the storage can change at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooManyChangesError;

/// The system made the transaction, so no user updates or deletes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemTransactionError {
    pub id: TransactionId,
}

/// Why a write to a transaction was refused. Only recording refuses with
/// `IdTaken`, and only updating and deleting with `NotFound`, `Deleted`,
/// `SystemTransaction`, and `StaleRevision`. Deleting parses no content, so it
/// refuses with none of `AccountTitleNotFound` to `Invalid`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteTransactionError {
    NotAMember(NotAMemberError),
    IdTaken(TransactionIdTakenError),
    NotFound(TransactionNotFoundError),
    Deleted(TransactionDeletedError),
    SystemTransaction(SystemTransactionError),
    StaleRevision(StaleRevisionError),
    AccountTitleNotFound(AccountTitleNotFoundError),
    TaxCategoryNotAllowed(TaxCategoryNotAllowedError),
    PartnerNotFound(PartnerNotFoundError),
    TagNotFound(TagNotFoundError),
    SupportingDocumentNotFound(SupportingDocumentNotFoundError),
    Invalid(TransactionContentError),
    DateOutsideFiscalYears(DateOutsideFiscalYearsError),
    FiscalYearClosed(FiscalYearClosedError),
    HouseholdPartOutOfRange(HouseholdPartOutOfRangeError),
    TooManyChanges(TooManyChangesError),
    Conflict(ConflictError),
    Storage(StorageError),
}

use WriteTransactionError as E;

impl From<HouseholdApportionmentWriteError> for WriteTransactionError {
    fn from(error: HouseholdApportionmentWriteError) -> Self {
        match error {
            HouseholdApportionmentWriteError::HouseholdPartOutOfRange(error) => {
                Self::HouseholdPartOutOfRange(error)
            }
            HouseholdApportionmentWriteError::Storage(error) => Self::Storage(error),
        }
    }
}

/// Records a new transaction under `id`, which the client chose. A retry, the
/// same content under the same ID from the same user, returns the stored
/// transaction instead of a refusal.
pub async fn record_transaction<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: TransactionId,
    input: ContentInput,
    at: DateTime<Utc>,
) -> Result<UserTransaction, WriteTransactionError> {
    let books = open(ledger, principal, tenant_id).await?;
    retry_conflicts(is_conflict, || async {
        let own = books.own_items().await.map_err(E::Storage)?;
        let content = content(input.clone(), &own)?;
        let years = open_years(&books, [content.date()]).await?;
        let by = principal.user_id().clone();
        let recorded: UserTransaction =
            LiveUserTransaction::create(id.clone(), content, by, at).into();
        match commit(&books, None, recorded.clone(), years).await {
            Err(E::IdTaken(_)) => retried(&books, &recorded).await,
            result => result,
        }
    })
    .await
}

pub(crate) fn is_conflict(error: &E) -> bool {
    matches!(error, E::Conflict(_))
}

/// The stored transaction `recorded` retries: one whose first revision has
/// the same content and was recorded by the same user.
async fn retried<B: Books>(books: &B, recorded: &UserTransaction) -> Result<UserTransaction, E> {
    let id = recorded.id();
    let taken = || E::IdTaken(TransactionIdTakenError { id: id.clone() });
    let revisions = books.revisions(id).await.map_err(E::Storage)?;
    let first = revisions.first().ok_or_else(taken)?;
    let mine = recorded.current();
    if first.content != mine.content || first.recorded_by != mine.recorded_by {
        return Err(taken());
    }
    match books.transaction(id).await.map_err(E::Storage)? {
        Some(Transaction::User(stored)) => Ok(stored),
        Some(Transaction::System(_)) | None => Err(taken()),
    }
}

/// The tenant's books, opened only for a member.
pub(crate) async fn open<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
) -> Result<L::Books, E> {
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    ledger.open(&access).await.map_err(E::Storage)
}

/// The content `input` describes, each side's tax category parsed or taken
/// from its account title's default. Refuses an account title, a partner, a
/// tag, or a supporting document the tenant does not have or has deleted.
pub(crate) fn content(input: ContentInput, own: &OwnItems) -> Result<TransactionContent, E> {
    let standard = standard_account_titles();
    let account_titles: Vec<&AccountTitle> = standard
        .iter()
        .chain(
            own.account_titles
                .iter()
                .filter(|t| !t.deleted)
                .map(|t| &t.value),
        )
        .collect();
    let side = |input: SideInput| {
        let account_title = account_titles
            .iter()
            .find(|account_title| account_title.id() == input.account_title_id)
            .ok_or_else(|| {
                E::AccountTitleNotFound(AccountTitleNotFoundError {
                    id: input.account_title_id.clone(),
                })
            })?;
        parse_side(account_title, input.amount, input.tax_category)
            .map_err(E::TaxCategoryNotAllowed)
    };
    let lines = input
        .lines
        .into_iter()
        .map(|line| {
            Ok(Line {
                sides: line.sides.try_map(&side)?,
                memo: line.memo,
            })
        })
        .collect::<Result<Vec<_>, E>>()?;
    let live_partner = |id: &&PartnerId| {
        own.partners
            .iter()
            .any(|p| !p.deleted && p.value.id == **id)
    };
    if let Some(id) = input.partners.iter().find(|id| !live_partner(id)) {
        return Err(E::PartnerNotFound(PartnerNotFoundError { id: id.clone() }));
    }
    let live_tag = |id: &&TagId| own.tags.iter().any(|t| !t.deleted && t.value.id == **id);
    if let Some(id) = input.tags.iter().find(|id| !live_tag(id)) {
        return Err(E::TagNotFound(TagNotFoundError { id: id.clone() }));
    }
    let live_document = |id: &&SupportingDocumentId| {
        own.supporting_documents
            .iter()
            .any(|d| matches!(d, SupportingDocument::Live(live) if live.id() == *id))
    };
    if let Some(id) = input
        .supporting_documents
        .iter()
        .find(|id| !live_document(id))
    {
        return Err(E::SupportingDocumentNotFound(
            SupportingDocumentNotFoundError { id: id.clone() },
        ));
    }
    TransactionContent::new(
        input.date,
        lines,
        input.partners,
        input.tags,
        input.supporting_documents,
    )
    .map_err(E::Invalid)
}

/// The fiscal years whose periods contain `dates`, each once, if every one
/// is open.
pub(crate) async fn open_years<B: Books>(
    books: &B,
    dates: impl IntoIterator<Item = NaiveDate>,
) -> Result<Vec<OpenFiscalYear>, E> {
    let stored = books.fiscal_years().await.map_err(E::Storage)?;
    let mut years: Vec<OpenFiscalYear> = Vec::new();
    for date in dates {
        let year = stored
            .iter()
            .find(|year| year.period().contains(date))
            .ok_or(E::DateOutsideFiscalYears(DateOutsideFiscalYearsError {
                date,
            }))?;
        if years.iter().all(|open| open.id() != year.id()) {
            years.push(year.clone().into_open().map_err(E::FiscalYearClosed)?);
        }
    }
    Ok(years)
}

/// The live transaction `id`, if a user made it and `base` is its current
/// revision.
pub(crate) async fn current<B: Books>(
    books: &B,
    id: &TransactionId,
    base: RevisionNumber,
) -> Result<LiveUserTransaction, E> {
    match books.transaction(id).await.map_err(E::Storage)? {
        None => Err(E::NotFound(TransactionNotFoundError { id: id.clone() })),
        Some(Transaction::System(_)) => Err(E::SystemTransaction(SystemTransactionError {
            id: id.clone(),
        })),
        Some(Transaction::User(UserTransaction::Deleted(_))) => {
            Err(E::Deleted(TransactionDeletedError { id: id.clone() }))
        }
        Some(Transaction::User(UserTransaction::Live(live))) if live.current.number != base => {
            Err(E::StaleRevision(StaleRevisionError {
                id: id.clone(),
                base,
                current: live.current.number,
            }))
        }
        Some(Transaction::User(UserTransaction::Live(live))) => Ok(live),
    }
}

/// The write that makes `transaction` current over `read`, the transaction as
/// read before (`None` when `transaction` is new), in the fiscal years
/// `years` of its dates before and after.
async fn change<B: Books>(
    books: &B,
    read: Option<&LiveUserTransaction>,
    transaction: UserTransaction,
    years: Vec<OpenFiscalYear>,
) -> Result<TransactionWrite, E> {
    let previous = read.map(|read| &read.current.content);
    let next = match &transaction {
        UserTransaction::Live(live) => Some(&live.current.content),
        UserTransaction::Deleted(_) => None,
    };
    let summary_deltas = summary_deltas(previous, next);
    let references = reference_changes(previous, next);
    let mut system_transactions = Vec::new();
    for year in &years {
        if books_to_an_apportioned_expense(&summary_deltas, year) {
            let write = household_apportionment_write(books, year, &summary_deltas).await?;
            system_transactions.push(write);
        }
    }
    Ok(TransactionWrite {
        based_on: read.map(|read| read.current.number),
        transaction,
        years,
        summary_deltas,
        references,
        system_transactions,
    })
}

pub(crate) async fn commit<B: Books>(
    books: &B,
    read: Option<&LiveUserTransaction>,
    transaction: UserTransaction,
    years: Vec<OpenFiscalYear>,
) -> Result<UserTransaction, E> {
    let write = change(books, read, transaction, years).await?;
    match books.write_transaction(&write).await {
        Ok(()) => Ok(write.transaction),
        Err(error) => Err(refusal(books, &write, error).await),
    }
}

/// The refusal of `write`, which the storage turned down with `error`.
async fn refusal<B: Books>(books: &B, write: &TransactionWrite, error: WriteError) -> E {
    let id = write.transaction.id();
    match (error, write.based_on) {
        (WriteError::Exists, _) => E::IdTaken(TransactionIdTakenError { id: id.clone() }),
        (WriteError::Stale, Some(base)) => or_conflict(current(books, id, base).await),
        (error, _) => shared_refusal(books, error).await,
    }
}

/// The refusal of a write to a transaction of either kind. A failed condition
/// is checked again against what is stored now, so the refusal names what
/// changed; if that check passes, another write won.
pub(crate) async fn shared_refusal<B: Books>(books: &B, error: WriteError) -> E {
    match error {
        WriteError::FiscalYearChanged(id) => match books.fiscal_year(&id).await {
            Ok(year) => year
                .and_then(|year| year.into_open().err())
                .map_or(E::Conflict(ConflictError), E::FiscalYearClosed),
            Err(error) => E::Storage(error),
        },
        WriteError::AccountTitleDeleted(id) => {
            E::AccountTitleNotFound(AccountTitleNotFoundError { id })
        }
        WriteError::PartnerDeleted(id) => E::PartnerNotFound(PartnerNotFoundError { id }),
        WriteError::TagDeleted(id) => E::TagNotFound(TagNotFoundError { id }),
        WriteError::SupportingDocumentDeleted(id) => {
            E::SupportingDocumentNotFound(SupportingDocumentNotFoundError { id })
        }
        WriteError::TooLarge => E::TooManyChanges(TooManyChangesError),
        WriteError::Exists | WriteError::Stale | WriteError::Conflict => E::Conflict(ConflictError),
        WriteError::Storage(error) => E::Storage(error),
    }
}

fn or_conflict<T>(check: Result<T, E>) -> E {
    check.err().unwrap_or(E::Conflict(ConflictError))
}

/// A side booked to `account_title`, with the tax category the client named
/// parsed into the type the account title's category allows, or the account
/// title's default when the client named none.
pub fn parse_side(
    account_title: &AccountTitle,
    amount: PositiveMonetaryAmount,
    tax_category: Option<TaxCategory>,
) -> Result<Side, TaxCategoryNotAllowedError> {
    let tax_category = tax_category
        .or(account_title.default_tax_category())
        .unwrap_or(TaxCategory::OutOfScope);
    side(account_title.id(), amount, tax_category)
}

/// A side booked to account title `id` with `tax_category` parsed into the
/// type the ID's category allows. Refuses 免税 on an asset or an expense, and
/// anything but 対象外 on a liability or equity. The repository reads stored
/// sides through it too.
pub fn side(
    id: AccountTitleId,
    amount: PositiveMonetaryAmount,
    tax_category: TaxCategory,
) -> Result<Side, TaxCategoryNotAllowedError> {
    let not_allowed = TaxCategoryNotAllowedError {
        account_title_id: id.clone(),
        tax_category,
    };
    let purchase = || match tax_category {
        TaxCategory::Taxable10 => Ok(PurchaseTaxCategory::Taxable10),
        TaxCategory::Taxable8 => Ok(PurchaseTaxCategory::Taxable8),
        TaxCategory::NonTaxable => Ok(PurchaseTaxCategory::NonTaxable),
        TaxCategory::OutOfScope => Ok(PurchaseTaxCategory::OutOfScope),
        TaxCategory::TaxExempt => Err(not_allowed.clone()),
    };
    let out_of_scope = || match tax_category {
        TaxCategory::OutOfScope => Ok(()),
        _ => Err(not_allowed.clone()),
    };
    Ok(match id {
        AccountTitleId::Asset(account_title_id) => Side::Asset {
            account_title_id,
            tax_category: purchase()?,
            amount,
        },
        AccountTitleId::Liability(account_title_id) => {
            out_of_scope()?;
            Side::Liability {
                account_title_id,
                amount,
            }
        }
        AccountTitleId::Equity(account_title_id) => {
            out_of_scope()?;
            Side::Equity {
                account_title_id,
                amount,
            }
        }
        AccountTitleId::Revenue(account_title_id) => Side::Revenue {
            account_title_id,
            tax_category: SalesTaxCategory::from(tax_category),
            amount,
        },
        AccountTitleId::Expense(account_title_id) => Side::Expense {
            account_title_id,
            tax_category: purchase()?,
            amount,
        },
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;

    use domain::account_title::Category;
    use domain::fiscal_year::{ConsumptionTaxMethod, FiscalYear, Period};
    use domain::ids::{AccountTitleIdSuffix, UserId};
    use domain::money::MonetaryAmount;
    use domain::monthly_summary::{Month, SideTotals};
    use domain::name::Name;
    use domain::supporting_document::ContentType;
    use domain::transaction::{LineSides, Revision, SystemTransactionSource};

    use super::*;
    use crate::add_account_title::add_account_title;
    use crate::change_account_title::{ChangeAccountTitleError, delete_account_title};
    use crate::change_household_apportionment::tests::{
        delete_apportionment, expense_id, set_share,
    };
    use crate::change_tag::delete_tag;
    use crate::create_partner::create_partner;
    use crate::create_tag::create_tag;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{
        TENANT_A, TENANT_B, account_title, calendar_year, chart, member_of, open_year, tenant,
        year_id,
    };
    use crate::upload_supporting_document::tests::{add_document, document_id};
    use crate::upload_supporting_document::{FileInput, request_supporting_document_upload};

    pub(crate) fn yen(amount: i64) -> PositiveMonetaryAmount {
        PositiveMonetaryAmount::new(MonetaryAmount::new(amount).unwrap()).unwrap()
    }

    pub(crate) fn day(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    pub(crate) fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).unwrap()
    }

    pub(crate) fn transaction_id(n: u8) -> TransactionId {
        TransactionId::new(format!("00000000-0000-4000-8000-0000000000{n:02x}")).unwrap()
    }

    pub(crate) fn input_side(id: AccountTitleId, amount: i64) -> SideInput {
        SideInput {
            account_title_id: id,
            amount: yen(amount),
            tax_category: None,
        }
    }

    /// A line debiting and crediting `amount` yen to the account titles named
    /// `debit` and `credit`, standard or listed in `own`.
    pub(crate) fn journal(
        debit: AccountTitleId,
        credit: AccountTitleId,
        amount: i64,
    ) -> Line<SideInput> {
        Line {
            sides: LineSides::Both {
                debit: input_side(debit, amount),
                credit: input_side(credit, amount),
            },
            memo: String::new(),
        }
    }

    pub(crate) fn id_of(name: &str) -> AccountTitleId {
        account_title(name).id()
    }

    pub(crate) fn input(date: NaiveDate, lines: Vec<Line<SideInput>>) -> ContentInput {
        ContentInput {
            date,
            lines,
            partners: BTreeSet::new(),
            tags: BTreeSet::new(),
            supporting_documents: BTreeSet::new(),
        }
    }

    /// 消耗品費 against 現金, `amount` yen on `date`.
    pub(crate) fn supplies(date: NaiveDate, amount: i64) -> ContentInput {
        input(
            date,
            vec![journal(id_of("消耗品費"), id_of("現金"), amount)],
        )
    }

    pub(crate) fn alice() -> Principal {
        member_of(&[TENANT_A])
    }

    /// A ledger where tenant `TENANT_A` has fiscal year 2026, open.
    pub(crate) fn ledger() -> InMemoryLedger {
        let ledger = InMemoryLedger::default();
        ledger.put_fiscal_year(&tenant(TENANT_A), open_year(2026).into());
        ledger
    }

    pub(crate) async fn record(
        ledger: &InMemoryLedger,
        input: ContentInput,
    ) -> Result<UserTransaction, WriteTransactionError> {
        record_as(ledger, transaction_id(1), input).await
    }

    pub(crate) async fn record_as(
        ledger: &InMemoryLedger,
        id: TransactionId,
        input: ContentInput,
    ) -> Result<UserTransaction, WriteTransactionError> {
        record_transaction(ledger, &alice(), &tenant(TENANT_A), id, input, at(1)).await
    }

    pub(crate) async fn stored(
        ledger: &InMemoryLedger,
        id: &TransactionId,
    ) -> Option<UserTransaction> {
        let access = alice().require_member(&tenant(TENANT_A)).unwrap();
        let books = ledger.open(&access).await.unwrap();
        match books.transaction(id).await.unwrap()? {
            Transaction::User(transaction) => Some(transaction),
            Transaction::System(system) => panic!("{system:?}"),
        }
    }

    /// Adds expense account title 書籍代 to tenant `TENANT_A` and returns its ID.
    pub(crate) async fn add_books(ledger: &InMemoryLedger) -> AccountTitleId {
        let id = AccountTitleId::new(
            Category::Expense,
            AccountTitleIdSuffix::new("own-1").unwrap(),
        );
        let name = Name::new("書籍代").unwrap();
        add_account_title(
            ledger,
            &alice(),
            &tenant(TENANT_A),
            id.clone(),
            name,
            "otherExpenses",
            Some(TaxCategory::Taxable10),
        )
        .await
        .unwrap();
        id
    }

    pub(crate) async fn add_partner(ledger: &InMemoryLedger, id: &str) -> PartnerId {
        let id = PartnerId::new(id).unwrap();
        let name = Name::new(format!("取引先{}", id.as_str())).unwrap();
        create_partner(ledger, &alice(), &tenant(TENANT_A), id.clone(), name)
            .await
            .unwrap();
        id
    }

    pub(crate) async fn add_tag(ledger: &InMemoryLedger, id: &str) -> TagId {
        let id = TagId::new(id).unwrap();
        let name = Name::new(format!("タグ{}", id.as_str())).unwrap();
        create_tag(ledger, &alice(), &tenant(TENANT_A), id.clone(), name)
            .await
            .unwrap();
        id
    }

    #[tokio::test]
    async fn records_a_balanced_transaction_as_its_first_revision_in_its_month() {
        let ledger = ledger();

        let recorded = record(&ledger, supplies(day(2026, 1, 15), 1_000))
            .await
            .unwrap();

        let side = |name: &str| parse_side(&account_title(name), yen(1_000), None).unwrap();
        let expected = UserTransaction::Live(LiveUserTransaction {
            id: transaction_id(1),
            current: Revision {
                number: RevisionNumber::FIRST,
                content: TransactionContent::new(
                    day(2026, 1, 15),
                    vec![Line {
                        sides: LineSides::Both {
                            debit: side("消耗品費"),
                            credit: side("現金"),
                        },
                        memo: String::new(),
                    }],
                    BTreeSet::new(),
                    BTreeSet::new(),
                    BTreeSet::new(),
                )
                .unwrap(),
                recorded_by: UserId::new("alice").unwrap(),
                recorded_at: at(1),
            },
        });
        assert_eq!(recorded, expected);
        assert_eq!(stored(&ledger, &transaction_id(1)).await, Some(expected));
        assert_eq!(
            ledger.monthly_summary(&tenant(TENANT_A), Month::of(day(2026, 1, 1))),
            BTreeMap::from([
                (
                    id_of("消耗品費"),
                    SideTotals {
                        debit: 1_000,
                        credit: 0
                    }
                ),
                (
                    id_of("現金"),
                    SideTotals {
                        debit: 0,
                        credit: 1_000
                    }
                ),
            ])
        );
    }

    #[tokio::test]
    async fn takes_the_tax_category_the_client_names_unless_the_account_title_forbids_it() {
        let ledger = ledger();
        let side = |name: &str, tax_category| SideInput {
            tax_category: Some(tax_category),
            ..input_side(id_of(name), 1_000)
        };
        let line = |debit, credit| Line {
            sides: LineSides::Both { debit, credit },
            memo: "コピー用紙".to_owned(),
        };

        let allowed = record(
            &ledger,
            input(
                day(2026, 1, 15),
                vec![line(
                    side("消耗品費", TaxCategory::Taxable8),
                    side("現金", TaxCategory::OutOfScope),
                )],
            ),
        )
        .await
        .unwrap();
        let forbidden = record(
            &ledger,
            input(
                day(2026, 1, 15),
                vec![line(
                    side("消耗品費", TaxCategory::Taxable8),
                    side("未払金", TaxCategory::Taxable10),
                )],
            ),
        )
        .await;

        let line = &allowed.current().content.lines()[0];
        assert_eq!(
            line.sides.debit().unwrap().tax_category(),
            TaxCategory::Taxable8
        );
        assert_eq!(line.memo, "コピー用紙");
        assert_eq!(
            forbidden,
            Err(E::TaxCategoryNotAllowed(TaxCategoryNotAllowedError {
                account_title_id: id_of("未払金"),
                tax_category: TaxCategory::Taxable10,
            }))
        );
    }

    #[tokio::test]
    async fn refuses_lines_that_do_not_balance_or_number_outside_one_to_fifty() {
        let ledger = ledger();
        let debit = |amount| Line {
            sides: LineSides::Debit(input_side(id_of("消耗品費"), amount)),
            memo: String::new(),
        };
        let credit = |amount| Line {
            sides: LineSides::Credit(input_side(id_of("現金"), amount)),
            memo: String::new(),
        };
        let lines = |count| vec![journal(id_of("消耗品費"), id_of("現金"), 1); count];

        let unbalanced = record(
            &ledger,
            input(day(2026, 1, 15), vec![debit(1_000), credit(999)]),
        )
        .await;
        let none = record(&ledger, input(day(2026, 1, 15), vec![])).await;
        let too_many = record(&ledger, input(day(2026, 1, 15), lines(51))).await;

        assert_eq!(
            unbalanced,
            Err(E::Invalid(TransactionContentError::Unbalanced {
                debit_total: 1_000,
                credit_total: 999
            }))
        );
        assert_eq!(none, Err(E::Invalid(TransactionContentError::NoLines)));
        assert_eq!(
            too_many,
            Err(E::Invalid(TransactionContentError::TooManyLines {
                count: 51
            }))
        );
        assert_eq!(stored(&ledger, &transaction_id(1)).await, None);
    }

    #[tokio::test]
    async fn refuses_an_account_title_partner_or_tag_the_tenant_lacks_or_deleted() {
        let ledger = ledger();
        let books = add_books(&ledger).await;
        delete_account_title(&ledger, &alice(), &tenant(TENANT_A), books.clone())
            .await
            .unwrap();
        let tag = add_tag(&ledger, "g-1").await;
        delete_tag(&ledger, &alice(), &tenant(TENANT_A), tag.clone())
            .await
            .unwrap();
        let with = |partners: &[&str], tags: &[TagId]| ContentInput {
            partners: partners
                .iter()
                .map(|p| PartnerId::new(*p).unwrap())
                .collect(),
            tags: tags.iter().cloned().collect(),
            ..supplies(day(2026, 1, 15), 1_000)
        };

        let account_title = record(
            &ledger,
            input(
                day(2026, 1, 15),
                vec![journal(books.clone(), id_of("現金"), 1)],
            ),
        )
        .await;
        let partner = record(&ledger, with(&["p-9"], &[])).await;
        let tag = record(&ledger, with(&[], &[tag])).await;

        assert_eq!(
            account_title,
            Err(E::AccountTitleNotFound(AccountTitleNotFoundError {
                id: books
            }))
        );
        assert_eq!(
            partner,
            Err(E::PartnerNotFound(PartnerNotFoundError {
                id: PartnerId::new("p-9").unwrap()
            }))
        );
        assert_eq!(
            tag,
            Err(E::TagNotFound(TagNotFoundError {
                id: TagId::new("g-1").unwrap()
            }))
        );
        assert_eq!(stored(&ledger, &transaction_id(1)).await, None);
    }

    #[tokio::test]
    async fn names_registered_supporting_documents_and_refuses_any_other() {
        let ledger = ledger();
        let registered = add_document(&ledger, "d-1").await;
        let pending = document_id("d-2");
        request_supporting_document_upload(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            pending.clone(),
            FileInput {
                file_name: "invoice.pdf".to_owned(),
                content_type: ContentType::Pdf,
                size: 1,
            },
            at(1),
        )
        .await
        .unwrap();
        let evidenced = |id: &SupportingDocumentId| ContentInput {
            supporting_documents: BTreeSet::from([id.clone()]),
            ..supplies(day(2026, 1, 15), 1_000)
        };

        let unregistered = record(&ledger, evidenced(&pending)).await;
        let unknown = record(&ledger, evidenced(&document_id("d-9"))).await;
        let recorded = record(&ledger, evidenced(&registered)).await.unwrap();

        let not_found = |id| {
            Err(E::SupportingDocumentNotFound(
                SupportingDocumentNotFoundError { id },
            ))
        };
        assert_eq!(unregistered, not_found(pending));
        assert_eq!(unknown, not_found(document_id("d-9")));
        assert_eq!(
            recorded.current().content.supporting_documents(),
            &BTreeSet::from([registered.clone()])
        );
    }

    #[tokio::test]
    async fn books_a_date_to_the_year_whose_period_holds_it_and_refuses_one_outside_or_closed() {
        let ledger = ledger();
        let closed = open_year(2027).close(UserId::new("alice").unwrap(), at(0));
        ledger.put_fiscal_year(&tenant(TENANT_A), closed.into());
        let half = Period::new(day(2025, 4, 1), day(2025, 9, 30)).unwrap();
        let half = OpenFiscalYear::new(year_id(2025), half, ConsumptionTaxMethod::Exempt);
        ledger.put_fiscal_year(&tenant(TENANT_A), half.into());

        let inside = record_as(&ledger, transaction_id(2), supplies(day(2025, 9, 30), 1)).await;
        let outside = record(&ledger, supplies(day(2025, 10, 1), 1_000)).await;
        let closed = record(&ledger, supplies(day(2027, 1, 1), 1_000)).await;

        assert!(inside.is_ok(), "{inside:?}");
        assert_eq!(
            outside,
            Err(E::DateOutsideFiscalYears(DateOutsideFiscalYearsError {
                date: day(2025, 10, 1)
            }))
        );
        assert_eq!(
            closed,
            Err(E::FiscalYearClosed(FiscalYearClosedError {
                period: calendar_year(2027)
            }))
        );
    }

    #[tokio::test]
    async fn returns_the_stored_transaction_when_its_recorder_retries_the_same_content() {
        let ledger = ledger();
        let bob = Principal::new(UserId::new("bob").unwrap(), vec![tenant(TENANT_A)]);

        let first = record(&ledger, supplies(day(2026, 1, 15), 1_000))
            .await
            .unwrap();
        let retry = record_transaction(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            transaction_id(1),
            supplies(day(2026, 1, 15), 1_000),
            at(2),
        )
        .await;
        let other_content = record(&ledger, supplies(day(2026, 1, 15), 1_200)).await;
        let other_user = record_transaction(
            &ledger,
            &bob,
            &tenant(TENANT_A),
            transaction_id(1),
            supplies(day(2026, 1, 15), 1_000),
            at(2),
        )
        .await;

        assert_eq!(retry, Ok(first));
        let taken = Err(E::IdTaken(TransactionIdTakenError {
            id: transaction_id(1),
        }));
        assert_eq!(other_content, taken);
        assert_eq!(other_user, taken);
        assert_eq!(
            ledger.monthly_summary(&tenant(TENANT_A), Month::of(day(2026, 1, 1)))[&id_of("現金")],
            SideTotals {
                debit: 0,
                credit: 1_000
            }
        );
    }

    #[tokio::test]
    async fn leaves_the_system_transaction_alone_when_the_transaction_books_to_no_apportioned_expense()
     {
        let ledger = ledger();
        set_share(&ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();
        let access = alice().require_member(&tenant(TENANT_A)).unwrap();
        let books = ledger.open(&access).await.unwrap();
        let year = ledger
            .fiscal_year(&tenant(TENANT_A), &year_id(2026))
            .unwrap();
        let recorded = record(&ledger, supplies(day(2026, 1, 15), 1)).await;

        let write = change(
            &books,
            None,
            recorded.unwrap(),
            vec![year.into_open().unwrap()],
        )
        .await;

        assert_eq!(write.unwrap().system_transactions, []);
    }

    /// The ID of the system transaction that apportions 地代家賃.
    async fn apportioned_rent(ledger: &InMemoryLedger) -> TransactionId {
        let rent = vec![journal(id_of("地代家賃"), id_of("現金"), 10_000)];
        record_as(ledger, transaction_id(9), input(day(2026, 1, 25), rent))
            .await
            .unwrap();
        set_share(ledger, &expense_id("地代家賃"), 60)
            .await
            .unwrap();
        let access = alice().require_member(&tenant(TENANT_A)).unwrap();
        let books = ledger.open(&access).await.unwrap();
        let source = SystemTransactionSource::HouseholdApportionment;
        let year = year_id(2026);
        let system = books.system_transaction(&year, &source).await.unwrap();
        system.unwrap().id
    }

    #[tokio::test]
    async fn refuses_the_id_of_a_system_transaction() {
        let ledger = ledger();
        let id = apportioned_rent(&ledger).await;

        let refused = record_as(&ledger, id.clone(), supplies(day(2026, 1, 15), 1)).await;

        assert_eq!(refused, Err(E::IdTaken(TransactionIdTakenError { id })));
    }

    #[tokio::test]
    async fn refuses_the_id_of_a_deleted_system_transaction() {
        let ledger = ledger();
        let id = apportioned_rent(&ledger).await;
        delete_apportionment(&ledger, &expense_id("地代家賃"))
            .await
            .unwrap();

        let refused = record_as(&ledger, id.clone(), supplies(day(2026, 1, 15), 1)).await;

        assert_eq!(refused, Err(E::IdTaken(TransactionIdTakenError { id })));
    }

    #[tokio::test]
    async fn keeps_each_tenants_transactions_and_items_apart() {
        let ledger = ledger();
        let partner = add_partner(&ledger, "p-1").await;
        let document = add_document(&ledger, "d-1").await;
        let bob = member_of(&[TENANT_B]);
        ledger.put_fiscal_year(&tenant(TENANT_B), open_year(2026).into());
        record(&ledger, supplies(day(2026, 1, 15), 1_000))
            .await
            .unwrap();

        let own_id = record_transaction(
            &ledger,
            &bob,
            &tenant(TENANT_B),
            transaction_id(1),
            supplies(day(2026, 1, 15), 500),
            at(2),
        )
        .await;
        let others_partner = record_transaction(
            &ledger,
            &bob,
            &tenant(TENANT_B),
            transaction_id(2),
            ContentInput {
                partners: BTreeSet::from([partner.clone()]),
                ..supplies(day(2026, 1, 15), 500)
            },
            at(2),
        )
        .await;

        let others_document = record_transaction(
            &ledger,
            &bob,
            &tenant(TENANT_B),
            transaction_id(3),
            ContentInput {
                supporting_documents: BTreeSet::from([document.clone()]),
                ..supplies(day(2026, 1, 15), 500)
            },
            at(2),
        )
        .await;

        assert!(own_id.is_ok(), "{own_id:?}");
        assert_eq!(
            others_partner,
            Err(E::PartnerNotFound(PartnerNotFoundError { id: partner }))
        );
        assert_eq!(
            others_document,
            Err(E::SupportingDocumentNotFound(
                SupportingDocumentNotFoundError { id: document }
            ))
        );
        let month = Month::of(day(2026, 1, 1));
        assert_eq!(
            ledger.monthly_summary(&tenant(TENANT_A), month)[&id_of("現金")].credit,
            1_000
        );
        assert_eq!(
            ledger.monthly_summary(&tenant(TENANT_B), month)[&id_of("現金")].credit,
            500
        );
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = ledger();

        let recorded = record_transaction(
            &ledger,
            &alice(),
            &tenant(TENANT_B),
            transaction_id(1),
            supplies(day(2026, 1, 15), 1),
            at(1),
        )
        .await;

        assert_eq!(
            recorded,
            Err(E::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }

    #[tokio::test]
    async fn keeps_an_own_item_in_use_while_a_transaction_names_it() {
        let ledger = ledger();
        let books = add_books(&ledger).await;

        record(
            &ledger,
            input(
                day(2026, 1, 15),
                vec![
                    journal(books.clone(), id_of("現金"), 1),
                    journal(books.clone(), id_of("現金"), 2),
                ],
            ),
        )
        .await
        .unwrap();
        let deleted =
            delete_account_title(&ledger, &alice(), &tenant(TENANT_A), books.clone()).await;

        assert!(
            matches!(deleted, Err(ChangeAccountTitleError::InUse(_))),
            "{deleted:?}"
        );
    }

    #[tokio::test]
    async fn refuses_a_write_that_changes_more_references_than_the_storage_holds() {
        let ledger = ledger();
        let mut tags = BTreeSet::new();
        for n in 0..97 {
            tags.insert(add_tag(&ledger, &format!("g-{n:02}")).await);
        }
        let named = |tags: BTreeSet<TagId>| ContentInput {
            tags,
            ..supplies(day(2026, 1, 15), 1)
        };
        let fewer: BTreeSet<_> = tags.iter().skip(1).cloned().collect();

        let too_many = record(&ledger, named(tags)).await;
        let most = record(&ledger, named(fewer)).await;

        assert_eq!(too_many, Err(E::TooManyChanges(TooManyChangesError)));
        assert!(most.is_ok(), "{most:?}");
    }

    #[tokio::test]
    async fn names_the_current_revision_when_another_write_moved_it_during_the_write() {
        let ledger = ledger();
        let recorded = record(&ledger, supplies(day(2026, 1, 15), 1))
            .await
            .unwrap();
        let UserTransaction::Live(read) = recorded else {
            unreachable!()
        };
        let access = alice().require_member(&tenant(TENANT_A)).unwrap();
        let books = ledger.open(&access).await.unwrap();
        let write = change(
            &books,
            Some(&read),
            read.update(
                read.current.content.clone(),
                read.current.recorded_by.clone(),
                at(2),
            )
            .into(),
            vec![open_year(2026)],
        )
        .await
        .unwrap();

        let unmoved = refusal(&books, &write, WriteError::Stale).await;
        books.write_transaction(&write).await.unwrap();
        let moved = refusal(&books, &write, WriteError::Stale).await;

        assert_eq!(unmoved, E::Conflict(ConflictError));
        assert_eq!(
            moved,
            E::StaleRevision(StaleRevisionError {
                id: transaction_id(1),
                base: RevisionNumber::FIRST,
                current: RevisionNumber::FIRST.next(),
            })
        );
    }

    #[tokio::test]
    async fn names_the_closed_year_when_a_year_changed_during_the_write_and_else_a_conflict() {
        let ledger = ledger();
        let access = alice().require_member(&tenant(TENANT_A)).unwrap();
        let books = ledger.open(&access).await.unwrap();
        let open = open_year(2026);
        let write = change(
            &books,
            None,
            record(&ledger, supplies(day(2026, 1, 15), 1))
                .await
                .unwrap(),
            vec![open.clone()],
        )
        .await
        .unwrap();
        let changed = WriteError::FiscalYearChanged(year_id(2026));

        let still_open = refusal(&books, &write, changed.clone()).await;
        ledger.put_fiscal_year(
            &tenant(TENANT_A),
            FiscalYear::from(open.close(UserId::new("bob").unwrap(), at(5))),
        );
        let now_closed = refusal(&books, &write, changed).await;

        assert_eq!(still_open, E::Conflict(ConflictError));
        assert_eq!(
            now_closed,
            E::FiscalYearClosed(FiscalYearClosedError {
                period: calendar_year(2026)
            })
        );
    }

    fn side(
        account_title: &AccountTitle,
        tax_category: Option<TaxCategory>,
    ) -> Result<Side, TaxCategoryNotAllowedError> {
        let amount = PositiveMonetaryAmount::new(MonetaryAmount::new(1_000).unwrap()).unwrap();
        parse_side(account_title, amount, tax_category)
    }

    #[test]
    fn books_the_side_to_the_account_title() {
        let cash = account_title("現金");
        let side = side(&cash, None).unwrap();
        assert_eq!(side.account_title_id(), cash.id());
        assert_eq!(side.amount().value(), 1_000);
    }

    #[test]
    fn holds_the_account_title_default_when_the_client_names_none() {
        for (name, default) in [
            ("有価証券", TaxCategory::NonTaxable),
            ("売上高", TaxCategory::Taxable10),
            ("租税公課", TaxCategory::OutOfScope),
            ("消耗品費", TaxCategory::Taxable10),
        ] {
            let side = side(&account_title(name), None).unwrap();
            assert_eq!(side.tax_category(), default, "{name}");
        }
    }

    #[test]
    fn allows_tax_exempt_on_revenue_only() {
        for account_title in chart() {
            let side = side(&account_title, Some(TaxCategory::TaxExempt));
            if matches!(account_title, AccountTitle::Revenue(_)) {
                assert_eq!(side.unwrap().tax_category(), TaxCategory::TaxExempt);
            } else {
                assert_eq!(
                    side,
                    Err(TaxCategoryNotAllowedError {
                        account_title_id: account_title.id(),
                        tax_category: TaxCategory::TaxExempt,
                    }),
                    "{}",
                    account_title.name()
                );
            }
        }
    }

    #[test]
    fn holds_every_purchase_tax_category_on_assets_and_expenses() {
        for account_title in [account_title("現金"), account_title("消耗品費")] {
            for tax_category in [
                TaxCategory::Taxable10,
                TaxCategory::Taxable8,
                TaxCategory::NonTaxable,
                TaxCategory::OutOfScope,
            ] {
                let side = side(&account_title, Some(tax_category)).unwrap();
                assert_eq!(side.tax_category(), tax_category);
            }
        }
    }

    #[test]
    fn allows_nothing_but_out_of_scope_on_liabilities_and_equity() {
        for name in ["未払金", "事業主借", "元入金"] {
            let account_title = account_title(name);
            for tax_category in [
                TaxCategory::Taxable10,
                TaxCategory::Taxable8,
                TaxCategory::NonTaxable,
            ] {
                assert_eq!(
                    side(&account_title, Some(tax_category)),
                    Err(TaxCategoryNotAllowedError {
                        account_title_id: account_title.id(),
                        tax_category,
                    })
                );
            }
            for tax_category in [Some(TaxCategory::OutOfScope), None] {
                assert_eq!(
                    side(&account_title, tax_category).unwrap().tax_category(),
                    TaxCategory::OutOfScope
                );
            }
        }
    }
}
