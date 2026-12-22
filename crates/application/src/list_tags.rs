use domain::ids::TenantId;
use domain::tag::Tag;

use crate::ports::{Books, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListTagsError {
    NotAMember(NotAMemberError),
    Storage(StorageError),
}

/// The tenant's tags that are not deleted, by name.
pub async fn list_tags<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
) -> Result<Vec<Tag>, ListTagsError> {
    let access = principal
        .require_member(tenant_id)
        .map_err(ListTagsError::NotAMember)?;
    let books = ledger.open(&access).await.map_err(ListTagsError::Storage)?;
    let mut tags = books.tags().await.map_err(ListTagsError::Storage)?;
    tags.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(tags)
}

#[cfg(test)]
mod tests {
    use domain::ids::TagId;
    use domain::name::Name;

    use super::*;
    use crate::create_tag::create_tag;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{member_of, tenant};

    #[tokio::test]
    async fn lists_the_tenants_tags_by_name() {
        let ledger = InMemoryLedger::default();
        for (tenant_id, id, name) in [
            ("t-1", "tg-1", "出張"),
            ("t-1", "tg-2", "接待"),
            ("t-2", "tg-3", "備品"),
        ] {
            create_tag(
                &ledger,
                &member_of(&["t-1", "t-2"]),
                &tenant(tenant_id),
                TagId::new(id).unwrap(),
                Name::new(name).unwrap(),
            )
            .await
            .unwrap();
        }

        let tags = list_tags(&ledger, &member_of(&["t-1"]), &tenant("t-1"))
            .await
            .unwrap();

        let names: Vec<_> = tags.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["出張", "接待"]);
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let result = list_tags(&ledger, &member_of(&["t-1"]), &tenant("t-2")).await;

        assert_eq!(
            result,
            Err(ListTagsError::NotAMember(NotAMemberError {
                tenant_id: tenant("t-2")
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
