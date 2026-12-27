//! The events users hear about, and what each one says.

use uuid::Uuid;

use crate::entity::enums::NotificationEventType;
use crate::media::id::EpisodeId;

/// The most of a title an alert repeats.
const TITLE_CHARS: usize = 200;

/// Something a user may want to hear about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationEvent {
    NewEpisode {
        /// The show's title.
        title: String,
        episode: EpisodeId,
    },
    /// Every row of an import is read, and its plan waits to be adopted.
    ImportCompleted {
        import_id: Uuid,
        total: u32,
        matched: u32,
        /// Rows with no title, or that could not be read.
        undecided: u32,
    },
}

impl NotificationEvent {
    pub fn event_type(&self) -> NotificationEventType {
        match self {
            Self::NewEpisode { .. } => NotificationEventType::NewEpisode,
            Self::ImportCompleted { .. } => NotificationEventType::ImportCompleted,
        }
    }

    /// What tells this event from every other of its type. The outbox takes
    /// each key once per user and channel.
    pub fn key(&self) -> String {
        match self {
            Self::NewEpisode { episode, .. } => episode.to_string(),
            Self::ImportCompleted { import_id, .. } => import_id.to_string(),
        }
    }

    /// The alert's title and text.
    pub fn render(&self) -> (String, String) {
        match self {
            Self::NewEpisode { title, episode } => (
                format!("New episode of {}", one_line(title)),
                format!(
                    "Season {}, episode {} is out.",
                    episode.season, episode.episode
                ),
            ),
            Self::ImportCompleted {
                total,
                matched,
                undecided,
                ..
            } => (
                "Import ready to review".to_owned(),
                format!(
                    "{matched} of {total} titles matched, {undecided} need a look. \
                     Your library changes once you adopt the import."
                ),
            ),
        }
    }
}

/// `title` on one line, and no longer than an alert has room for.
fn one_line(title: &str) -> String {
    let line = title.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(TITLE_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::id::Provider;

    #[test]
    fn an_alert_names_its_title_on_one_bounded_line() {
        let event = |title: &str| NotificationEvent::NewEpisode {
            title: title.to_owned(),
            episode: EpisodeId::new(Provider::Tmdb, 1396, 2, 5),
        };
        assert_eq!(
            event("Breaking\r\n Bad").render(),
            (
                "New episode of Breaking Bad".to_owned(),
                "Season 2, episode 5 is out.".to_owned()
            )
        );
        let (long, _) = event(&"é".repeat(500)).render();
        assert_eq!(long, format!("New episode of {}…", "é".repeat(200)));
    }
}
