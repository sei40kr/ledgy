//! Renaming and deleting a partner, which changes only while no live
//! transaction names it.

use std::convert::Infallible;

use domain::ids::{PartnerId, TenantId};
use domain::name::Name;
use domain::partner::Partner;

use crate::create_partner::PartnerNameTakenError;
use crate::ports::{Books, ConflictError, Ledger, RenameError, StorageError, UpdateError};
use crate::principal::{NotAMemberError, Principal};

/// The tenant has no partner with this ID, or it is deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartnerNotFoundError {
    pub id: PartnerId,
}

/// The current revision of a live transaction names the partner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartnerInUseError {
    pub id: PartnerId,
}

/// Why a change to a partner was refused. `Refused` holds the refusal of the
/// change itself, such as a name that is taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangePartnerError<E> {
    NotAMember(NotAMemberError),
    NotFound(PartnerNotFoundError),
    InUse(PartnerInUseError),
    Refused(E),
    Conflict(ConflictError),
    Storage(StorageError),
}

/// Renames a partner. Its current name is kept as is.
pub async fn rename_partner<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: PartnerId,
    name: Name,
) -> Result<Partner, ChangePartnerError<PartnerNameTakenError>> {
    let (books, read) = find(ledger, principal, tenant_id, &id).await?;
    if read.name == name {
        return Ok(read);
    }
    let renamed = Partner { id, name };
    books
        .rename_partner(&read, &renamed)
        .await
        .map_err(|error| match error {
            RenameError::NameTaken => ChangePartnerError::Refused(PartnerNameTakenError {
                name: renamed.name.clone(),
            }),
            RenameError::Conflict => ChangePartnerError::Conflict(ConflictError),
            RenameError::Storage(error) => ChangePartnerError::Storage(error),
        })?;
    Ok(renamed)
}

/// Soft-deletes a partner and frees its name.
pub async fn delete_partner<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: PartnerId,
) -> Result<Partner, ChangePartnerError<Infallible>> {
    let (books, read) = find(ledger, principal, tenant_id, &id).await?;
    books
        .delete_partner(&read)
        .await
        .map_err(|error| match error {
            UpdateError::Conflict => ChangePartnerError::Conflict(ConflictError),
            UpdateError::Storage(error) => ChangePartnerError::Storage(error),
        })?;
    Ok(read)
}

