//! The names shown beside the IDs a transaction holds.

use std::collections::BTreeMap;

use domain::ids::{AccountTitleId, PartnerId, SupportingDocumentId, TagId};
use domain::standard_account_titles::standard_account_titles;

use crate::ports::OwnItems;

/// The name of every standard account title and of each of the tenant's own
/// account titles, partners, and tags, and the file name of each of its
/// supporting documents, deleted ones included: a revision keeps naming what
/// it named when it was recorded.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Names {
    pub account_titles: BTreeMap<AccountTitleId, String>,
    pub partners: BTreeMap<PartnerId, String>,
    pub tags: BTreeMap<TagId, String>,
    pub supporting_documents: BTreeMap<SupportingDocumentId, String>,
}

impl Names {
    pub(crate) fn new(own: &OwnItems) -> Self {
        let standard = standard_account_titles();
        let own_titles = own.account_titles.iter().map(|item| &item.value);
        Self {
            account_titles: standard
                .iter()
                .chain(own_titles)
                .map(|t| (t.id(), t.name().to_owned()))
                .collect(),
            partners: own
                .partners
                .iter()
                .map(|p| (p.value.id.clone(), p.value.name.as_str().to_owned()))
                .collect(),
            tags: own
                .tags
                .iter()
                .map(|t| (t.value.id.clone(), t.value.name.as_str().to_owned()))
                .collect(),
            supporting_documents: own
                .supporting_documents
                .iter()
                .map(|d| (d.id().clone(), d.file_name().to_owned()))
                .collect(),
        }
    }
}
