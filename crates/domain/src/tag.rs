use crate::ids::TagId;
use crate::name::Name;

/// A label a member defines to group transactions across account titles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub id: TagId,
    pub name: Name,
}
