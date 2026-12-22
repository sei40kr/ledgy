use application::principal::Principal;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use domain::ids::{TenantId, UserId};
use http::HeaderMap;
use serde::Deserialize;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TokenError {
    Missing,
    Malformed,
    NotAnAccessToken,
    EmptyId,
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    token_use: String,
    #[serde(rename = "cognito:groups", default)]
    groups: Vec<String>,
}

/// Reads the principal from the bearer token's claims.
///
/// The API Gateway JWT authorizer on `/mcp` has already verified the signature, issuer, audience, and expiry, so
/// this only decodes the payload.
pub(crate) fn principal(headers: &HeaderMap) -> Result<Principal, TokenError> {
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(TokenError::Missing)?;
    let payload = token.split('.').nth(1).ok_or(TokenError::Malformed)?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|_| TokenError::Malformed)?;
    let claims: Claims = serde_json::from_slice(&bytes).map_err(|_| TokenError::Malformed)?;
    // An ID token carries the same audience, so the authorizer alone would accept one.
    if claims.token_use != "access" {
        return Err(TokenError::NotAnAccessToken);
    }
    let user_id = UserId::new(claims.sub).map_err(|_| TokenError::EmptyId)?;
    let tenant_ids = claims
        .groups
        .into_iter()
        .map(TenantId::new)
        .collect::<Result<_, _>>()
        .map_err(|_| TokenError::EmptyId)?;
    Ok(Principal::new(user_id, tenant_ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers_with(claims: &str) -> HeaderMap {
        let token = format!("h.{}.s", URL_SAFE_NO_PAD.encode(claims));
        let mut headers = HeaderMap::new();
        headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
        headers
    }

    #[test]
    fn reads_the_user_and_the_groups_of_an_access_token() {
        let headers =
            headers_with(r#"{"sub":"u-1","token_use":"access","cognito:groups":["t-1","t-2"]}"#);

        let principal = principal(&headers).unwrap();

        assert_eq!(principal.user_id().as_str(), "u-1");
        assert_eq!(
            principal.tenant_ids(),
            [TenantId::new("t-1").unwrap(), TenantId::new("t-2").unwrap()]
        );
    }

    #[test]
    fn a_user_in_no_group_has_no_tenants() {
        let principal = principal(&headers_with(r#"{"sub":"u-1","token_use":"access"}"#)).unwrap();

        assert!(principal.tenant_ids().is_empty());
    }

    #[test]
    fn refuses_an_id_token_and_a_missing_header() {
        assert_eq!(
            principal(&headers_with(r#"{"sub":"u-1","token_use":"id"}"#)),
            Err(TokenError::NotAnAccessToken)
        );
        assert_eq!(principal(&HeaderMap::new()), Err(TokenError::Missing));
    }
}
