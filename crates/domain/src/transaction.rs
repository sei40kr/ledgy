use std::collections::BTreeSet;

use chrono::{DateTime, NaiveDate, Utc};

use crate::account_title::{PurchaseTaxCategory, SalesTaxCategory, TaxCategory};
use crate::ids::{
    AccountTitleId, AssetAccountTitleId, EquityAccountTitleId, ExpenseAccountTitleId,
    LiabilityAccountTitleId, PartnerId, RevenueAccountTitleId, RevisionNumber,
    SupportingDocumentId, TagId, TransactionId, UserId,
};
use crate::money::{MAX_SAFE_YEN, PositiveMonetaryAmount};
use crate::monthly_summary::Month;
use crate::spelling::spellings;
use crate::standard_account_titles::standard_account_titles;

pub const MAX_LINES: usize = 50;

const _: () = assert!(
    (MAX_LINES as i64).checked_mul(MAX_SAFE_YEN).is_some(),
    "a transaction's debit or credit total must fit an i64"
);

/// One side of a line: a positive amount booked to an account title, named by
/// an ID of its category, with a tax category of the type that category
/// allows. Liabilities and equity carry nothing but 対象外, so their sides hold
/// no tax category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Side {
    Asset {
        account_title_id: AssetAccountTitleId,
        tax_category: PurchaseTaxCategory,
        amount: PositiveMonetaryAmount,
    },
    Liability {
        account_title_id: LiabilityAccountTitleId,
        amount: PositiveMonetaryAmount,
    },
    Equity {
        account_title_id: EquityAccountTitleId,
        amount: PositiveMonetaryAmount,
    },
    Revenue {
        account_title_id: RevenueAccountTitleId,
        tax_category: SalesTaxCategory,
        amount: PositiveMonetaryAmount,
    },
    Expense {
        account_title_id: ExpenseAccountTitleId,
        tax_category: PurchaseTaxCategory,
        amount: PositiveMonetaryAmount,
    },
}

impl Side {
    pub fn account_title_id(&self) -> AccountTitleId {
        match self {
            Self::Asset {
                account_title_id, ..
            } => AccountTitleId::Asset(account_title_id.clone()),
            Self::Liability {
                account_title_id, ..
            } => AccountTitleId::Liability(account_title_id.clone()),
            Self::Equity {
                account_title_id, ..
            } => AccountTitleId::Equity(account_title_id.clone()),
            Self::Revenue {
                account_title_id, ..
            } => AccountTitleId::Revenue(account_title_id.clone()),
            Self::Expense {
                account_title_id, ..
            } => AccountTitleId::Expense(account_title_id.clone()),
        }
    }

    pub fn amount(&self) -> PositiveMonetaryAmount {
        match self {
            Self::Asset { amount, .. }
            | Self::Liability { amount, .. }
            | Self::Equity { amount, .. }
            | Self::Revenue { amount, .. }
            | Self::Expense { amount, .. } => *amount,
        }
    }

    /// 対象外 on a liability or equity, the only tax category they carry.
    pub fn tax_category(&self) -> TaxCategory {
        match self {
            Self::Asset { tax_category, .. } | Self::Expense { tax_category, .. } => {
                (*tax_category).into()
            }
            Self::Revenue { tax_category, .. } => (*tax_category).into(),
            Self::Liability { .. } | Self::Equity { .. } => TaxCategory::OutOfScope,
        }
    }
}

/// The sides of a line: a debit side, a credit side, or both. The two sides of
/// one line need not be equal; only the transaction's totals must balance.
/// `S` is a [`Side`] except where a side is not parsed yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineSides<S = Side> {
    Debit(S),
    Credit(S),
    Both { debit: S, credit: S },
}

impl<S> LineSides<S> {
    pub fn debit(&self) -> Option<&S> {
        match self {
            Self::Debit(debit) | Self::Both { debit, .. } => Some(debit),
            Self::Credit(_) => None,
        }
    }

