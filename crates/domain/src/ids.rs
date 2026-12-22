/// A tenant, named the same as the Cognito group that lists its members.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TenantId(String);

/// A user, the `sub` of their Cognito access token.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UserId(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmptyIdError;

macro_rules! string_id {
    ($name:ident) => {
        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self, EmptyIdError> {
                let value = value.into();
                if value.is_empty() {
                    return Err(EmptyIdError);
                }
                Ok(Self(value))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

string_id!(TenantId);
string_id!(UserId);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_an_empty_id() {
        assert_eq!(TenantId::new(""), Err(EmptyIdError));
        assert_eq!(UserId::new("u-1").unwrap().as_str(), "u-1");
    }
}
