//! In-memory books for the tests of this crate and of the inbound adapters.
//! They keep every tenant's items apart, as the table's partition key does,
//! and refuse what the storage adapter's conditions refuse.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use domain::account_title::AccountTitle;
use domain::fiscal_year::{FiscalYear, OpenFiscalYear};
use domain::fixed_asset::FixedAsset;
use domain::household_apportionment::HouseholdApportionment;
use domain::ids::{
    AccountTitleId, FiscalYearId, FixedAssetId, PartnerId, SupportingDocumentId, TagId, TenantId,
    TransactionId,
};
use domain::monthly_summary::{
    AccountTitleTotals, Month, MonthlySummary, SideTotals, merged_deltas, summary_deltas,
};
use domain::partner::Partner;
use domain::supporting_document::{LiveSupportingDocument, SupportingDocument};
use domain::tag::Tag;
use domain::transaction::{
    LiveTransaction, LiveUserTransaction, OwnReferences, ReferenceChanges, Revision,
    SystemTransaction, SystemTransactionSource, Transaction, TransactionContent, UserTransaction,
    reference_changes,
};

use crate::ports::{
    AddError, Books, CreateError, DepreciationEntry, FiscalYearCreation, FixedAssetRegister,
    FixedAssetRegisterWrite, FixedAssetWrite, HouseholdApportionmentEffect,
    HouseholdApportionmentWrite, Ledger, OwnItem, OwnItems, Position, RenameError, SignedRequest,
    StorageError, Stored, StoredFile, TenantDirectory, TransactionPage, TransactionQuery,
    TransactionWrite, UpdateError, VersionedHouseholdApportionment, WriteError,
};
use crate::principal::TenantAccess;

/// The most items one transaction write may change, as DynamoDB's
/// `TransactWriteItems` allows.
const MAX_ACTIONS: usize = 100;

#[derive(Default)]
struct State {
    fiscal_years: BTreeMap<(TenantId, FiscalYearId), FiscalYear>,
    account_titles: Own<AccountTitleId, AccountTitle>,
    partners: Own<PartnerId, Partner>,
    tags: Own<TagId, Tag>,
    transactions: BTreeMap<(TenantId, TransactionId), Vec<Revision>>,
    /// Whether each stored transaction is deleted.
    deleted: BTreeMap<(TenantId, TransactionId), bool>,
    /// The ID of the system transaction of each source that ever had one in a
    /// fiscal year.
    system_transaction_ids:
        BTreeMap<(TenantId, FiscalYearId, SystemTransactionSource), TransactionId>,
    /// Each stored system transaction, `None` once deleted.
    system_transactions: BTreeMap<(TenantId, TransactionId), Option<SystemTransaction>>,
    summaries: BTreeMap<(TenantId, Month), AccountTitleTotals>,
    fixed_assets: BTreeMap<(TenantId, FixedAssetId), StoredFixedAsset>,
    register_versions: BTreeMap<TenantId, u64>,
    household_apportionments: BTreeMap<(TenantId, FiscalYearId), VersionedHouseholdApportionment>,
    before_next_write: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
    uploads: BTreeMap<(TenantId, SupportingDocumentId), LiveSupportingDocument>,
    supporting_documents: Own<SupportingDocumentId, LiveSupportingDocument>,
    /// The files clients uploaded, as the bucket holds them.
    files: BTreeMap<(TenantId, SupportingDocumentId), StoredFile>,
    /// The tenants' names, as the directory holds them.
    tenant_names: BTreeMap<TenantId, String>,
}

/// A tenant's own account titles, partners, tags, or supporting documents,
/// each with the number of live transactions that reference it and whether it
/// is deleted.
type Own<K, T> = BTreeMap<(TenantId, K), Item<T>>;

struct StoredFixedAsset {
    asset: FixedAsset,
    deleted: bool,
}

struct Item<T> {
    value: T,
    refs: u32,
    deleted: bool,
}

trait Named {
    fn name(&self) -> &str;
}

impl Named for AccountTitle {
    fn name(&self) -> &str {
        AccountTitle::name(self)
    }
}

impl Named for Partner {
    fn name(&self) -> &str {
        self.name.as_str()
    }
}

impl Named for Tag {
    fn name(&self) -> &str {
        self.name.as_str()
    }
}

fn live<'a, K, T>(own: &'a Own<K, T>, tenant_id: &'a TenantId) -> impl Iterator<Item = &'a T> {
    own.iter()
        .filter(move |((tenant, _), item)| tenant == tenant_id && !item.deleted)
        .map(|(_, item)| &item.value)
}

fn find<K: Ord + Clone, T: Clone>(
    own: &Own<K, T>,
    tenant_id: &TenantId,
    key: &K,
) -> Option<Stored<T>> {
    own.get(&(tenant_id.clone(), key.clone()))
        .filter(|item| !item.deleted)
        .map(|item| Stored {
            value: item.value.clone(),
            in_use: item.refs > 0,
        })
}

