use domain::ids::{TenantId, UserId};

/// A user and the tenants they are a member of, as the inbound adapter read them from a verified token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    user_id: UserId,
    tenant_ids: Vec<TenantId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotAMemberError {
    pub tenant_id: TenantId,
}

/// Proof that a principal is a member of one tenant. Only [`Principal::require_member`] makes one, so a usecase that
/// takes it cannot skip the membership check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantAccess {
    tenant_id: TenantId,
    user_id: UserId,
}

impl TenantAccess {
    pub fn tenant_id(&self) -> &TenantId {
        &self.tenant_id
    }

    pub fn user_id(&self) -> &UserId {
        &self.user_id
    }
}

impl Principal {
    pub fn new(user_id: UserId, tenant_ids: Vec<TenantId>) -> Self {
        Self {
            user_id,
            tenant_ids,
        }
    }

    pub fn user_id(&self) -> &UserId {
        &self.user_id
    }

    pub fn tenant_ids(&self) -> &[TenantId] {
        &self.tenant_ids
    }

    pub fn require_member(&self, tenant_id: &TenantId) -> Result<TenantAccess, NotAMemberError> {
        if self.tenant_ids.contains(tenant_id) {
            Ok(TenantAccess {
                tenant_id: tenant_id.clone(),
                user_id: self.user_id.clone(),
            })
        } else {
            Err(NotAMemberError {
                tenant_id: tenant_id.clone(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tenant(id: &str) -> TenantId {
        TenantId::new(id).unwrap()
    }

    #[test]
    fn a_member_passes_and_anyone_else_is_refused() {
        let principal = Principal::new(UserId::new("u-1").unwrap(), vec![tenant("t-1")]);

        let access = principal.require_member(&tenant("t-1")).unwrap();
        assert_eq!(access.tenant_id(), &tenant("t-1"));
        assert_eq!(access.user_id().as_str(), "u-1");
        assert_eq!(
            principal.require_member(&tenant("t-2")),
            Err(NotAMemberError {
                tenant_id: tenant("t-2")
            })
        );
    }
}
