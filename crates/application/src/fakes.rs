//! In-memory books for the tests of this crate and of the inbound adapters.
//! They keep every tenant's items apart, as the table's partition key does,
//! and refuse what the storage adapter's conditions refuse.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::sync::{Arc, Mutex};

use domain::account_title::AccountTitle;
use domain::fiscal_year::{FiscalYear, OpenFiscalYear};
use domain::ids::{AccountTitleId, FiscalYearId, PartnerId, TagId, TenantId};
use domain::partner::Partner;
use domain::tag::Tag;

use crate::ports::{
    AddError, Books, CreateError, Ledger, RenameError, StorageError, Stored, UpdateError,
};
use crate::principal::TenantAccess;

#[derive(Default)]
struct State {
    fiscal_years: BTreeMap<(TenantId, FiscalYearId), FiscalYear>,
    account_titles: Own<AccountTitleId, AccountTitle>,
    partners: Own<PartnerId, Partner>,
    tags: Own<TagId, Tag>,
}

/// A tenant's own account titles, partners, or tags, each with the number of
/// live transactions that reference it and whether it is deleted.
type Own<K, T> = BTreeMap<(TenantId, K), Item<T>>;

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

/// Every tenant's books in memory. Clones share them.
#[derive(Clone, Default)]
pub struct InMemoryLedger {
    state: Arc<Mutex<State>>,
    opened: Arc<Mutex<Vec<TenantId>>>,
    failure: Option<StorageError>,
}

pub struct InMemoryBooks {
    tenant_id: TenantId,
    state: Arc<Mutex<State>>,
}

impl InMemoryLedger {
    /// A ledger whose books never open, failing with `error`.
    pub fn failing(error: StorageError) -> Self {
        Self {
            failure: Some(error),
            ..Self::default()
        }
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

    /// Stores `year` as another request would, replacing any stored one.
    pub fn put_fiscal_year(&self, tenant_id: &TenantId, year: FiscalYear) {
        let mut state = self.state.lock().unwrap();
        state
            .fiscal_years
            .insert((tenant_id.clone(), year.id()), year);
    }
}

impl Ledger for InMemoryLedger {
    type Books = InMemoryBooks;

    async fn open(&self, access: &TenantAccess) -> Result<InMemoryBooks, StorageError> {
        self.opened.lock().unwrap().push(access.tenant_id().clone());
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        Ok(InMemoryBooks {
            tenant_id: access.tenant_id().clone(),
            state: Arc::clone(&self.state),
        })
    }
}

impl Books for InMemoryBooks {
    async fn create_fiscal_year(&self, year: &OpenFiscalYear) -> Result<(), CreateError> {
        let mut state = self.state.lock().unwrap();
        match state
            .fiscal_years
            .entry((self.tenant_id.clone(), year.id()))
        {
            Entry::Occupied(_) => Err(CreateError::Exists),
            Entry::Vacant(entry) => {
                entry.insert(year.clone().into());
                Ok(())
            }
        }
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
}