fn name_taken<K, T: Named>(own: &Own<K, T>, tenant_id: &TenantId, name: &str) -> bool {
    live(own, tenant_id).any(|value| value.name() == name)
}

fn add<K: Ord, T: Named + Clone>(
    own: &mut Own<K, T>,
    tenant_id: &TenantId,
    key: K,
    value: &T,
) -> Result<(), AddError> {
    if name_taken(own, tenant_id, value.name()) {
        return Err(AddError::NameTaken);
    }
    let item = Item {
        value: value.clone(),
        refs: 0,
        deleted: false,
    };
    own.insert((tenant_id.clone(), key), item);
    Ok(())
}

/// The item `read` came from, if it is unchanged, unused, and not deleted.
fn unchanged<'a, K: Ord + Clone, T: PartialEq>(
    own: &'a mut Own<K, T>,
    tenant_id: &TenantId,
    key: &K,
    read: &T,
) -> Option<&'a mut Item<T>> {
    own.get_mut(&(tenant_id.clone(), key.clone()))
        .filter(|item| item.value == *read && item.refs == 0 && !item.deleted)
}

fn rename<K: Ord + Clone, T: Named + PartialEq + Clone>(
    own: &mut Own<K, T>,
    tenant_id: &TenantId,
    key: &K,
    read: &T,
    renamed: &T,
) -> Result<(), RenameError> {
    if unchanged(own, tenant_id, key, read).is_none() {
        return Err(RenameError::Conflict);
    }
    if name_taken(own, tenant_id, renamed.name()) {
        return Err(RenameError::NameTaken);
    }
    let item = unchanged(own, tenant_id, key, read).unwrap();
    item.value = renamed.clone();
    Ok(())
}

fn delete<K: Ord + Clone, T: PartialEq>(
    own: &mut Own<K, T>,
    tenant_id: &TenantId,
    key: &K,
    read: &T,
) -> Result<(), UpdateError> {
    let item = unchanged(own, tenant_id, key, read).ok_or(UpdateError::Conflict)?;
    item.deleted = true;
    Ok(())
}

fn every<K, T: Clone>(own: &Own<K, T>, tenant_id: &TenantId) -> Vec<OwnItem<T>> {
    own.iter()
        .filter(|((tenant, _), _)| tenant == tenant_id)
        .map(|(_, item)| OwnItem {
            value: item.value.clone(),
            deleted: item.deleted,
        })
        .collect()
}

fn document(item: &Item<LiveSupportingDocument>) -> SupportingDocument {
    if item.deleted {
        SupportingDocument::Deleted(item.value.clone().delete())
    } else {
        SupportingDocument::Live(item.value.clone())
    }
}

/// The first of `ids` that has no item that is not deleted.
fn first_deleted<'a, K: Ord + Clone + 'a, T>(
    own: &Own<K, T>,
    tenant_id: &TenantId,
    ids: impl IntoIterator<Item = &'a K>,
) -> Option<K> {
    ids.into_iter()
        .find(|id| {
            own.get(&(tenant_id.clone(), (*id).clone()))
                .is_none_or(|item| item.deleted)
        })
        .cloned()
}

fn count<'a, K: Ord + Clone + 'a, T>(
    own: &mut Own<K, T>,
    tenant_id: &TenantId,
    ids: impl IntoIterator<Item = &'a K>,
    delta: i32,
) {
    for id in ids {
        let item = own.get_mut(&(tenant_id.clone(), id.clone())).unwrap();
        item.refs = item.refs.checked_add_signed(delta).unwrap();
    }
}

/// The actions the storage adapter takes to do what a write does to the rest
/// of the books.
fn actions(
    years: &[OpenFiscalYear],
    references: &[ReferenceChanges],
    summary_deltas: &BTreeMap<Month, AccountTitleTotals>,
) -> usize {
    fn distinct<'a, T: Ord + 'a>(
        references: &'a [ReferenceChanges],
        ids: fn(&OwnReferences) -> &BTreeSet<T>,
    ) -> usize {
        let changes = references.iter().flat_map(|r| [&r.added, &r.removed]);
        changes.flat_map(ids).collect::<BTreeSet<_>>().len()
    }
    years.len()
        + distinct(references, |r| &r.account_titles)
        + distinct(references, |r| &r.partners)
        + distinct(references, |r| &r.tags)
        + distinct(references, |r| &r.supporting_documents)
        + summary_deltas.len()
}

impl State {
    fn apply_effects(
        &mut self,
        tenant_id: &TenantId,
        references: &ReferenceChanges,
        summary_deltas: &BTreeMap<Month, AccountTitleTotals>,
    ) {
        for (references, delta) in [(&references.added, 1), (&references.removed, -1)] {
            count(
                &mut self.account_titles,
                tenant_id,
                &references.account_titles,
                delta,
            );
            count(&mut self.partners, tenant_id, &references.partners, delta);
            count(&mut self.tags, tenant_id, &references.tags, delta);
            count(
                &mut self.supporting_documents,
                tenant_id,
                &references.supporting_documents,
                delta,
            );
        }
        for (month, deltas) in summary_deltas {
            let summary = self
                .summaries
                .entry((tenant_id.clone(), *month))
                .or_default();
            for (id, delta) in deltas {
                let totals = summary.entry(id.clone()).or_default();
                totals.debit += delta.debit;
                totals.credit += delta.credit;
            }
        }
    }

