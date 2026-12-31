use std::collections::BTreeMap;

use domain::ids::{AccountTitleId, PartnerId, SupportingDocumentId, TagId, TenantId};
use domain::standard_account_titles::standard_account_titles;

use crate::ports::{Books, Ledger, OwnItems, StorageError};
use crate::principal::{NotAMemberError, Principal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GetItemNamesError {
    NotAMember(NotAMemberError),
    Storage(StorageError),
}

/// The name of every standard account title and of each of the tenant's own
/// account titles, partners, and tags, and the file name of each of its
/// supporting documents, deleted ones included: a revision keeps naming what
/// it named when it was recorded.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemNamesById {
    pub account_title_names: BTreeMap<AccountTitleId, String>,
    pub partner_names: BTreeMap<PartnerId, String>,
    pub tag_names: BTreeMap<TagId, String>,
    pub supporting_document_file_names: BTreeMap<SupportingDocumentId, String>,
}

impl ItemNamesById {
    fn new(own: &OwnItems) -> Self {
        let standard = standard_account_titles();
        let own_titles = own.account_titles.iter().map(|item| &item.value);
        Self {
            account_title_names: standard
                .iter()
                .chain(own_titles)
                .map(|t| (t.id(), t.name().to_owned()))
                .collect(),
            partner_names: own
                .partners
                .iter()
                .map(|p| (p.value.id.clone(), p.value.name.as_str().to_owned()))
                .collect(),
            tag_names: own
                .tags
                .iter()
                .map(|t| (t.value.id.clone(), t.value.name.as_str().to_owned()))
                .collect(),
            supporting_document_file_names: own
                .supporting_documents
                .iter()
                .map(|d| (d.id().clone(), d.file_name().to_owned()))
                .collect(),
        }
    }
}

pub async fn get_item_names<L: Ledger>(
    ledger: &L,
    principal: &Principal,
    tenant_id: &TenantId,
) -> Result<ItemNamesById, GetItemNamesError> {
    use GetItemNamesError as E;
    let access = principal.require_member(tenant_id).map_err(E::NotAMember)?;
    let books = ledger.open(&access).await.map_err(E::Storage)?;
    let own = books.own_items().await.map_err(E::Storage)?;
    Ok(ItemNamesById::new(&own))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change_account_title::delete_account_title;
    use crate::change_partner::delete_partner;
    use crate::change_tag::delete_tag;
    use crate::delete_supporting_document::delete_supporting_document;
    use crate::fakes::InMemoryLedger;
    use crate::fixtures::{TENANT_A, TENANT_B, member_of, tenant};
    use crate::record_transaction::tests::{add_books, add_partner, add_tag, alice, id_of, ledger};
    use crate::upload_supporting_document::tests::add_document;

    #[tokio::test]
    async fn names_the_standard_account_titles_and_the_tenants_own_items_deleted_or_not() {
        let ledger = ledger();
        let tenant_id = tenant(TENANT_A);
        let books = add_books(&ledger).await;
        let (partner, deleted_partner) = (
            add_partner(&ledger, "p-1").await,
            add_partner(&ledger, "p-2").await,
        );
        let (tag, deleted_tag) = (add_tag(&ledger, "t-1").await, add_tag(&ledger, "t-2").await);
        let (document, deleted_document) = (
            add_document(&ledger, "d-1").await,
            add_document(&ledger, "d-2").await,
        );
        delete_account_title(&ledger, &alice(), &tenant_id, books.clone())
            .await
            .unwrap();
        delete_partner(&ledger, &alice(), &tenant_id, deleted_partner.clone())
            .await
            .unwrap();
        delete_tag(&ledger, &alice(), &tenant_id, deleted_tag.clone())
            .await
            .unwrap();
        delete_supporting_document(&ledger, &alice(), &tenant_id, deleted_document.clone())
            .await
            .unwrap();

        let item_names = get_item_names(&ledger, &alice(), &tenant_id).await.unwrap();

        assert_eq!(item_names.account_title_names[&id_of("現金")], "現金");
        assert_eq!(item_names.account_title_names[&books], "書籍代");
        assert_eq!(
            item_names.partner_names,
            BTreeMap::from([
                (partner, "取引先p-1".to_owned()),
                (deleted_partner, "取引先p-2".to_owned()),
            ])
        );
        assert_eq!(
            item_names.tag_names,
            BTreeMap::from([
                (tag, "タグt-1".to_owned()),
                (deleted_tag, "タグt-2".to_owned()),
            ])
        );
        assert_eq!(
            item_names.supporting_document_file_names,
            BTreeMap::from([
                (document, "receipt.pdf".to_owned()),
                (deleted_document, "receipt.pdf".to_owned()),
            ])
        );
    }

    #[tokio::test]
    async fn names_nothing_of_another_tenant() {
        let ledger = ledger();
        let books = add_books(&ledger).await;
        add_partner(&ledger, "p-1").await;

        let item_names = get_item_names(&ledger, &member_of(&[TENANT_B]), &tenant(TENANT_B))
            .await
            .unwrap();

        assert!(!item_names.account_title_names.contains_key(&books));
        assert!(item_names.partner_names.is_empty());
    }

    #[tokio::test]
    async fn refuses_a_non_member_without_opening_the_ledger() {
        let ledger = InMemoryLedger::default();

        let refused = get_item_names(&ledger, &member_of(&[TENANT_A]), &tenant(TENANT_B)).await;

        assert_eq!(
            refused,
            Err(GetItemNamesError::NotAMember(NotAMemberError {
                tenant_id: tenant(TENANT_B)
            }))
        );
        assert!(ledger.opened().is_empty());
    }
}
