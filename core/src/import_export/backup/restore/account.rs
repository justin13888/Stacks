//! Restoring what an account has beside its library: which events it hears
//! about, and what it decided about titles from linked servers.

use sea_orm::ActiveValue::{Set, Unchanged};
use sea_orm::sea_query::IntoCondition;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter};

use crate::entity::{anime_choice, notification_preference};

use super::super::format;
use super::{RestoreError, RestoreMode, Restorer, free_id};

impl Restorer<'_> {
    pub(super) async fn switch(
        &mut self,
        s: &format::NotificationSwitch,
    ) -> Result<(), RestoreError> {
        let local = notification_preference::Entity::find()
            .filter(notification_preference::Column::UserId.eq(self.user_id))
            .filter(notification_preference::Column::EventType.eq(s.event_type))
            .one(self.txn)
            .await?;
        let Some(local) = local else {
            let id = free_id::<notification_preference::Entity>(self.txn, s.id).await?;
            notification_preference::ActiveModel {
                id: Set(id),
                user_id: Set(self.user_id),
                event_type: Set(s.event_type),
                enabled: Set(s.enabled),
                created_at: Set(s.created_at),
                updated_at: Set(s.updated_at),
            }
            .insert(self.txn)
            .await?;
            self.report.notifications.inserted += 1;
            return Ok(());
        };
        match self.mode {
            RestoreMode::Skip => self.report.notifications.skipped += 1,
            RestoreMode::Overwrite if s.enabled != local.enabled => {
                notification_preference::ActiveModel {
                    id: Unchanged(local.id),
                    enabled: Set(s.enabled),
                    ..Default::default()
                }
                .update(self.txn)
                .await?;
                self.report.notifications.updated += 1;
            }
            RestoreMode::Merge | RestoreMode::Overwrite => {
                self.report.notifications.unchanged += 1;
            }
        }
        Ok(())
    }

    /// A choice is the same one when it is about the same title and starts
    /// with the same episode.
    pub(super) async fn choice(&mut self, c: &format::Choice) -> Result<(), RestoreError> {
        let target = c.target.as_ref();
        let media_id = match target {
            Some(target) => Some(self.local(target.title_id)?),
            None => None,
        };
        let at = target.and_then(|t| t.episode.as_ref());
        let (target_season, target_episode) = (at.map(|e| e.season), at.map(|e| e.number));
        let from = c.from.as_ref();
        let (season, from_episode) = (from.map(|e| e.season), from.map(|e| e.number));
        let same = |column: anime_choice::Column, value: Option<i32>| {
            match value {
                Some(value) => column.eq(value),
                None => column.is_null(),
            }
            .into_condition()
        };
        let local = anime_choice::Entity::find()
            .filter(anime_choice::Column::UserId.eq(self.user_id))
            .filter(anime_choice::Column::Provider.eq(c.provider))
            .filter(anime_choice::Column::Kind.eq(c.kind))
            .filter(anime_choice::Column::ExternalId.eq(c.external_id.clone()))
            .filter(same(anime_choice::Column::Season, season))
            .filter(same(anime_choice::Column::FromEpisode, from_episode))
            .one(self.txn)
            .await?;
        let Some(local) = local else {
            let id = free_id::<anime_choice::Entity>(self.txn, c.id).await?;
            anime_choice::ActiveModel {
                id: Set(id),
                user_id: Set(self.user_id),
                provider: Set(c.provider),
                kind: Set(c.kind),
                external_id: Set(c.external_id.clone()),
                season: Set(season),
                from_episode: Set(from_episode),
                media_id: Set(media_id),
                target_season: Set(target_season),
                target_episode: Set(target_episode),
                created_at: Set(c.created_at),
                updated_at: Set(c.updated_at),
            }
            .insert(self.txn)
            .await?;
            self.report.choices.inserted += 1;
            return Ok(());
        };
        let differs = (local.media_id, local.target_season, local.target_episode)
            != (media_id, target_season, target_episode);
        match self.mode {
            RestoreMode::Skip => self.report.choices.skipped += 1,
            RestoreMode::Overwrite if differs => {
                anime_choice::ActiveModel {
                    id: Unchanged(local.id),
                    media_id: Set(media_id),
                    target_season: Set(target_season),
                    target_episode: Set(target_episode),
                    ..Default::default()
                }
                .update(self.txn)
                .await?;
                self.report.choices.updated += 1;
            }
            RestoreMode::Merge | RestoreMode::Overwrite => self.report.choices.unchanged += 1,
        }
        Ok(())
    }
}