    fn current(&self, key: &(TenantId, TransactionId)) -> Option<UserTransaction> {
        let revision = self.transactions.get(key)?.last()?.clone();
        let id = key.1.clone();
        Some(if self.deleted[key] {
            UserTransaction::Deleted(domain::transaction::DeletedUserTransaction {
                id,
                current: revision,
            })
        } else {
            UserTransaction::Live(LiveUserTransaction {
                id,
                current: revision,
            })
        })
    }

    fn system_transaction(
        &self,
        tenant_id: &TenantId,
        year: FiscalYearId,
        source: &SystemTransactionSource,
    ) -> Option<SystemTransaction> {
        let source = (tenant_id.clone(), year, source.clone());
        let id = self.system_transaction_ids.get(&source)?;
        self.system_transactions[&(tenant_id.clone(), id.clone())].clone()
    }

    fn any(&self, key: &(TenantId, TransactionId)) -> Option<Transaction> {
        match self.system_transactions.get(key) {
            Some(system) => system.clone().map(Transaction::System),
            None => self.current(key).map(Transaction::User),
        }
    }

    /// What the storage adapter would refuse `write` for, checked in the
    /// order of its actions.
    fn refusal(&self, tenant_id: &TenantId, write: &TransactionWrite) -> Option<WriteError> {
        let key = (tenant_id.clone(), write.transaction.id().clone());
        let id_refusal = match (write.based_on, self.any(&key)) {
            (None, Some(_)) => Some(WriteError::Exists),
            (None, None) => self
                .system_transactions
                .contains_key(&key)
                .then_some(WriteError::Exists),
            (Some(base), Some(Transaction::User(UserTransaction::Live(live))))
                if live.current.number == base =>
            {
                None
            }
            (Some(_), _) => Some(WriteError::Stale),
        };
        let mut puts = 2 + write.household_apportionment_effects.len();
        let mut references = vec![write.references.clone()];
        let mut deltas = vec![write.summary_deltas.clone()];
        for effect in &write.household_apportionment_effects {
            if let HouseholdApportionmentEffect::Rebooked { read, content } = effect {
                let year = read.household_apportionment.year();
                let source = SystemTransactionSource::HouseholdApportionment;
                let read = self.system_transaction(tenant_id, year, &source);
                let previous = read.as_ref().map(|read| &read.content);
                if previous != content.as_ref() {
                    puts += 1;
                    references.push(reference_changes(previous, content.as_ref()));
                    deltas.push(summary_deltas(previous, content.as_ref()));
                }
            }
        }
        if puts + actions(&write.years, &references, &merged_deltas(deltas)) > MAX_ACTIONS {
            return Some(WriteError::TooLarge);
        }
        let apportionment_changed = write.household_apportionment_effects.iter().any(|effect| {
            let stored = |read: &VersionedHouseholdApportionment| {
                self.household_apportionment(tenant_id, read.household_apportionment.year())
            };
            match effect {
                HouseholdApportionmentEffect::Unaffected { read } => {
                    stored(read).household_apportionment != read.household_apportionment
                }
                HouseholdApportionmentEffect::Rebooked { read, .. } => {
                    stored(read).version != read.version
                }
            }
        });
        id_refusal
            .or(apportionment_changed.then_some(WriteError::Conflict))
            .or_else(|| {
                references.iter().find_map(|references| {
                    self.effects_refusal(tenant_id, &write.years, references)
                })
            })
    }

    fn household_apportionment(
        &self,
        tenant_id: &TenantId,
        year: FiscalYearId,
    ) -> VersionedHouseholdApportionment {
        let key = (tenant_id.clone(), year);
        let stored = self.household_apportionments.get(&key).cloned();
        stored.unwrap_or_else(|| VersionedHouseholdApportionment {
            version: 0,
            household_apportionment: HouseholdApportionment::empty(year),
        })
    }

    fn apply_household_apportionment(
        &mut self,
        tenant_id: &TenantId,
        next: VersionedHouseholdApportionment,
        content: Option<&TransactionContent>,
    ) {
        let year = next.household_apportionment.year();
        let source = SystemTransactionSource::HouseholdApportionment;
        self.apply_system_transaction(tenant_id, year, &source, content);
        self.household_apportionments
            .insert((tenant_id.clone(), year), next);
    }

    fn register_version(&self, tenant_id: &TenantId) -> u64 {
        let version = self.register_versions.get(tenant_id).copied();
        version.unwrap_or_default()
    }

