use crate::ids::PartnerId;
use crate::name::Name;

/// A business or person a tenant trades with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partner {
    pub id: PartnerId,
    pub name: Name,
}
