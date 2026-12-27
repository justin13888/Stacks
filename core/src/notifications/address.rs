//! Where a user can be reached. Only the identity provider says: the email
//! address when it is verified, and the Matrix user id from the claim the
//! administrator named. Both are stored at every sign-in, exactly as that
//! sign-in had them.

use crate::entity::enums::ChannelType;
use crate::entity::user;

/// The most bytes a Matrix user id may have (Matrix specification, appendix
/// "User Identifiers").
const MATRIX_ID_MAX: usize = 255;

/// Why a user has no address on a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoAddress {
    /// The provider named none, or none that is one.
    Missing,
    /// The provider named an email address it has not verified.
    Unverified,
}

/// The user's address on `channel`, or why there is none.
///
/// [`reachable`] is the same rule in SQL.
pub fn address_on(user: &user::Model, channel: ChannelType) -> Result<&str, NoAddress> {
    match channel {
        ChannelType::Matrix => user.matrix_id.as_deref().ok_or(NoAddress::Missing),
        ChannelType::Email => match user.email.as_deref() {
            Some(email) if user.email_verified => Ok(email),
            Some(_) => Err(NoAddress::Unverified),
            None => Err(NoAddress::Missing),
        },
    }
}

/// SQL: whether the user `u` is active and has an address on the channel the
/// expression `channel` names.
pub(super) fn reachable(channel: &str) -> String {
    format!(
        "(u.deactivated_at IS NULL AND CASE {channel} \
         WHEN 'matrix' THEN u.matrix_id IS NOT NULL \
         WHEN 'email' THEN u.email IS NOT NULL AND u.email_verified ELSE false END)"
    )
}

/// Whether `raw` is one plain email address.
pub fn is_email(raw: &str) -> bool {
    raw.parse::<lettre::Address>().is_ok()
}

/// Whether `raw` is a Matrix user id, `@localpart:server`. A localpart may
/// use the characters the specification still accepts from old servers.
pub fn is_matrix_id(raw: &str) -> bool {
    let Some((localpart, server)) = raw.strip_prefix('@').and_then(|r| r.split_once(':')) else {
        return false;
    };
    raw.len() <= MATRIX_ID_MAX
        && !localpart.is_empty()
        && localpart.bytes().all(|b| b.is_ascii_graphic())
        && !server.is_empty()
        && server
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_matrix_user_id_is_one() {
        for id in [
            "@ada:example.org",
            "@ada.l=x/y+z-_:matrix.example.org:8448",
            "@Old~Style:[2001:db8::1]:8448",
        ] {
            assert!(is_matrix_id(id), "{id}");
        }
        let long = format!("@{}:example.org", "a".repeat(250));
        for id in [
            "",
            "ada",
            "ada@example.org",
            "@ada",
            "@:example.org",
            "@ada:",
            "@ada lovelace:example.org",
            "@ada:example.org/path",
            "@ada:example.org\r\n",
            "#room:example.org",
            &long,
        ] {
            assert!(!is_matrix_id(id), "{id}");
        }
    }

    #[test]
    fn only_a_single_plain_address_is_an_email() {
        assert!(is_email("ada@example.org"));
        for raw in [
            "",
            "ada",
            "Ada <ada@example.org>",
            "ada@example.org, eve@example.org",
            "ada@example.org\r\nBcc: eve@example.org",
        ] {
            assert!(!is_email(raw), "{raw}");
        }
    }
}