    /// The actions the storage adapter takes to make `content` that of the
    /// system transaction, or what it refuses them for.
    fn check_system_transaction(
        &self,
        tenant_id: &TenantId,
        year: &OpenFiscalYear,
        source: &SystemTransactionSource,
        content: Option<&TransactionContent>,
    ) -> Result<usize, WriteError> {
        let read = self.system_transaction(tenant_id, year.id(), source);
        let previous = read.as_ref().map(|read| &read.content);
        let years = std::slice::from_ref(year);
        let references = reference_changes(previous, content);
        match self.effects_refusal(tenant_id, years, &references) {
            Some(refusal) => Err(refusal),
            None => {
                let deltas = summary_deltas(previous, content);
                Ok(1 + actions(years, &[references], &deltas))
            }
        }
    }

    fn apply_system_transaction(
        &mut self,
        tenant_id: &TenantId,
        year: FiscalYearId,
        source: &SystemTransactionSource,
        content: Option<&TransactionContent>,
    ) {
        let read = self.system_transaction(tenant_id, year, source);
        let previous = read.as_ref().map(|read| &read.content);
        if previous == content {
            return;
        }
        let references = reference_changes(previous, content);
        self.apply_effects(tenant_id, &references, &summary_deltas(previous, content));
        let n = self.system_transaction_ids.len();
        let id = self
            .system_transaction_ids
            .entry((tenant_id.clone(), year, source.clone()))
            .or_insert_with(|| {
                TransactionId::new(format!("ffffffff-0000-4000-8000-{n:012x}")).unwrap()
            })
            .clone();
        let stored = content.map(|content| SystemTransaction {
            id: id.clone(),
            content: content.clone(),
        });
        self.system_transactions
            .insert((tenant_id.clone(), id), stored);
    }

    fn effects_refusal(
        &self,
        tenant_id: &TenantId,
        years: &[OpenFiscalYear],
        references: &ReferenceChanges,
    ) -> Option<WriteError> {
        let OwnReferences {
            account_titles,
            partners,
            tags,
            supporting_documents,
        } = &references.added;
        for year in years {
            let stored = self.fiscal_years.get(&(tenant_id.clone(), year.id()));
            if stored != Some(&year.clone().into()) {
                return Some(WriteError::FiscalYearChanged(year.id()));
            }
        }
        first_deleted(&self.account_titles, tenant_id, account_titles)
            .map(WriteError::AccountTitleDeleted)
            .or_else(|| {
                first_deleted(&self.partners, tenant_id, partners).map(WriteError::PartnerDeleted)
            })
            .or_else(|| first_deleted(&self.tags, tenant_id, tags).map(WriteError::TagDeleted))
            .or_else(|| {
                first_deleted(&self.supporting_documents, tenant_id, supporting_documents)
                    .map(WriteError::SupportingDocumentDeleted)
            })
    }
}

/// Every tenant's books in memory. Clones share them.
#[derive(Clone, Default)]
pub struct InMemoryLedger {
    state: Arc<Mutex<State>>,
    opened: Arc<Mutex<Vec<TenantId>>>,
    failure: Option<Failure>,
}

/// `error`, for every opening of the books after the first `openings`.
#[derive(Clone)]
struct Failure {
    openings: usize,
    error: StorageError,
}

pub struct InMemoryBooks {
    tenant_id: TenantId,
    state: Arc<Mutex<State>>,
}

impl InMemoryLedger {
    /// A ledger whose books never open, failing with `error`.
    pub fn failing(error: StorageError) -> Self {
        Self::default().failing_after(0, error)
    }

    /// The same books, which open `openings` more times and then fail with
    /// `error`.
    pub fn failing_after(&self, openings: usize, error: StorageError) -> Self {
        let openings = self.opened().len() + openings;
        Self {
            failure: Some(Failure { openings, error }),
            ..self.clone()
        }
    }

    fn check_failure(&self, opening: usize) -> Result<(), StorageError> {
        match &self.failure {
            Some(failure) if opening > failure.openings => Err(failure.error.clone()),
            _ => Ok(()),
        }
    }

    /// Names tenant `id` in the directory.
    pub fn name_tenant(&self, id: &TenantId, name: &str) {
        let mut state = self.state.lock().unwrap();
        state.tenant_names.insert(id.clone(), name.to_owned());
    }

    /// The tenants whose books were opened, in order.
    pub fn opened(&self) -> Vec<TenantId> {
        self.opened.lock().unwrap().clone()
    }

    pub fn fiscal_year(&self, tenant_id: &TenantId, id: FiscalYearId) -> Option<FiscalYear> {
        let state = self.state.lock().unwrap();
        state.fiscal_years.get(&(tenant_id.clone(), id)).cloned()
    }

    /// Counts one more live transaction referencing the tenant's own account
    /// title `id`, as a transaction write would.
    pub fn reference_account_title(&self, tenant_id: &TenantId, id: &AccountTitleId) {
        let mut state = self.state.lock().unwrap();
        let key = (tenant_id.clone(), id.clone());
        state.account_titles.get_mut(&key).unwrap().refs += 1;
    }

    /// Like [`InMemoryLedger::reference_account_title`], for a partner.
    pub fn reference_partner(&self, tenant_id: &TenantId, id: &PartnerId) {
        let mut state = self.state.lock().unwrap();
        let key = (tenant_id.clone(), id.clone());
        state.partners.get_mut(&key).unwrap().refs += 1;
    }