    pub fn credit(&self) -> Option<&S> {
        match self {
            Self::Credit(credit) | Self::Both { credit, .. } => Some(credit),
            Self::Debit(_) => None,
        }
    }

    /// The same sides with each one converted by `convert`, debit first.
    pub fn try_map<T, E>(
        self,
        mut convert: impl FnMut(S) -> Result<T, E>,
    ) -> Result<LineSides<T>, E> {
        Ok(match self {
            Self::Debit(debit) => LineSides::Debit(convert(debit)?),
            Self::Credit(credit) => LineSides::Credit(convert(credit)?),
            Self::Both { debit, credit } => LineSides::Both {
                debit: convert(debit)?,
                credit: convert(credit)?,
            },
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line<S = Side> {
    pub sides: LineSides<S>,
    pub memo: String,
}

/// The content of one version of a transaction. Its lines number from 1 to
/// [`MAX_LINES`] and their debits and credits balance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionContent {
    date: NaiveDate,
    lines: Vec<Line>,
    partners: BTreeSet<PartnerId>,
    tags: BTreeSet<TagId>,
    supporting_documents: BTreeSet<SupportingDocumentId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionContentError {
    NoLines,
    TooManyLines { count: usize },
    Unbalanced { debit_total: i64, credit_total: i64 },
}

impl TransactionContent {
    /// Refuses no lines, more than [`MAX_LINES`], and lines whose debits and
    /// credits differ.
    pub fn new(
        date: NaiveDate,
        lines: Vec<Line>,
        partners: BTreeSet<PartnerId>,
        tags: BTreeSet<TagId>,
        supporting_documents: BTreeSet<SupportingDocumentId>,
    ) -> Result<Self, TransactionContentError> {
        if lines.is_empty() {
            return Err(TransactionContentError::NoLines);
        }
        if lines.len() > MAX_LINES {
            return Err(TransactionContentError::TooManyLines { count: lines.len() });
        }
        let total = |side: fn(&LineSides) -> Option<&Side>| -> i64 {
            lines
                .iter()
                .filter_map(|line| side(&line.sides))
                .map(|side| side.amount().value())
                .sum()
        };
        let (debit_total, credit_total) = (total(LineSides::debit), total(LineSides::credit));
        if debit_total != credit_total {
            return Err(TransactionContentError::Unbalanced {
                debit_total,
                credit_total,
            });
        }
        Ok(Self {
            date,
            lines,
            partners,
            tags,
            supporting_documents,
        })
    }

    pub fn date(&self) -> NaiveDate {
        self.date
    }

    /// The month the date falls in, which decides the monthly summary the
    /// content counts toward.
    pub fn month(&self) -> Month {
        Month::of(self.date)
    }

    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    pub fn partners(&self) -> &BTreeSet<PartnerId> {
        &self.partners
    }

    pub fn tags(&self) -> &BTreeSet<TagId> {
        &self.tags
    }

    pub fn supporting_documents(&self) -> &BTreeSet<SupportingDocumentId> {
        &self.supporting_documents
    }

    /// Every account title the lines book to.
    pub fn account_title_ids(&self) -> BTreeSet<AccountTitleId> {
        self.lines
            .iter()
            .flat_map(|line| [line.sides.debit(), line.sides.credit()])
            .flatten()
            .map(Side::account_title_id)
            .collect()
    }

    /// The tenant's own account titles, partners, tags, and supporting
    /// documents the content names.
    pub fn own_references(&self) -> OwnReferences {
        let standard: BTreeSet<_> = standard_account_titles()
            .iter()
            .map(|account_title| account_title.id())
            .collect();
        OwnReferences {
            account_titles: &self.account_title_ids() - &standard,
            partners: self.partners.clone(),
            tags: self.tags.clone(),
            supporting_documents: self.supporting_documents.clone(),
        }
    }
}

/// The tenant's own account titles, partners, tags, and supporting documents
/// some content names. A standard account title is no tenant's own.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OwnReferences {
    pub account_titles: BTreeSet<AccountTitleId>,
    pub partners: BTreeSet<PartnerId>,
    pub tags: BTreeSet<TagId>,
    pub supporting_documents: BTreeSet<SupportingDocumentId>,
}

impl OwnReferences {
    fn minus(&self, other: &Self) -> Self {
        Self {
            account_titles: &self.account_titles - &other.account_titles,
            partners: &self.partners - &other.partners,
            tags: &self.tags - &other.tags,
            supporting_documents: &self.supporting_documents - &other.supporting_documents,
        }
    }

    pub fn len(&self) -> usize {
        self.account_titles.len()
            + self.partners.len()
            + self.tags.len()
            + self.supporting_documents.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// What one write to a transaction starts and stops referencing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReferenceChanges {
    pub added: OwnReferences,
    pub removed: OwnReferences,
}

/// The references one write to a transaction changes, given its content
/// before the write (`None` for a creation) and after it (`None` for a
/// deletion). A reference both contents make is in neither set, so each item
/// counts once per transaction however often its lines name it.
pub fn reference_changes(
    previous: Option<&TransactionContent>,
    next: Option<&TransactionContent>,
) -> ReferenceChanges {
    let references =
        |content: Option<&TransactionContent>| content.map(TransactionContent::own_references);
    let (previous, next) = (
        references(previous).unwrap_or_default(),
        references(next).unwrap_or_default(),
    );
    ReferenceChanges {
        added: next.minus(&previous),
        removed: previous.minus(&next),
    }
}

/// The full content of a transaction at one point in its history, with who
/// recorded it and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revision {
    pub number: RevisionNumber,
    pub content: TransactionContent,
    pub recorded_by: UserId,
    pub recorded_at: DateTime<Utc>,
}

/// The origin of a transaction a user made, which any user of the tenant may
/// update and delete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserOrigin;

/// The Ledgy feature that made a transaction on its own. Only that feature
/// updates or deletes the transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemOrigin {
    #[cfg(any(test, feature = "fakes"))]
    Test,
}

spellings!(SystemOrigin {
    #[cfg(any(test, feature = "fakes"))]
    Test => "test",
});

/// What made a transaction. It never changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    User,
    System(SystemOrigin),
}

impl Origin {
    pub fn system(self) -> Option<SystemOrigin> {
        match self {
            Self::User => None,
            Self::System(origin) => Some(origin),
        }
    }
}

impl From<UserOrigin> for Origin {
    fn from(_: UserOrigin) -> Self {
        Self::User
    }
}

impl From<SystemOrigin> for Origin {
    fn from(origin: SystemOrigin) -> Self {
        Self::System(origin)
    }
}

/// An origin whose type tells a user's transaction from the system's.
/// [`Origin`] is not one, so a transaction as read from storage can be neither
/// updated nor deleted before its origin is checked.
pub trait KnownOrigin: Copy + Into<Origin> {}

impl KnownOrigin for UserOrigin {}
impl KnownOrigin for SystemOrigin {}

/// A transaction as of its current revision, which counts toward the
/// summaries, the ledgers, and the trial balance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveTransaction<O = Origin> {
    pub id: TransactionId,
    pub origin: O,
    pub current: Revision,
}

