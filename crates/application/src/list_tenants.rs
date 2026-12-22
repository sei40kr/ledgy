use domain::ids::TenantId;

use crate::ports::{StorageError, TenantDirectory};
use crate::principal::Principal;

/// A tenant the principal is a member of, and its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedTenant {
    pub id: TenantId,
    /// `None` when the directory has no name for it.
    pub name: Option<String>,
}

/// Every tenant the principal is a member of, in the order its token lists
/// them, each with its name.
pub async fn list_tenants<D: TenantDirectory>(
    directory: &D,
    principal: &Principal,
) -> Result<Vec<NamedTenant>, StorageError> {
    let mut tenants = Vec::with_capacity(principal.tenant_ids().len());
    // shortcut: asks for one name at a time; ask concurrently if a user belongs to many tenants.
    for id in principal.tenant_ids() {
        let name = directory.tenant_name(id).await?;
        tenants.push(NamedTenant {
            id: id.clone(),
            name,
        });
    }
    Ok(tenants)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};

    const TENANT_C: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

    #[tokio::test]
    async fn names_only_the_principals_own_tenants() {
        let directory = InMemoryLedger::default();
        directory.name_tenant(&tenant(TENANT_A), "山田商店");
        directory.name_tenant(&tenant(TENANT_C), "佐藤商会");

        let tenants = list_tenants(&directory, &member_of(&[TENANT_A, TENANT_B]))
            .await
            .unwrap();

        assert_eq!(
            tenants,
            [
                NamedTenant {
                    id: tenant(TENANT_A),
                    name: Some("山田商店".to_owned()),
                },
                NamedTenant {
                    id: tenant(TENANT_B),
                    name: None,
                },
            ]
        );
    }

    #[tokio::test]
    async fn fails_when_the_directory_does() {
        let error = StorageError {
            message: "throttled".to_owned(),
        };
        let directory = InMemoryLedger::failing(error.clone());

        let listed = list_tenants(&directory, &member_of(&[TENANT_A])).await;

        assert_eq!(listed, Err(error));
    }
}