    /// Like [`InMemoryLedger::reference_account_title`], for a tag.
    pub fn reference_tag(&self, tenant_id: &TenantId, id: &TagId) {
        let mut state = self.state.lock().unwrap();
        let key = (tenant_id.clone(), id.clone());
        state.tags.get_mut(&key).unwrap().refs += 1;
    }

    /// Each account title's debit and credit totals in the tenant's summary of
    /// `month`, as the transaction writes left them.
    pub fn monthly_summary(&self, tenant_id: &TenantId, month: Month) -> AccountTitleTotals {
        let state = self.state.lock().unwrap();
        let mut totals = state
            .summaries
            .get(&(tenant_id.clone(), month))
            .cloned()
            .unwrap_or_default();
        totals.retain(|_, side_totals| side_totals.debit != 0 || side_totals.credit != 0);
        totals
    }

    /// Completes `other`, as another request would, between what the next write
    /// to a transaction or a household apportionment read and the write itself.
    pub fn before_next_write(&self, other: impl Future<Output = ()> + Send + 'static) {
        self.state.lock().unwrap().before_next_write = Some(Box::pin(other));
    }

    /// Stores `file` for supporting document `id`, as a client's upload
    /// would.
    pub fn store_file(&self, tenant_id: &TenantId, id: &SupportingDocumentId, file: StoredFile) {
        let mut state = self.state.lock().unwrap();
        state.files.insert((tenant_id.clone(), id.clone()), file);
    }

    /// Stores `year` as another request would, replacing any stored one.
    pub fn put_fiscal_year(&self, tenant_id: &TenantId, year: FiscalYear) {
        let mut state = self.state.lock().unwrap();
        state
            .fiscal_years
            .insert((tenant_id.clone(), year.id()), year);
    }

    /// Stores `transaction` alone: it counts toward no summary and references
    /// nothing.
    pub fn put_system_transaction(&self, tenant_id: &TenantId, transaction: SystemTransaction) {
        let mut state = self.state.lock().unwrap();
        let key = (tenant_id.clone(), transaction.id.clone());
        state.system_transactions.insert(key, Some(transaction));
    }
}

impl Ledger for InMemoryLedger {
    type Books = InMemoryBooks;

    async fn open(&self, access: &TenantAccess) -> Result<InMemoryBooks, StorageError> {
        self.opened.lock().unwrap().push(access.tenant_id().clone());
        self.check_failure(self.opened().len())?;
        Ok(InMemoryBooks {
            tenant_id: access.tenant_id().clone(),
            state: Arc::clone(&self.state),
        })
    }
}

/// The tenant directory too, failing as the books do.
impl TenantDirectory for InMemoryLedger {
    async fn tenant_name(&self, id: &TenantId) -> Result<Option<String>, StorageError> {
        self.check_failure(self.opened().len() + 1)?;
        Ok(self.state.lock().unwrap().tenant_names.get(id).cloned())
    }
}

impl Books for InMemoryBooks {
    async fn create_fiscal_year(&self, creation: &FiscalYearCreation) -> Result<(), WriteError> {
        let mut state = self.state.lock().unwrap();
        let DepreciationEntry { year, content } = &creation.depreciation_entry;
        let key = (self.tenant_id.clone(), year.id());
        if state.fiscal_years.contains_key(&key) {
            return Err(WriteError::Exists);
        }
        let version = creation.based_on_register_version;
        if state.register_version(&self.tenant_id) != version {
            return Err(WriteError::Conflict);
        }
        let references = reference_changes(None, content.as_ref());
        if let Some(refusal) = state.effects_refusal(&self.tenant_id, &[], &references) {
            return Err(refusal);
        }
        state.fiscal_years.insert(key, year.clone().into());
        state
            .register_versions
            .insert(self.tenant_id.clone(), version + 1);
        let source = SystemTransactionSource::Depreciation;
        state.apply_system_transaction(&self.tenant_id, year.id(), &source, content.as_ref());
        Ok(())
    }

