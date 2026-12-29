//! An anime's cast and crew, as Stacks' own extras query reads them.
//!
//! cameo has a credits call for AniList too, but it walks every page, up to
//! 20 requests for one title, inside what Stacks' limiter counts as one. The
//! first page of each list, asked for with the extras, holds everyone Stacks
//! keeps and costs no request of its own.

use serde::Deserialize;

use super::AniListExtras;
use crate::media::credits::{Credit, Credits, MAX_CAST, MAX_CREW, people};

/// The credit fields of the extras query: characters, main ones first, with
/// their Japanese voice actors, and staff, most relevant first. AniList's
/// pages hold 25 at most.
macro_rules! credits_selection {
    () => {
        "characters(page: 1, perPage: 25, sort: [ROLE, RELEVANCE, ID]) { edges { \
            node { name { full } } \
            voiceActors(language: JAPANESE, sort: [RELEVANCE, ID]) { \
                id name { full } image { large } } } } \
         staff(page: 1, perPage: 25, sort: [RELEVANCE, ID]) { edges { \
            role node { id name { full } image { large } } } }"
    };
}
pub(crate) use credits_selection;

/// A list of AniList's, any entry of which may be `null`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Edges<T> {
    edges: Option<Vec<Option<T>>>,
}

impl<T> Edges<T> {
    fn iter(&self) -> impl Iterator<Item = &T> {
        self.edges.iter().flatten().flatten()
    }
}

/// A character and who voices them.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CharacterEdge {
    node: Option<Character>,
    voice_actors: Option<Vec<Option<Person>>>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Character {
    name: Option<Name>,
}

/// Someone on the staff and what they did.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct StaffEdge {
    role: Option<String>,
    node: Option<Person>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Person {
    id: i64,
    name: Option<Name>,
    image: Option<Image>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Name {
    full: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Image {
    large: Option<String>,
}

impl Person {
    fn credit(&self, role: Option<&String>) -> Credit<i64> {
        Credit {
            person: self.id,
            name: self
                .name
                .as_ref()
                .and_then(|n| n.full.clone())
                .unwrap_or_default(),
            role: role.cloned(),
            photo_url: self.image.as_ref().and_then(|i| i.large.clone()),
        }
    }
}

impl AniListExtras {
    /// The title's cast and crew, or `None` when the reply holds neither
    /// list. A character nobody is named for voicing credits no one.
    pub fn credits(&self) -> Option<Credits> {
        if self.characters.is_none() && self.staff.is_none() {
            return None;
        }
        let characters = self.characters.iter().flat_map(Edges::iter);
        let cast = characters.flat_map(|edge| {
            let name = edge
                .node
                .as_ref()
                .and_then(|c| c.name.as_ref()?.full.as_ref());
            let actors = edge.voice_actors.iter().flatten().flatten();
            actors.map(move |actor| actor.credit(name))
        });
        let staff = self.staff.iter().flat_map(Edges::iter);
        let crew = staff.filter_map(|edge| Some(edge.node.as_ref()?.credit(edge.role.as_ref())));
        Some(Credits {
            cast: people(cast, MAX_CAST),
            crew: people(crew, MAX_CREW),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credits(reply: serde_json::Value) -> Option<Credits> {
        let extras: AniListExtras = serde_json::from_value(reply).expect("a reply");
        extras.credits()
    }

    #[test]
    fn nulls_anywhere_in_the_lists_are_skipped() {
        let credits = credits(serde_json::json!({
            "characters": { "edges": [
                null,
                { "node": null, "voiceActors": null },
                { "node": { "name": null }, "voiceActors": [
                    null,
                    { "id": 1, "name": null, "image": null },
                    { "id": 2, "name": { "full": "Atsumi Tanezaki" }, "image": null }
                ] }
            ] },
            "staff": { "edges": [null, { "role": null, "node": null }] }
        }))
        .expect("both lists are there");
        assert_eq!(credits.cast.len(), 1);
        assert_eq!(credits.cast[0].name, "Atsumi Tanezaki");
        assert!(credits.cast[0].roles.is_empty());
        assert!(credits.crew.is_empty());
    }

    #[test]
    fn a_reply_without_either_list_says_nothing_about_the_credits() {
        assert_eq!(credits(serde_json::json!({ "idMal": 21 })), None);
        let empty = serde_json::json!({ "staff": { "edges": null } });
        assert_eq!(credits(empty), Some(Credits::default()));
    }
}
