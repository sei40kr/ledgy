use domain::ids::{PartnerId, TenantId};
use domain::name::Name;
use domain::partner::Partner;

use crate::ports::{AddError, Books, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

/// Another partner of the tenant that is not deleted has the name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartnerNameTakenError {
    pub name: Name,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreatePartnerError {
    NotAMember(NotAMemberError),
    NameTaken(PartnerNameTakenError),
    Storage(StorageError),
}

pub async fn create_partner<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: PartnerId,
    name: Name,
) -> Result<Partner, CreatePartnerError> {
    let access = principal
        .require_member(tenant_id)
        .map_err(CreatePartnerError::NotAMember)?;
    let books = ledger
        .open(&access)
        .await
        .map_err(CreatePartnerError::Storage)?;
    let partner = Partner { id, name };
    books
        .add_partner(&partner)
        .await
        .map_err(|error| match error {
            AddError::NameTaken => CreatePartnerError::NameTaken(PartnerNameTakenError {
                name: partner.name.clone(),
            }),
            AddError::Storage(error) => CreatePartnerError::Storage(error),
        })?;
    Ok(partner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::list_partners::list_partners;

    fn partner(id: &str, name: &str) -> Partner {
        Partner {
            id: PartnerId::new(id).unwrap(),
            name: Name::new(name).unwrap(),
        }
    }

    async fn create(
        ledger: &InMemoryLedger,
        tenant_id: &str,
        id: &str,
        name: &str,
    ) -> Result<Partner, CreatePartnerError> {
        let partner = partner(id, name);
        create_partner(
            ledger,
            &member_of(&[TENANT_A, TENANT_B]),
            &tenant(tenant_id),
            partner.id,
            partner.name,
        )
        .await
    }

    #[tokio::test]
    async fn creates_partners_whose_names_differ_within_a_tenant() {
        let ledger = InMemoryLedger::default();

        let created = create(&ledger, TENANT_A, "p-1", "山田商店").await;
        let other_tenant = create(&ledger, TENANT_B, "p-2", "山田商店").await;
        let taken = create(&ledger, TENANT_A, "p-3", "山田商店").await;

        assert_eq!(created, Ok(partner("p-1", "山田商店")));
        assert_eq!(other_tenant, Ok(partner("p-2", "山田商店")));
        assert_eq!(
            taken,
            Err(CreatePartnerError::NameTaken(PartnerNameTakenError {
                name: Name::new("山田商店").unwrap()
            }))
        );
        let listed = list_partners(&ledger, &member_of(&[TENANT_A]), &tenant(TENANT_A)).await;
        assert_eq!(listed, Ok(vec![partner("p-1", "山田商店")]));
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let result = create_partner(
            &ledger,
            &member_of(&[TENANT_A]),
            &tenant(TENANT_B),
            PartnerId::new("p-1").unwrap(),
            Name::new("山田商店").unwrap(),
        )
        .await;

        assert_eq!(
            result,
            Err(CreatePartnerError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
