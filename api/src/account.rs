//! The caller's own account: profile and preferences.

use kynos::prelude::*;
use sea_orm::DatabaseConnection;
use serde::{Deserialize, Serialize};
use stacks_core::entity::enums::Role as CoreRole;
use stacks_core::entity::user;
use stacks_core::user::settings as core_settings;
use stacks_core::user::{UserError, UserService, UserSettings};
use uuid::Uuid;

use crate::app::App;
use crate::problem::Internal;
use crate::security::SignedIn;

/// The caller's account.
#[derive(Tag)]
#[tag(
    name = "account",
    description = "The caller's profile and preferences."
)]
pub struct Account;

/// What an account may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Admin,
}

impl From<CoreRole> for Role {
    fn from(role: CoreRole) -> Self {
        match role {
            CoreRole::User => Self::User,
            CoreRole::Admin => Self::Admin,
        }
    }
}

impl From<Role> for CoreRole {
    fn from(role: Role) -> Self {
        match role {
            Role::User => Self::User,
            Role::Admin => Self::Admin,
        }
    }
}

/// How scores are shown and entered. Stored scores are always 0–100.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub enum ScoreFormat {
    /// 0–100.
    #[serde(rename = "point_100")]
    Point100,
    /// 0.0–10.0 in steps of 0.5.
    #[serde(rename = "point_10_decimal")]
    Point10Decimal,
    /// 0–10.
    #[serde(rename = "point_10")]
    Point10,
    /// 0–5 stars.
    #[serde(rename = "point_5")]
    Point5,
    /// Disliked, neutral, liked.
    #[serde(rename = "point_3")]
    Point3,
}

/// Which title to show for titles that have several.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleLanguage {
    English,
    Romaji,
    Native,
}

/// Whether episode titles and overviews past the caller's progress show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Spoilers {
    Hide,
    Show,
}

/// The web app's colour scheme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    System,
    Light,
    Dark,
}

/// The caller's preferences.
#[derive(Clone, Debug, PartialEq, Eq, Schema, Serialize, Deserialize)]
pub struct Preferences {
    pub score_format: ScoreFormat,
    pub title_language: TitleLanguage,
    pub spoilers: Spoilers,
    pub theme: Theme,
}

impl From<UserSettings> for Preferences {
    fn from(s: UserSettings) -> Self {
        Self {
            score_format: match s.score_format {
                core_settings::ScoreFormat::Point100 => ScoreFormat::Point100,
                core_settings::ScoreFormat::Point10Decimal => ScoreFormat::Point10Decimal,
                core_settings::ScoreFormat::Point10 => ScoreFormat::Point10,
                core_settings::ScoreFormat::Point5 => ScoreFormat::Point5,
                core_settings::ScoreFormat::Point3 => ScoreFormat::Point3,
            },
            title_language: match s.title_language {
                core_settings::TitleLanguage::English => TitleLanguage::English,
                core_settings::TitleLanguage::Romaji => TitleLanguage::Romaji,
                core_settings::TitleLanguage::Native => TitleLanguage::Native,
            },
            spoilers: match s.spoilers {
                core_settings::Spoilers::Hide => Spoilers::Hide,
                core_settings::Spoilers::Show => Spoilers::Show,
            },
            theme: match s.theme {
                core_settings::Theme::System => Theme::System,
                core_settings::Theme::Light => Theme::Light,
                core_settings::Theme::Dark => Theme::Dark,
            },
        }
    }
}

/// An account.
#[derive(Clone, Debug, Schema, Serialize, Deserialize)]
pub struct User {
    pub id: Uuid,
    pub display_name: String,
    /// The email the identity provider reported, if any.
    pub email: Option<String>,
    pub role: Role,
    pub preferences: Preferences,
    pub created_at: jiff::Timestamp,
}