    async fn fiscal_years(&self) -> Result<Vec<FiscalYear>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(state
            .fiscal_years
            .iter()
            .filter(|((tenant_id, _), _)| *tenant_id == self.tenant_id)
            .map(|(_, year)| year.clone())
            .collect())
    }

    async fn fiscal_year(&self, id: FiscalYearId) -> Result<Option<FiscalYear>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(state
            .fiscal_years
            .get(&(self.tenant_id.clone(), id))
            .cloned())
    }

    async fn update_fiscal_year(
        &self,
        read: &FiscalYear,
        updated: &FiscalYear,
    ) -> Result<(), UpdateError> {
        let mut state = self.state.lock().unwrap();
        match state
            .fiscal_years
            .get_mut(&(self.tenant_id.clone(), read.id()))
        {
            Some(stored) if stored == read => {
                *stored = updated.clone();
                Ok(())
            }
            _ => Err(UpdateError::Conflict),
        }
    }

    async fn account_titles(&self) -> Result<Vec<AccountTitle>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(live(&state.account_titles, &self.tenant_id)
            .cloned()
            .collect())
    }

    async fn account_title(
        &self,
        id: &AccountTitleId,
    ) -> Result<Option<Stored<AccountTitle>>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(find(&state.account_titles, &self.tenant_id, id))
    }

    async fn add_account_title(&self, account_title: &AccountTitle) -> Result<(), AddError> {
        let mut state = self.state.lock().unwrap();
        let id = account_title.id();
        add(
            &mut state.account_titles,
            &self.tenant_id,
            id,
            account_title,
        )
    }

    async fn rename_account_title(
        &self,
        read: &AccountTitle,
        renamed: &AccountTitle,
    ) -> Result<(), RenameError> {
        let mut state = self.state.lock().unwrap();
        let id = read.id();
        rename(
            &mut state.account_titles,
            &self.tenant_id,
            &id,
            read,
            renamed,
        )
    }

    async fn delete_account_title(&self, read: &AccountTitle) -> Result<(), UpdateError> {
        let mut state = self.state.lock().unwrap();
        delete(&mut state.account_titles, &self.tenant_id, &read.id(), read)
    }

    async fn partners(&self) -> Result<Vec<Partner>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(live(&state.partners, &self.tenant_id).cloned().collect())
    }

    async fn partner(&self, id: &PartnerId) -> Result<Option<Stored<Partner>>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(find(&state.partners, &self.tenant_id, id))
    }

    async fn add_partner(&self, partner: &Partner) -> Result<(), AddError> {
        let mut state = self.state.lock().unwrap();
        let id = partner.id.clone();
        add(&mut state.partners, &self.tenant_id, id, partner)
    }

    async fn rename_partner(&self, read: &Partner, renamed: &Partner) -> Result<(), RenameError> {
        let mut state = self.state.lock().unwrap();
        rename(
            &mut state.partners,
            &self.tenant_id,
            &read.id,
            read,
            renamed,
        )
    }

    async fn delete_partner(&self, read: &Partner) -> Result<(), UpdateError> {
        let mut state = self.state.lock().unwrap();
        delete(&mut state.partners, &self.tenant_id, &read.id, read)
    }

    async fn tags(&self) -> Result<Vec<Tag>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(live(&state.tags, &self.tenant_id).cloned().collect())
    }

    async fn tag(&self, id: &TagId) -> Result<Option<Stored<Tag>>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(find(&state.tags, &self.tenant_id, id))
    }

    async fn add_tag(&self, tag: &Tag) -> Result<(), AddError> {
        let mut state = self.state.lock().unwrap();
        add(&mut state.tags, &self.tenant_id, tag.id.clone(), tag)
    }

    async fn rename_tag(&self, read: &Tag, renamed: &Tag) -> Result<(), RenameError> {
        let mut state = self.state.lock().unwrap();
        rename(&mut state.tags, &self.tenant_id, &read.id, read, renamed)
    }

    async fn delete_tag(&self, read: &Tag) -> Result<(), UpdateError> {
        let mut state = self.state.lock().unwrap();
        delete(&mut state.tags, &self.tenant_id, &read.id, read)
    }

    async fn account_titles_including_deleted(
        &self,
    ) -> Result<Vec<OwnItem<AccountTitle>>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(every(&state.account_titles, &self.tenant_id))
    }

    async fn partners_including_deleted(&self) -> Result<Vec<OwnItem<Partner>>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(every(&state.partners, &self.tenant_id))
    }

    async fn tags_including_deleted(&self) -> Result<Vec<OwnItem<Tag>>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(every(&state.tags, &self.tenant_id))
    }

    async fn supporting_documents_including_deleted(
        &self,
    ) -> Result<Vec<SupportingDocument>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(state
            .supporting_documents
            .iter()
            .filter(|((tenant, _), _)| *tenant == self.tenant_id)
            .map(|(_, item)| document(item))
            .collect())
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
        let state = self.state.lock().unwrap();
        Ok(state.any(&(self.tenant_id.clone(), id.clone())))
    }

    async fn revisions(&self, id: &TransactionId) -> Result<Vec<Revision>, StorageError> {
        let state = self.state.lock().unwrap();
        let key = (self.tenant_id.clone(), id.clone());
        Ok(state.transactions.get(&key).cloned().unwrap_or_default())
    }

    async fn live_transactions(
        &self,
        query: &TransactionQuery,
    ) -> Result<TransactionPage, StorageError> {
        let state = self.state.lock().unwrap();
        let mut live: Vec<LiveTransaction> = state
            .transactions
            .keys()
            .chain(state.system_transactions.keys())
            .filter(|(tenant_id, _)| *tenant_id == self.tenant_id)
            .filter_map(|key| match state.any(key)? {
                Transaction::User(UserTransaction::Live(live)) => Some(LiveTransaction::User(live)),
                Transaction::System(system) => Some(LiveTransaction::System(system)),
                Transaction::User(UserTransaction::Deleted(_)) => None,
            })
            .filter(|live| {
                let content = live.content();
                query.from.is_none_or(|from| content.date() >= from)
                    && query.to.is_none_or(|to| content.date() <= to)
                    && query
                        .account_title_id
                        .as_ref()
                        .is_none_or(|id| content.account_title_ids().contains(id))
                    && query
                        .partner_id
                        .as_ref()
                        .is_none_or(|id| content.partners().contains(id))
                    && query
                        .tag_id
                        .as_ref()
                        .is_none_or(|id| content.tags().contains(id))
            })
            .collect();
        let position = |live: &LiveTransaction| (live.content().date(), live.id().clone());
        live.sort_by_key(position);
        if let Some(after) = &query.after {
            live.retain(|live| position(live) > (after.date, after.id.clone()));
        }
        let more = live.len() > query.limit;
        live.truncate(query.limit);
        let next = live.last().filter(|_| more).map(|last| Position {
            date: last.content().date(),
            id: last.id().clone(),
        });
        Ok(TransactionPage {
            transactions: live,
            next,
        })
    }

    async fn monthly_summaries(&self) -> Result<Vec<MonthlySummary>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(state
            .summaries
            .iter()
            .filter(|((tenant_id, _), _)| *tenant_id == self.tenant_id)
            .map(|((_, month), totals)| {
                let mut totals = totals.clone();
                totals.retain(|_, side_totals| *side_totals != SideTotals::default());
                MonthlySummary {
                    month: *month,
                    totals,
                }
            })
            .collect())
    }

    async fn write_transaction(&self, write: &TransactionWrite) -> Result<(), WriteError> {
        self.interleaved_write().await;
        let mut state = self.state.lock().unwrap();
        let tenant_id = &self.tenant_id;
        if let Some(refusal) = state.refusal(tenant_id, write) {
            return Err(refusal);
        }
        state.apply_effects(tenant_id, &write.references, &write.summary_deltas);
        let key = (tenant_id.clone(), write.transaction.id().clone());
        let deleted = matches!(write.transaction, UserTransaction::Deleted(_));
        state.deleted.insert(key.clone(), deleted);
        state
            .transactions
            .entry(key)
            .or_default()
            .push(write.transaction.current().clone());
        for effect in &write.household_apportionment_effects {
            if let HouseholdApportionmentEffect::Rebooked { read, content } = effect {
                let next = VersionedHouseholdApportionment {
                    version: read.version + 1,
                    household_apportionment: read.household_apportionment.clone(),
                };
                state.apply_household_apportionment(tenant_id, next, content.as_ref());
            }
        }
        Ok(())
    }

    async fn system_transaction(
        &self,
        year: FiscalYearId,
        source: &SystemTransactionSource,
    ) -> Result<Option<TransactionContent>, StorageError> {
        let state = self.state.lock().unwrap();
        let stored = state.system_transaction(&self.tenant_id, year, source);
        Ok(stored.map(|system| system.content))
    }

    async fn household_apportionment(
        &self,
        year: FiscalYearId,
    ) -> Result<VersionedHouseholdApportionment, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(state.household_apportionment(&self.tenant_id, year))
    }

    async fn write_household_apportionment(
        &self,
        write: &HouseholdApportionmentWrite,
    ) -> Result<(), WriteError> {
        self.interleaved_write().await;
        let mut state = self.state.lock().unwrap();
        let (tenant_id, year) = (&self.tenant_id, write.year.id());
        let expense = &write.expense_totals;
        let totals_changed = expense.totals.iter().any(|(month, read)| {
            let stored = state.summaries.get(&(tenant_id.clone(), *month));
            let stored = stored.and_then(|totals| totals.get(&expense.account_title_id));
            stored.copied().unwrap_or_default() != *read
        });
        let version = state.household_apportionment(tenant_id, year).version;
        if version != write.based_on_version || totals_changed {
            return Err(WriteError::Conflict);
        }
        let source = SystemTransactionSource::HouseholdApportionment;
        state.check_system_transaction(tenant_id, &write.year, &source, write.content.as_ref())?;
        let next = VersionedHouseholdApportionment {
            version: version + 1,
            household_apportionment: write.household_apportionment.clone(),
        };
        state.apply_household_apportionment(tenant_id, next, write.content.as_ref());
        Ok(())
    }

    async fn set_system_transaction(
        &self,
        year: &OpenFiscalYear,
        source: &SystemTransactionSource,
        content: Option<&TransactionContent>,
    ) -> Result<(), WriteError> {
        let mut state = self.state.lock().unwrap();
        let actions = state.check_system_transaction(&self.tenant_id, year, source, content)?;
        if actions > MAX_ACTIONS {
            return Err(WriteError::TooLarge);
        }
        state.apply_system_transaction(&self.tenant_id, year.id(), source, content);
        Ok(())
    }

    async fn fixed_assets(&self) -> Result<FixedAssetRegister, StorageError> {
        let state = self.state.lock().unwrap();
        let version = state.register_versions.get(&self.tenant_id).copied();
        let assets = state
            .fixed_assets
            .iter()
            .filter(|((tenant_id, _), stored)| *tenant_id == self.tenant_id && !stored.deleted)
            .map(|(_, stored)| stored.asset.clone())
            .collect();
        Ok(FixedAssetRegister {
            version: version.unwrap_or_default(),
            assets,
        })
    }

    async fn write_fixed_asset_register(
        &self,
        write: &FixedAssetRegisterWrite,
    ) -> Result<(), WriteError> {
        let mut state = self.state.lock().unwrap();
        if state.register_version(&self.tenant_id) != write.based_on_version {
            return Err(WriteError::Conflict);
        }
        let source = SystemTransactionSource::Depreciation;
        let mut actions = 1 + usize::from(write.changed_asset.is_some());
        for entry in &write.depreciation_entries {
            let content = entry.content.as_ref();
            actions +=
                state.check_system_transaction(&self.tenant_id, &entry.year, &source, content)?;
        }
        if actions > MAX_ACTIONS {
            return Err(WriteError::TooLarge);
        }
        for entry in &write.depreciation_entries {
            let content = entry.content.as_ref();
            state.apply_system_transaction(&self.tenant_id, entry.year.id(), &source, content);
        }
        state
            .register_versions
            .insert(self.tenant_id.clone(), write.based_on_version + 1);
        if let Some(FixedAssetWrite { asset, deleted }) = &write.changed_asset {
            let key = (self.tenant_id.clone(), asset.id().clone());
            let stored = StoredFixedAsset {
                asset: asset.clone(),
                deleted: *deleted,
            };
            state.fixed_assets.insert(key, stored);
        }
        Ok(())
    }

    async fn add_upload(&self, document: &LiveSupportingDocument) -> Result<(), CreateError> {
        let mut state = self.state.lock().unwrap();
        match state.uploads.entry(self.key(document.id())) {
            Entry::Occupied(_) => Err(CreateError::Exists),
            Entry::Vacant(entry) => {
                entry.insert(document.clone());
                Ok(())
            }
        }
    }

    async fn upload(
        &self,
        id: &SupportingDocumentId,
    ) -> Result<Option<LiveSupportingDocument>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(state.uploads.get(&self.key(id)).cloned())
    }

    async fn upload_request(
        &self,
        document: &LiveSupportingDocument,
        at: DateTime<Utc>,
    ) -> Result<SignedRequest, StorageError> {
        let media_type = document.content_type().media_type().to_owned();
        Ok(SignedRequest {
            url: self.file_url(document.id()),
            headers: vec![("content-type".to_owned(), media_type)],
            expires_at: at,
        })
    }

    async fn stored_file(
        &self,
        id: &SupportingDocumentId,
    ) -> Result<Option<StoredFile>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(state.files.get(&self.key(id)).cloned())
    }

    async fn add_supporting_document(
        &self,
        document: &LiveSupportingDocument,
    ) -> Result<(), CreateError> {
        let mut state = self.state.lock().unwrap();
        match state.supporting_documents.entry(self.key(document.id())) {
            Entry::Occupied(_) => Err(CreateError::Exists),
            Entry::Vacant(entry) => {
                entry.insert(Item {
                    value: document.clone(),
                    refs: 0,
                    deleted: false,
                });
                Ok(())
            }
        }
    }

    async fn supporting_documents(&self) -> Result<Vec<LiveSupportingDocument>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(live(&state.supporting_documents, &self.tenant_id)
            .cloned()
            .collect())
    }

    async fn supporting_document(
        &self,
        id: &SupportingDocumentId,
    ) -> Result<Option<Stored<SupportingDocument>>, StorageError> {
        let state = self.state.lock().unwrap();
        Ok(state
            .supporting_documents
            .get(&self.key(id))
            .map(|item| Stored {
                value: document(item),
                in_use: item.refs > 0,
            }))
    }

    async fn delete_supporting_document(
        &self,
        read: &LiveSupportingDocument,
    ) -> Result<(), UpdateError> {
        let mut state = self.state.lock().unwrap();
        delete(
            &mut state.supporting_documents,
            &self.tenant_id,
            read.id(),
            read,
        )
    }

    async fn download_request(
        &self,
        id: &SupportingDocumentId,
        at: DateTime<Utc>,
    ) -> Result<SignedRequest, StorageError> {
        Ok(SignedRequest {
            url: self.file_url(id),
            headers: Vec::new(),
            expires_at: at,
        })
    }
}

impl InMemoryBooks {
    async fn interleaved_write(&self) {
        let other = self.state.lock().unwrap().before_next_write.take();
        if let Some(other) = other {
            other.await;
        }
    }

    fn key(&self, id: &SupportingDocumentId) -> (TenantId, SupportingDocumentId) {
        (self.tenant_id.clone(), id.clone())
    }

    fn file_url(&self, id: &SupportingDocumentId) -> String {
        format!(
            "https://files.example/{}/{}",
            self.tenant_id.as_str(),
            id.as_str()
        )
    }
}
