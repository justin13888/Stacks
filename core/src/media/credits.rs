//! Who made a title: its cast and crew, as the catalog snapshot keeps them
//! and the title page shows them.
//!
//! A provider lists one credit per role, hundreds of them for a large
//! production. [`Credits`] names each person once, with every role listed,
//! and keeps only the people a title is known by.

use serde::{Deserialize, Serialize};

use crate::entity::media;

/// The most cast members kept.
pub const MAX_CAST: usize = 20;

/// The most crew members kept.
pub const MAX_CREW: usize = 12;

/// The crew jobs a title is known by, most telling first.
const KEY_JOBS: [&str; 11] = [
    "Creator",
    "Director",
    "Screenplay",
    "Writer",
    "Story",
    "Novel",
    "Original Music Composer",
    "Director of Photography",
    "Editor",
    "Producer",
    "Executive Producer",
];

/// The most credits kept for one of [`KEY_JOBS`], so that a long show's
/// episode directors do not crowd out everyone else.
const MAX_PER_JOB: usize = 3;

/// The most roles kept for one person: a sketch show's cast play hundreds.
pub const MAX_ROLES: usize = 5;

/// The cast and crew of one title, in the provider's order.
///
/// Stored in `media.credits`, so a field added here needs a serde default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credits {
    pub cast: Vec<CreditedPerson>,
    pub crew: Vec<CreditedPerson>,
}

impl Credits {
    /// The credits of a provider that lists every job on a production in no
    /// useful order, as TMDB does: the crew is picked by [`KEY_JOBS`].
    pub(super) fn from_jobs<Id: Clone + PartialEq>(
        cast: impl IntoIterator<Item = Credit<Id>>,
        crew: Vec<Credit<Id>>,
    ) -> Self {
        let crew = KEY_JOBS.iter().flat_map(|job| {
            crew.iter()
                .filter(|c| c.role.as_deref() == Some(*job))
                .take(MAX_PER_JOB)
                .cloned()
        });
        Self {
            cast: people(cast, MAX_CAST),
            crew: people(crew, MAX_CREW),
        }
    }

    /// The credits stored with a snapshot, or `None` when it has none.
    pub fn from_snapshot(m: &media::Model) -> Option<Self> {
        match Self::deserialize(m.credits.as_ref()?) {
            Ok(credits) => Some(credits),
            Err(e) => {
                tracing::warn!(media_id = %m.id, error = %e, "unreadable stored credits");
                None
            }
        }
    }
}

/// One person credited on a title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditedPerson {
    pub name: String,
    /// The characters played or voiced, or the jobs done. Empty when the
    /// provider names none.
    pub roles: Vec<String>,
    pub photo_url: Option<String>,
}

/// The names of the companies behind a title, each once.
pub(super) fn company_names<'a>(companies: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in companies {
        if !name.trim().is_empty() && !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// One credit as a provider lists it: a person in one role.
#[derive(Debug, Clone)]
pub(super) struct Credit<Id> {
    /// The provider's id of the person.
    pub person: Id,
    pub name: String,
    pub role: Option<String>,
    pub photo_url: Option<String>,
}

/// The first `max` people of `credits`, each once with all their roles. A
/// credit naming nobody is left out.
pub(super) fn people<Id: PartialEq>(
    credits: impl IntoIterator<Item = Credit<Id>>,
    max: usize,
) -> Vec<CreditedPerson> {
    let mut people: Vec<(Id, CreditedPerson)> = Vec::new();
    for credit in credits {
        if credit.name.trim().is_empty() {
            continue;
        }
        let at = match people.iter().position(|(id, _)| *id == credit.person) {
            Some(at) => at,
            None if people.len() < max => {
                let person = CreditedPerson {
                    name: credit.name,
                    roles: Vec::new(),
                    photo_url: credit.photo_url,
                };
                people.push((credit.person, person));
                people.len() - 1
            }
            None => continue,
        };
        let roles = &mut people[at].1.roles;
        if let Some(role) = credit.role.filter(|r| !r.trim().is_empty())
            && roles.len() < MAX_ROLES
            && !roles.contains(&role)
        {
            roles.push(role);
        }
    }
    people.into_iter().map(|(_, person)| person).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credit(person: u32, role: &str) -> Credit<u32> {
        Credit {
            person,
            name: format!("Person {person}"),
            role: Some(role.to_owned()),
            photo_url: None,
        }
    }

    #[test]
    fn a_person_is_named_once_with_each_role() {
        let people = people(
            [
                credit(1, "Tyler"),
                credit(2, "Marla"),
                credit(1, "Narrator"),
                credit(1, "Tyler"),
                credit(2, " "),
            ],
            MAX_CAST,
        );
        let roles: Vec<(&str, &[String])> = people
            .iter()
            .map(|p| (p.name.as_str(), p.roles.as_slice()))
            .collect();
        assert_eq!(
            roles,
            [
                ("Person 1", &["Tyler".to_owned(), "Narrator".to_owned()][..]),
                ("Person 2", &["Marla".to_owned()][..]),
            ]
        );
    }

    #[test]
    fn people_and_roles_are_bounded_and_a_nameless_credit_is_left_out() {
        let nameless = Credit {
            name: " ".to_owned(),
            ..credit(9, "Nobody")
        };
        // Person 1's later roles still count once the list is full.
        let credits = [nameless, credit(1, "a"), credit(2, "a"), credit(3, "a")]
            .into_iter()
            .chain((0..MAX_ROLES).map(|n| credit(1, &n.to_string())));
        let people = people(credits, 2);
        assert_eq!(people.len(), 2);
        assert_eq!(people[0].name, "Person 1");
        assert_eq!(people[0].roles, ["a", "0", "1", "2", "3"]);
        assert_eq!(people[1].roles, ["a"]);
    }
}