/// A soft-deleted transaction. Its current revision is the deletion, carrying
/// the content it had, and it counts toward nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedTransaction {
    pub id: TransactionId,
    pub origin: Origin,
    pub current: Revision,
}

/// A stored transaction, live or deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transaction {
    Live(LiveTransaction),
    Deleted(DeletedTransaction),
}

/// What a revision did to its transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevisionAction {
    Record,
    Update,
    Delete,
}

spellings!(RevisionAction {
    Record => "record",
    Update => "update",
    Delete => "delete",
});

impl Transaction {
    pub fn id(&self) -> &TransactionId {
        match self {
            Self::Live(live) => &live.id,
            Self::Deleted(deleted) => &deleted.id,
        }
    }

    pub fn origin(&self) -> Origin {
        match self {
            Self::Live(live) => live.origin,
            Self::Deleted(deleted) => deleted.origin,
        }
    }

    pub fn current(&self) -> &Revision {
        match self {
            Self::Live(live) => &live.current,
            Self::Deleted(deleted) => &deleted.current,
        }
    }

    /// What revision `number` did: the first records the transaction, the
    /// current revision of a deleted transaction deletes it, and every other
    /// revision updates it.
    pub fn action(&self, number: RevisionNumber) -> RevisionAction {
        match self {
            _ if number == RevisionNumber::FIRST => RevisionAction::Record,
            Self::Deleted(deleted) if number == deleted.current.number => RevisionAction::Delete,
            _ => RevisionAction::Update,
        }
    }
}

