//! Adopting a row whose list goes on the blocklist.

use super::{Choices, Decider, Effect, Held, Plan, PlanField, Writes, file_values};
use crate::entity::enums::MediaKind;
use crate::import_export::models::ImportEntry;

/// Work out what putting the title of `entry` on the blocklist does, for a
/// user who has it there already when `blocked`. The library is never written
/// to. A title that is in it is not blocked unless the user says so: that is a
/// conflict, and the library wins.
pub fn block(
    held: Option<&Held>,
    blocked: bool,
    entry: &ImportEntry,
    kind: MediaKind,
    choices: &Choices,
) -> Plan {
    let library = held.map(Held::values);
    let mut decider = Decider {
        choices,
        fields: Vec::new(),
    };
    let tracked = held.is_some_and(|h| !h.trashed);
    let block = decider.takes(PlanField::Blocklist, !blocked, !tracked);
    Plan {
        effect: if block {
            Effect::Blocklisted
        } else {
            Effect::Unchanged
        },
        file: file_values(entry, kind),
        result: library.clone().unwrap_or_default(),
        library,
        fields: decider.fields,
        logs: 0,
        writes: Writes {
            block,
            ..Default::default()
        },
    }
}
