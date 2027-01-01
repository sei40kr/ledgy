//! Closing, reopening, and setting the consumption tax method of a stored
//! fiscal year. Each reads the year, changes it, and writes it back only if
//! no other request changed it in between.

use chrono::{DateTime, Utc};
use domain::fiscal_year::{
    ConsumptionTaxMethod, FiscalYear, FiscalYearClosedError, FiscalYearOpenError,
};
use domain::ids::{FiscalYearId, TenantId};

use crate::ports::{Books, ConflictError, Ledger, StorageError, UpdateError};
use crate::principal::{NotAMemberError, Principal, TenantAccess};

/// The tenant has no fiscal year with this ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiscalYearNotFoundError {
    pub id: FiscalYearId,
}

/// Why a change to a fiscal year was refused. `Refused` holds the refusal of
/// the change itself, such as closing a closed year.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeFiscalYearError<E> {
    NotAMember(NotAMemberError),
    NotFound(FiscalYearNotFoundError),
    Refused(E),
    Conflict(ConflictError),
    Storage(StorageError),
}

/// Closes fiscal year `year`, recording that the principal closed it at `at`.
pub async fn close_fiscal_year<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
    at: DateTime<Utc>,
) -> Result<FiscalYear, ChangeFiscalYearError<FiscalYearClosedError>> {
    change(ledger, principal, tenant_id, year, |stored, access| {
        let open = stored.into_open()?;
        Ok(open.close(access.user_id().clone(), at).into())
    })
    .await
}

/// Reopens fiscal year `year`, recording that the principal reopened it at
/// `at`.
pub async fn reopen_fiscal_year<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
    at: DateTime<Utc>,
) -> Result<FiscalYear, ChangeFiscalYearError<FiscalYearOpenError>> {
    change(ledger, principal, tenant_id, year, |stored, access| {
        let closed = stored.into_closed()?;
        Ok(closed.reopen(access.user_id().clone(), at).into())
    })
    .await
}

/// Sets the consumption tax method of open fiscal year `year`.
pub async fn set_consumption_tax_method<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    year: FiscalYearId,
    method: ConsumptionTaxMethod,
) -> Result<FiscalYear, ChangeFiscalYearError<FiscalYearClosedError>> {
    change(ledger, principal, tenant_id, year, |stored, _| {
        let mut open = stored.into_open()?;
        open.set_consumption_tax_method(method);
        Ok(open.into())
    })
    .await
}

async fn change<L: Ledger, E>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: FiscalYearId,
    change: impl FnOnce(FiscalYear, &TenantAccess) -> Result<FiscalYear, E> + Send,
) -> Result<FiscalYear, ChangeFiscalYearError<E>> {
    let access = principal
        .require_member(tenant_id)
        .map_err(ChangeFiscalYearError::NotAMember)?;
    let books = ledger
        .open(&access)
        .await
        .map_err(ChangeFiscalYearError::Storage)?;
    let read = books
        .fiscal_year(id)
        .await
        .map_err(ChangeFiscalYearError::Storage)?
        .ok_or(ChangeFiscalYearError::NotFound(FiscalYearNotFoundError {
            id,
        }))?;
    let updated = change(read, &access).map_err(ChangeFiscalYearError::Refused)?;
    books
        .update_fiscal_year(&updated)
        .await
        .map_err(|error| match error {
            UpdateError::Conflict => ChangeFiscalYearError::Conflict(ConflictError),
            UpdateError::Storage(error) => ChangeFiscalYearError::Storage(error),
        })
}

#[cfg(test)]
mod tests {
    use domain::concurrency::{ConcurrencyVersion, Versioned};
    use domain::fiscal_year::{ClosingAction, ClosingRecord, OpenFiscalYear};
    use domain::ids::UserId;