impl<O: Into<Origin>> From<LiveTransaction<O>> for Transaction {
    fn from(live: LiveTransaction<O>) -> Self {
        Self::Live(LiveTransaction {
            id: live.id,
            origin: live.origin.into(),
            current: live.current,
        })
    }
}

impl From<DeletedTransaction> for Transaction {
    fn from(deleted: DeletedTransaction) -> Self {
        Self::Deleted(deleted)
    }
}

impl LiveTransaction {
    /// The transaction, if a user made it.
    pub fn by_user(self) -> Option<LiveTransaction<UserOrigin>> {
        self.by(UserOrigin)
    }

    /// The transaction, if the feature `origin` names made it.
    pub fn by_system(self, origin: SystemOrigin) -> Option<LiveTransaction<SystemOrigin>> {
        self.by(origin)
    }

    fn by<O: KnownOrigin>(self, origin: O) -> Option<LiveTransaction<O>> {
        (self.origin == origin.into()).then_some(LiveTransaction {
            id: self.id,
            origin,
            current: self.current,
        })
    }
}

impl<O> LiveTransaction<O> {
    /// A new transaction, at its first revision.
    pub fn create(
        id: TransactionId,
        origin: O,
        content: TransactionContent,
        recorded_by: UserId,
        recorded_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id,
            origin,
            current: Revision {
                number: RevisionNumber::FIRST,
                content,
                recorded_by,
                recorded_at,
            },
        }
    }
}

