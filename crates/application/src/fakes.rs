//! In-memory books for the tests of this crate and of the inbound adapters.
//! They keep every tenant's items apart, as the table's partition key does,
//! and refuse what the storage adapter's conditions refuse.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::sync::{Arc, Mutex};

use domain::fiscal_year::{FiscalYear, OpenFiscalYear};
use domain::ids::{FiscalYearId, TenantId};

use crate::ports::{Books, CreateError, Ledger, StorageError, UpdateError};
use crate::principal::TenantAccess;

#[derive(Default)]
struct State {
    fiscal_years: BTreeMap<(TenantId, FiscalYearId), FiscalYear>,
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
}
