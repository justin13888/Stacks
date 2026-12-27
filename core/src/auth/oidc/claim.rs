//! Reading the one claim whose name the administrator chooses.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::notifications::address::is_matrix_id;

/// The Matrix user id in the member `claim` of a verified id_token, given as
/// the compact text whose signature was checked: the claim's name is the
/// administrator's, so `openidconnect` has no field for it. A value that is
/// not a Matrix user id is as good as none, and is logged as a mistake in
/// the provider's mapping.
pub(super) fn matrix_id(id_token: &str, claim: &str) -> Option<String> {
    let payload = id_token.split('.').nth(1)?;
    let payload = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&payload).ok()?;
    let value = claims.get(claim).filter(|v| !v.is_null())?;
    let id = value.as_str().filter(|id| is_matrix_id(id));
    if id.is_none() {
        tracing::warn!(claim, "the claim does not hold a Matrix user id");
    }
    id.map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_matrix_id_is_read_only_from_the_named_claim() {
        let token = |claims: serde_json::Value| {
            format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(claims.to_string()))
        };
        let named = |value: serde_json::Value| {
            let claims = serde_json::json!({ "mxid": value, "other": "@eve:example.org" });
            matrix_id(&token(claims), "mxid")
        };
        assert_eq!(
            named("@ada:example.org".into()).as_deref(),
            Some("@ada:example.org")
        );
        for value in [
            serde_json::json!("ada@example.org"),
            serde_json::json!(["@ada:example.org"]),
            serde_json::Value::Null,
        ] {
            assert_eq!(named(value), None);
        }
        assert_eq!(matrix_id(&token(serde_json::json!({})), "mxid"), None);
    }
}