/// The tenant's books and its partner `id`, unused.
async fn find<L: Ledger, E>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: &PartnerId,
) -> Result<(L::Books, Partner), ChangePartnerError<E>> {
    let access = principal
        .require_member(tenant_id)
        .map_err(ChangePartnerError::NotAMember)?;
    let books = ledger
        .open(&access)
        .await
        .map_err(ChangePartnerError::Storage)?;
    let stored = books
        .partner(id)
        .await
        .map_err(ChangePartnerError::Storage)?
        .ok_or_else(|| ChangePartnerError::NotFound(PartnerNotFoundError { id: id.clone() }))?;
    if stored.in_use {
        return Err(ChangePartnerError::InUse(PartnerInUseError {
            id: id.clone(),
        }));
    }
    Ok((books, stored.value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::create_partner::create_partner;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::list_partners::list_partners;

    fn id(id: &str) -> PartnerId {
        PartnerId::new(id).unwrap()
    }

    fn name(name: &str) -> Name {
        Name::new(name).unwrap()
    }

    fn alice() -> Principal {
        member_of(&[TENANT_A])
    }

    /// A ledger where tenant `TENANT_A` has partners `p-1` named 山田商店 and
    /// `p-2` named 鈴木工務店.
    async fn ledger() -> InMemoryLedger {
        let ledger = InMemoryLedger::default();
        for (partner, partner_name) in [("p-1", "山田商店"), ("p-2", "鈴木工務店")] {
            create_partner(
                &ledger,
                &alice(),
                &tenant(TENANT_A),
                id(partner),
                name(partner_name),
            )
            .await
            .unwrap();
        }
        ledger
    }

    async fn names(ledger: &InMemoryLedger) -> Vec<String> {
        let partners = list_partners(ledger, &alice(), &tenant(TENANT_A))
            .await
            .unwrap();
        partners
            .into_iter()
            .map(|p| p.name.as_str().to_owned())
            .collect()
    }

    #[tokio::test]
    async fn renames_a_partner_and_frees_its_old_name() {
        let ledger = ledger().await;

        let renamed = rename_partner(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id("p-1"),
            name("山田商事"),
        )
        .await;
        let reused = create_partner(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id("p-3"),
            name("山田商店"),
        )
        .await;

        assert_eq!(
            renamed,
            Ok(Partner {
                id: id("p-1"),
                name: name("山田商事")
            })
        );
        assert!(reused.is_ok());
        assert_eq!(names(&ledger).await, ["山田商事", "山田商店", "鈴木工務店"]);
    }

    #[tokio::test]
    async fn keeps_a_partner_renamed_to_its_own_name() {
        let ledger = ledger().await;

        let renamed = rename_partner(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id("p-1"),
            name("山田商店"),
        )
        .await;

        assert_eq!(
            renamed,
            Ok(Partner {
                id: id("p-1"),
                name: name("山田商店")
            })
        );
    }

    #[tokio::test]
    async fn refuses_a_name_another_partner_has() {
        let ledger = ledger().await;

        let renamed = rename_partner(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id("p-1"),
            name("鈴木工務店"),
        )
        .await;

        assert_eq!(
            renamed,
            Err(ChangePartnerError::Refused(PartnerNameTakenError {
                name: name("鈴木工務店")
            }))
        );
        assert_eq!(names(&ledger).await, ["山田商店", "鈴木工務店"]);
    }

    #[tokio::test]
    async fn deletes_a_partner_and_frees_its_name() {
        let ledger = ledger().await;

        let deleted = delete_partner(&ledger, &alice(), &tenant(TENANT_A), id("p-1")).await;
        let again = delete_partner(&ledger, &alice(), &tenant(TENANT_A), id("p-1")).await;
        let reused = create_partner(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id("p-3"),
            name("山田商店"),
        )
        .await;

        assert_eq!(
            deleted,
            Ok(Partner {
                id: id("p-1"),
                name: name("山田商店")
            })
        );
        assert_eq!(
            again,
            Err(ChangePartnerError::NotFound(PartnerNotFoundError {
                id: id("p-1")
            }))
        );
        assert!(reused.is_ok());
    }

    #[tokio::test]
    async fn refuses_to_change_a_partner_a_transaction_names() {
        let ledger = ledger().await;
        ledger.reference_partner(&tenant(TENANT_A), &id("p-1"));

        let renamed = rename_partner(
            &ledger,
            &alice(),
            &tenant(TENANT_A),
            id("p-1"),
            name("山田商事"),
        )
        .await;
        let deleted = delete_partner(&ledger, &alice(), &tenant(TENANT_A), id("p-1")).await;

        let in_use = PartnerInUseError { id: id("p-1") };
        assert_eq!(renamed, Err(ChangePartnerError::InUse(in_use.clone())));
        assert_eq!(deleted, Err(ChangePartnerError::InUse(in_use)));
        assert_eq!(names(&ledger).await, ["山田商店", "鈴木工務店"]);
    }

    #[tokio::test]
    async fn refuses_a_partner_of_another_tenant_as_not_found() {
        let ledger = ledger().await;
        let bob = member_of(&[TENANT_B]);

        let renamed = rename_partner(
            &ledger,
            &bob,
            &tenant(TENANT_B),
            id("p-1"),
            name("山田商事"),
        )
        .await;

        assert_eq!(
            renamed,
            Err(ChangePartnerError::NotFound(PartnerNotFoundError {
                id: id("p-1")
            }))
        );
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let deleted = delete_partner(&ledger, &alice(), &tenant(TENANT_B), id("p-1")).await;

        assert_eq!(
            deleted,
            Err(ChangePartnerError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