impl From<&user::Model> for User {
    fn from(u: &user::Model) -> Self {
        // A stored document that no longer reads (a value this release does
        // not know) shows as the defaults rather than failing every read of
        // the account; the next PATCH rewrites it.
        let settings = UserSettings::from_json(&u.settings).unwrap_or_else(|e| {
            tracing::warn!(user_id = %u.id, error = %e, "unreadable settings; showing defaults");
            UserSettings::default()
        });
        Self {
            id: u.id,
            display_name: u.display_name.clone(),
            email: u.email.clone(),
            role: u.role.into(),
            preferences: settings.into(),
            created_at: crate::temporal::timestamp(u.created_at),
        }
    }
}

/// A change to the caller's preferences. Members left out are unchanged.
#[derive(Debug, Default, Schema, Serialize, Deserialize)]
pub struct PreferencesPatch {
    pub score_format: Option<ScoreFormat>,
    pub title_language: Option<TitleLanguage>,
    pub spoilers: Option<Spoilers>,
    pub theme: Option<Theme>,
}

impl PreferencesPatch {
    /// The members this patch sets, as the JSON object the stored document
    /// merges.
    fn into_merge(self) -> serde_json::Value {
        let mut merge = serde_json::Map::new();
        let mut set = |key: &str, value: Option<serde_json::Value>| {
            if let Some(value) = value {
                merge.insert(key.to_owned(), value);
            }
        };
        set(
            "score_format",
            self.score_format.and_then(|v| serde_json::to_value(v).ok()),
        );
        set(
            "title_language",
            self.title_language
                .and_then(|v| serde_json::to_value(v).ok()),
        );
        set(
            "spoilers",
            self.spoilers.and_then(|v| serde_json::to_value(v).ok()),
        );
        set(
            "theme",
            self.theme.and_then(|v| serde_json::to_value(v).ok()),
        );
        serde_json::Value::Object(merge)
    }
}

/// A change to the caller's account. Members left out are unchanged.
#[derive(Debug, Default, Schema, Serialize, Deserialize)]
pub struct UserPatch {
    #[schema(min_length = 1, max_length = 100)]
    pub display_name: Option<String>,
    pub preferences: Option<PreferencesPatch>,
}

/// What changing the account can fail with.
#[derive(Debug, thiserror::Error, ApiError)]
#[problem(base = crate::problem::BASE)]
pub enum UpdateUserError {
    #[error("the display name must not be blank")]
    #[problem(status = 422, title = "Invalid display name")]
    InvalidDisplayName,
    #[error(transparent)]
    #[problem(transparent)]
    Internal(#[from] Internal),
}

/// Read the caller's account.
#[kynos::get("/me", operation_id = "getMe")]
async fn get_me(Auth(caller): SignedIn) -> Json<User> {
    Json(User::from(&caller.user))
}

/// Change the caller's display name or preferences.
///
/// Merge semantics: a member left out is unchanged, and preferences merge
/// member by member.
#[kynos::patch("/me", operation_id = "updateMe")]
async fn update_me(
    Auth(caller): SignedIn,
    Inject(db): Inject<DatabaseConnection>,
    Json(patch): Json<UserPatch>,
) -> Result<Json<User>, UpdateUserError> {
    let users = UserService::new(db);
    let map = |e: UserError| match e {
        UserError::EmptyDisplayName => UpdateUserError::InvalidDisplayName,
        other => Internal::log(other).into(),
    };
    let mut user = caller.user;
    if let Some(name) = patch.display_name {
        if name.trim().is_empty() {
            return Err(UpdateUserError::InvalidDisplayName);
        }
        user = users
            .update_display_name(user.id, name.trim().to_owned())
            .await
            .map_err(map)?;
    }
    if let Some(preferences) = patch.preferences {
        user = users
            .update_settings(user.id, preferences.into_merge())
            .await
            .map_err(map)?;
    }
    Ok(Json(User::from(&user)))
}

pub(crate) fn group() -> Group<App> {
    Group::new("/")
        .tag::<Account>()
        .mount(kynos::routes![get_me, update_me,])
}