    use super::*;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).unwrap()
    }

    fn id() -> FiscalYearId {
        FiscalYearId::new(2026)
    }

    fn open_year() -> OpenFiscalYear {
        OpenFiscalYear::new(id(), ConsumptionTaxMethod::Exempt).unwrap()
    }

    /// A ledger where tenant `TENANT_A` has fiscal year 2026, open and exempt.
    fn ledger() -> InMemoryLedger {
        let ledger = InMemoryLedger::default();
        ledger.put_fiscal_year(&tenant(TENANT_A), open_year().into());
        ledger
    }

    fn alice() -> Principal {
        member_of(&[TENANT_A])
    }

    fn record(action: ClosingAction, seconds: i64) -> ClosingRecord {
        ClosingRecord {
            action,
            by: UserId::new("alice").unwrap(),
            at: at(seconds),
        }
    }

    fn _is_send<L: Ledger>(ledger: &L, principal: &Principal, tenant_id: &TenantId) -> impl Send {
        close_fiscal_year(ledger, principal, tenant_id, id(), at(0))
    }

    #[tokio::test]
    async fn closes_and_reopens_a_year_recording_who_and_when() {
        let ledger = ledger();

        let closed = close_fiscal_year(&ledger, &alice(), &tenant(TENANT_A), id(), at(1))
            .await
            .unwrap();
        let reopened = reopen_fiscal_year(&ledger, &alice(), &tenant(TENANT_A), id(), at(2))
            .await
            .unwrap();

        assert!(matches!(closed, FiscalYear::Closed(_)));
        assert!(matches!(reopened, FiscalYear::Open(_)));
        assert_eq!(
            reopened.closing_records(),
            [
                record(ClosingAction::Close, 1),
                record(ClosingAction::Reopen, 2)
            ]
        );
        assert_eq!(ledger.fiscal_year(&tenant(TENANT_A), id()), Some(reopened));
    }

    #[tokio::test]
    async fn refuses_to_close_a_closed_year_or_reopen_an_open_one() {
        let ledger = ledger();

        let reopen = reopen_fiscal_year(&ledger, &alice(), &tenant(TENANT_A), id(), at(1)).await;
        close_fiscal_year(&ledger, &alice(), &tenant(TENANT_A), id(), at(2))
            .await
            .unwrap();
        let close = close_fiscal_year(&ledger, &alice(), &tenant(TENANT_A), id(), at(3)).await;

        assert_eq!(
            reopen,
            Err(ChangeFiscalYearError::Refused(FiscalYearOpenError {
                id: id()
            }))
        );
        assert_eq!(
            close,
            Err(ChangeFiscalYearError::Refused(FiscalYearClosedError {
                id: id()
            }))
        );
        let stored = ledger.fiscal_year(&tenant(TENANT_A), id()).unwrap();
        assert_eq!(stored.closing_records(), [record(ClosingAction::Close, 2)]);
    }

    #[tokio::test]
    async fn sets_the_consumption_tax_method_of_an_open_year_only() {
        let ledger = ledger();

        let year = set_consumption_tax_method(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id(),
            ConsumptionTaxMethod::General,
        )
        .await
        .unwrap();
        close_fiscal_year(&ledger, &alice(), &tenant(TENANT_A), id(), at(1))
            .await
            .unwrap();
        let closed = set_consumption_tax_method(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id(),
            ConsumptionTaxMethod::Simplified,
        )
        .await;

        assert_eq!(year.consumption_tax_method(), ConsumptionTaxMethod::General);
        assert_eq!(
            closed,
            Err(ChangeFiscalYearError::Refused(FiscalYearClosedError {
                id: id()
            }))
        );
        let stored = ledger.fiscal_year(&tenant(TENANT_A), id()).unwrap();
        assert_eq!(
            stored.consumption_tax_method(),
            ConsumptionTaxMethod::General
        );
    }

    #[tokio::test]
    async fn refuses_a_year_the_tenant_does_not_have() {
        let ledger = ledger();
        ledger.put_fiscal_year(&tenant(TENANT_B), open_year().into());

        let result = close_fiscal_year(
            &ledger,
            &member_of(&[TENANT_A, TENANT_B]),
            &tenant(TENANT_A),
            FiscalYearId::new(2025),
            at(1),
        )
        .await;

        assert_eq!(
            result,
            Err(ChangeFiscalYearError::NotFound(FiscalYearNotFoundError {
                id: FiscalYearId::new(2025)
            }))
        );
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();
        ledger.put_fiscal_year(&tenant(TENANT_B), open_year().into());

        let result = close_fiscal_year(&ledger, &alice(), &tenant(TENANT_B), id(), at(1)).await;

        assert_eq!(
            result,
            Err(ChangeFiscalYearError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
        assert_eq!(
            ledger.fiscal_year(&tenant(TENANT_B), id()),
            Some(open_year().into())
        );
    }

    #[tokio::test]
    async fn refuses_to_overwrite_a_change_made_after_the_read() {
        let ledger = ledger();
        let concurrent: FiscalYear = open_year().close(UserId::new("bob").unwrap(), at(1)).into();

        let result = change(&ledger, &alice(), &tenant(TENANT_A), id(), |stored, _| {
            ledger.put_fiscal_year(&tenant(TENANT_A), concurrent.clone());
            let mut open = stored.into_open()?;
            open.set_consumption_tax_method(ConsumptionTaxMethod::General);
            Ok::<_, FiscalYearClosedError>(open.into())
        })
        .await;

        assert_eq!(result, Err(ChangeFiscalYearError::Conflict(ConflictError)));
        assert_eq!(
            ledger.fiscal_year(&tenant(TENANT_A), id()),
            Some(concurrent.at_version(ConcurrencyVersion::new(1)))
        );
    }
}