impl<O: KnownOrigin> LiveTransaction<O> {
    /// The transaction with `content` recorded as its next revision.
    pub fn update(
        &self,
        content: TransactionContent,
        recorded_by: UserId,
        recorded_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id: self.id.clone(),
            origin: self.origin,
            current: Revision {
                number: self.current.number.next(),
                content,
                recorded_by,
                recorded_at,
            },
        }
    }

    /// The transaction with a copy of its content recorded as its next
    /// revision, which deletes it.
    pub fn delete(&self, recorded_by: UserId, recorded_at: DateTime<Utc>) -> DeletedTransaction {
        let Self {
            id,
            origin,
            current,
        } = self.update(self.current.content.clone(), recorded_by, recorded_at);
        DeletedTransaction {
            id,
            origin: origin.into(),
            current,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_title::AccountTitle;
    use crate::fixtures::*;
    use crate::ids::AccountTitleIdSuffix;

    #[test]
    fn accepts_lines_whose_debits_and_credits_balance() {
        let lines = vec![
            journal(&supplies(), &cash(), 1_000),
            debit(&rent(), 500),
            credit(&cash(), 300),
            credit(&payable(), 200),
        ];
        let content = TransactionContent::new(
            date(2026, 1, 15),
            lines.clone(),
            BTreeSet::new(),
            BTreeSet::new(),
            BTreeSet::new(),
        )
        .unwrap();
        assert_eq!(content.lines(), lines);
    }

    #[test]
    fn refuses_lines_whose_debits_and_credits_differ() {
        let result = TransactionContent::new(
            date(2026, 1, 15),
            vec![debit(&supplies(), 1_000), credit(&cash(), 999)],
            BTreeSet::new(),
            BTreeSet::new(),
            BTreeSet::new(),
        );
        assert_eq!(
            result,
            Err(TransactionContentError::Unbalanced {
                debit_total: 1_000,
                credit_total: 999,
            })
        );
    }

    #[test]
    fn refuses_no_lines() {
        let result = TransactionContent::new(
            date(2026, 1, 15),
            vec![],
            BTreeSet::new(),
            BTreeSet::new(),
            BTreeSet::new(),
        );
        assert_eq!(result, Err(TransactionContentError::NoLines));
    }

    #[test]
    fn accepts_at_most_fifty_lines() {
        let lines = |count| vec![journal(&supplies(), &cash(), 1); count];
        let new = |lines| {
            TransactionContent::new(
                date(2026, 1, 15),
                lines,
                BTreeSet::new(),
                BTreeSet::new(),
                BTreeSet::new(),
            )
        };
        assert!(new(lines(MAX_LINES)).is_ok());
        assert_eq!(
            new(lines(MAX_LINES + 1)),
            Err(TransactionContentError::TooManyLines { count: 51 })
        );
    }

    #[test]
    fn names_any_number_of_partners_tags_and_supporting_documents() {
        let partners = BTreeSet::from([
            PartnerId::new("p-1").unwrap(),
            PartnerId::new("p-2").unwrap(),
        ]);
        let tags = BTreeSet::from([TagId::new("t-1").unwrap()]);
        let content = TransactionContent::new(
            date(2026, 1, 15),
            vec![journal(&supplies(), &cash(), 1_000)],
            partners.clone(),
            tags.clone(),
            BTreeSet::new(),
        )
        .unwrap();
        assert_eq!(content.partners(), &partners);
        assert_eq!(content.tags(), &tags);
        assert!(content.supporting_documents().is_empty());
    }

    /// Expense account title 書籍代, one of the tenant's own.
    fn books() -> AccountTitle {
        AccountTitle::Expense(crate::account_title::Expense::new(
            ExpenseAccountTitleId::new(AccountTitleIdSuffix::new("own-1").unwrap()),
            crate::name::Name::new("書籍代").unwrap(),
            true,
            crate::account_title::ExpenseLine::OtherExpenses,
            PurchaseTaxCategory::Taxable10,
        ))
    }

    fn named(
        lines: Vec<Line>,
        partners: &[&str],
        tags: &[&str],
        documents: &[&str],
    ) -> TransactionContent {
        TransactionContent::new(
            date(2026, 1, 15),
            lines,
            partners
                .iter()
                .map(|p| PartnerId::new(*p).unwrap())
                .collect(),
            tags.iter().map(|t| TagId::new(*t).unwrap()).collect(),
            documents
                .iter()
                .map(|d| SupportingDocumentId::new(*d).unwrap())
                .collect(),
        )
        .unwrap()
    }

    #[test]
    fn references_each_own_item_once_and_no_standard_account_title() {
        let content = named(
            vec![
                journal(&books(), &cash(), 1_000),
                journal(&books(), &cash(), 500),
            ],
            &["p-1"],
            &["t-1"],
            &["d-1"],
        );

        let changes = reference_changes(None, Some(&content));

        assert_eq!(
            changes.added,
            OwnReferences {
                account_titles: BTreeSet::from([books().id()]),
                partners: BTreeSet::from([PartnerId::new("p-1").unwrap()]),
                tags: BTreeSet::from([TagId::new("t-1").unwrap()]),
                supporting_documents: BTreeSet::from([SupportingDocumentId::new("d-1").unwrap()]),
            }
        );
        assert!(changes.removed.is_empty());
        assert_eq!(
            reference_changes(Some(&content), None).removed,
            changes.added
        );
    }

    #[test]
    fn changes_only_the_references_one_content_makes_and_the_other_does_not() {
        let before = named(
            vec![journal(&books(), &cash(), 1_000)],
            &["p-1"],
            &["t-1"],
            &["d-1", "d-2"],
        );
        let after = named(
            vec![journal(&supplies(), &cash(), 1_000)],
            &["p-1"],
            &["t-2"],
            &["d-2", "d-3"],
        );
        let documents = |id: &str| BTreeSet::from([SupportingDocumentId::new(id).unwrap()]);

        let changes = reference_changes(Some(&before), Some(&after));

        assert_eq!(
            changes.added,
            OwnReferences {
                tags: BTreeSet::from([TagId::new("t-2").unwrap()]),
                supporting_documents: documents("d-3"),
                ..OwnReferences::default()
            }
        );
        assert_eq!(
            changes.removed,
            OwnReferences {
                account_titles: BTreeSet::from([books().id()]),
                tags: BTreeSet::from([TagId::new("t-1").unwrap()]),
                supporting_documents: documents("d-1"),
                ..OwnReferences::default()
            }
        );
        assert_eq!(
            reference_changes(Some(&before), Some(&before)),
            ReferenceChanges::default()
        );
    }

    #[test]
    fn converts_each_side_of_a_line_and_stops_at_the_first_failure() {
        let both = LineSides::Both {
            debit: 1,
            credit: 2,
        };
        assert_eq!(
            both.clone().try_map(|n| Ok::<_, ()>(n * 10)),
            Ok(LineSides::Both {
                debit: 10,
                credit: 20
            })
        );
        assert_eq!(both.try_map(Err::<i32, _>), Err(1));
        assert_eq!(
            LineSides::Credit(3).try_map(|n| Ok::<_, ()>(n + 1)),
            Ok(LineSides::Credit(4))
        );
    }

    #[test]
    fn tells_what_each_revision_did() {
        let created = LiveTransaction::create(
            transaction_id(1),
            UserOrigin,
            content(date(2026, 1, 15), vec![journal(&supplies(), &cash(), 1)]),
            user("alice"),
            at(1),
        );
        let updated = created.update(created.current.content.clone(), user("alice"), at(2));
        let deleted = Transaction::from(updated.delete(user("alice"), at(3)));
        let live = Transaction::from(updated);
        let number = |n| RevisionNumber::new(std::num::NonZeroU64::new(n).unwrap());

        assert_eq!(live.action(number(1)), RevisionAction::Record);
        assert_eq!(live.action(number(2)), RevisionAction::Update);
        assert_eq!(deleted.action(number(2)), RevisionAction::Update);
        assert_eq!(deleted.action(number(3)), RevisionAction::Delete);
        assert_eq!(deleted.current().number, number(3));
    }

    #[test]
    fn records_each_change_as_the_next_revision() {
        let created = LiveTransaction::create(
            transaction_id(1),
            UserOrigin,
            content(
                date(2026, 1, 15),
                vec![journal(&supplies(), &cash(), 1_000)],
            ),
            user("alice"),
            at(1),
        );
        assert_eq!(created.current.number, RevisionNumber::FIRST);

        let corrected = content(
            date(2026, 1, 16),
            vec![journal(&supplies(), &cash(), 1_200)],
        );
        let updated = created.update(corrected.clone(), user("bob"), at(2));
        assert_eq!(updated.id, created.id);
        assert_eq!(updated.current.number.get(), 2);
        assert_eq!(updated.current.content, corrected);
        assert_eq!(updated.current.recorded_by, user("bob"));
        assert_eq!(updated.current.recorded_at, at(2));

        let deleted = updated.delete(user("alice"), at(3));
        assert_eq!(deleted.id, created.id);
        assert_eq!(deleted.current.number.get(), 3);
        assert_eq!(deleted.current.content, corrected);
        assert_eq!(deleted.current.recorded_by, user("alice"));
        assert_eq!(deleted.current.recorded_at, at(3));
    }
}
