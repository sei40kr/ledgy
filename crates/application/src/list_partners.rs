use domain::ids::TenantId;
use domain::partner::Partner;

use crate::ports::{Books, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListPartnersError {
    NotAMember(NotAMemberError),
    Storage(StorageError),
}

/// The tenant's partners that are not deleted, by name.
pub async fn list_partners<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
) -> Result<Vec<Partner>, ListPartnersError> {
    let access = principal
        .require_member(tenant_id)
        .map_err(ListPartnersError::NotAMember)?;
    let books = ledger
        .open(&access)
        .await
        .map_err(ListPartnersError::Storage)?;
    let mut partners = books.partners().await.map_err(ListPartnersError::Storage)?;
    partners.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(partners)
}

#[cfg(test)]
mod tests {
    use domain::ids::PartnerId;
    use domain::name::Name;

    use super::*;
    use crate::create_partner::create_partner;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};

    #[tokio::test]
    async fn lists_the_tenants_partners_by_name() {
        let ledger = InMemoryLedger::default();
        for (tenant_id, id, name) in [
            (TENANT_A, "p-1", "山田商店"),
            (TENANT_A, "p-2", "鈴木工務店"),
            (TENANT_B, "p-3", "佐藤商会"),
        ] {
            create_partner(
                &ledger,
                &member_of(&[TENANT_A, TENANT_B]),
                &tenant(tenant_id),
                PartnerId::new(id).unwrap(),
                Name::new(name).unwrap(),
            )
            .await
            .unwrap();
        }

        let partners = list_partners(&ledger, &member_of(&[TENANT_A]), &tenant(TENANT_A))
            .await
            .unwrap();

        let names: Vec<_> = partners.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["山田商店", "鈴木工務店"]);
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let result = list_partners(&ledger, &member_of(&[TENANT_A]), &tenant(TENANT_B)).await;

        assert_eq!(
            result,
            Err(ListPartnersError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
