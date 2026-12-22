use domain::ids::{TagId, TenantId};
use domain::name::Name;
use domain::tag::Tag;

use crate::ports::{AddError, Books, Ledger, StorageError};
use crate::principal::{NotAMemberError, Principal};

/// Another tag of the tenant that is not deleted has the name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagNameTakenError {
    pub name: Name,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreateTagError {
    NotAMember(NotAMemberError),
    NameTaken(TagNameTakenError),
    Storage(StorageError),
}

pub async fn create_tag<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
    id: TagId,
    name: Name,
) -> Result<Tag, CreateTagError> {
    let access = principal
        .require_member(tenant_id)
        .map_err(CreateTagError::NotAMember)?;
    let books = ledger
        .open(&access)
        .await
        .map_err(CreateTagError::Storage)?;
    let tag = Tag { id, name };
    books.add_tag(&tag).await.map_err(|error| match error {
        AddError::NameTaken => CreateTagError::NameTaken(TagNameTakenError {
            name: tag.name.clone(),
        }),
        AddError::Storage(error) => CreateTagError::Storage(error),
    })?;
    Ok(tag)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::list_tags::list_tags;

    fn tag(id: &str, name: &str) -> Tag {
        Tag {
            id: TagId::new(id).unwrap(),
            name: Name::new(name).unwrap(),
        }
    }

    async fn create(
        ledger: &InMemoryLedger,
        tenant_id: &str,
        id: &str,
        name: &str,
    ) -> Result<Tag, CreateTagError> {
        let tag = tag(id, name);
        create_tag(
            ledger,
            &member_of(&[TENANT_A, TENANT_B]),
            &tenant(tenant_id),
            tag.id,
            tag.name,
        )
        .await
    }

    #[tokio::test]
    async fn creates_tags_whose_names_differ_within_a_tenant() {
        let ledger = InMemoryLedger::default();

        let created = create(&ledger, TENANT_A, "tg-1", "出張").await;
        let other_tenant = create(&ledger, TENANT_B, "tg-2", "出張").await;
        let taken = create(&ledger, TENANT_A, "tg-3", "出張").await;

        assert_eq!(created, Ok(tag("tg-1", "出張")));
        assert_eq!(other_tenant, Ok(tag("tg-2", "出張")));
        assert_eq!(
            taken,
            Err(CreateTagError::NameTaken(TagNameTakenError {
                name: Name::new("出張").unwrap()
            }))
        );
        let listed = list_tags(&ledger, &member_of(&[TENANT_A]), &tenant(TENANT_A)).await;
        assert_eq!(listed, Ok(vec![tag("tg-1", "出張")]));
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let result = create_tag(
            &ledger,
            &member_of(&[TENANT_A]),
            &tenant(TENANT_B),
            TagId::new("tg-1").unwrap(),
            Name::new("出張").unwrap(),
        )
        .await;

        assert_eq!(
            result,
            Err(CreateTagError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
