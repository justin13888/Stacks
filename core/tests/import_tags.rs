//! A tag whose name is too long to be one, in each format that has tags: it
//! is reported where it stands, and costs its row nothing else.

mod common;

use std::sync::Arc;

use sea_orm::ConnectionTrait;
use serde_json::json;
use stacks_core::entity::enums::{ImportSource, ImportStatus};
use stacks_core::import_export::ImportPipeline;
use stacks_core::import_export::import::fields::MAX_TAG_CHARS;
use stacks_core::import_export::import::mal;
use stacks_core::import_export::import::pipeline;
use stacks_core::import_export::import::report::{Fate, FindingGroup, Parsed};
use stacks_core::library::LibraryService;
use stacks_core::media::provider::{CameoProvider, ProviderSettings};
use stacks_core::tags::TagService;

/// One watched title with those tags, in MAL's XML export.
fn xml(tags: &[&str]) -> String {
    format!(
        "<myanimelist><anime><series_animedb_id>30</series_animedb_id>\
         <my_status>Watching</my_status><my_score>8</my_score>\
         <my_tags>{}</my_tags></anime></myanimelist>",
        tags.join(", ")
    )
}

/// The same title, in MAL's JSON.
fn json(tags: &[&str]) -> String {
    json!([{
        "node": {"id": 30, "title": "Evangelion"},
        "list_status": {"status": "watching", "score": 8, "tags": tags},
    }])
    .to_string()
}

/// Every part of the row's tags: where it is, what it says, and whether it
/// was kept.
fn tag_parts(parsed: &Parsed) -> Vec<(&str, &str, bool)> {
    parsed
        .parts
        .iter()
        .filter(|p| p.path.contains("tags"))
        .map(|p| (p.path.as_str(), p.value.as_str(), p.fate == Fate::Mapped))
        .collect()
}

#[test]
fn a_tag_as_long_as_the_limit_is_kept() {
    // Counted in characters: these are 200 bytes.
    let longest = "é".repeat(MAX_TAG_CHARS);
    for parsed in [
        mal::parse_mal_xml(xml(&[&longest]).as_bytes()).unwrap(),
        mal::parse_mal_json(json(&[&longest]).as_bytes()).unwrap(),
    ] {
        assert_eq!(parsed.rows[0].entry.tags, [longest.as_str()]);
        assert_eq!(parsed.findings(), []);
    }
}

#[test]
fn each_overlong_tag_in_xml_is_a_part_of_its_own() {
    let (a, b) = ("é".repeat(MAX_TAG_CHARS + 1), "b".repeat(6_400));
    // A blank between commas is no tag, and still counts in the numbering.
    let parsed = mal::parse_mal_xml(xml(&["space", &a, "", "jazz", &b]).as_bytes()).unwrap();
    assert_eq!(parsed.rows[0].entry.tags, ["space", "jazz"]);
    let at = "/myanimelist/anime[1]/my_tags/tokenize(., ',')";
    assert_eq!(
        tag_parts(&parsed),
        [
            (format!("{at}[1]").as_str(), "space", true),
            (format!("{at}[2]").as_str(), a.as_str(), false),
            (format!("{at}[4]").as_str(), "jazz", true),
            (format!("{at}[5]").as_str(), b.as_str(), false),
        ]
    );
}

#[test]
fn each_overlong_tag_in_json_is_unexpected() {
    let (a, b) = ("é".repeat(MAX_TAG_CHARS + 1), "b".repeat(6_400));
    let parsed = mal::parse_mal_json(json(&["space", &a, "jazz", &b]).as_bytes()).unwrap();
    assert_eq!(parsed.rows[0].entry.tags, ["space", "jazz"]);
    let at = "$[0].list_status.tags";
    assert_eq!(
        tag_parts(&parsed),
        [
            (format!("{at}[0]").as_str(), "\"space\"", true),
            (format!("{at}[1]").as_str(), &*format!("\"{a}\""), false),
            (format!("{at}[2]").as_str(), "\"jazz\"", true),
            (format!("{at}[3]").as_str(), &*format!("\"{b}\""), false),
        ]
    );
}

/// The name is one PostgreSQL cannot index, so were it kept, adopting would
/// fail whole.
#[tokio::test]
async fn a_row_with_an_overlong_tag_is_adopted_without_it() {
    let t = test_db!();
    // Letters in no order, so that the database cannot compress them.
    let mut seed = 1_u32;
    let long: String = (0..6_400)
        .map(|_| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            char::from(b'a' + ((seed >> 16) % 26) as u8)
        })
        .collect();
    let show = common::show(&t.db, 7).await;
    t.db.execute_unprepared(&format!(
        "INSERT INTO media_refs (media_id, provider, kind, external_id, is_primary) \
         VALUES ('{}', 'mal', 'show', '30', false)",
        show.id
    ))
    .await
    .unwrap();
    let unused = CameoProvider::new("unused", &ProviderSettings::default()).unwrap();
    let pipeline = ImportPipeline::new(t.db.clone(), Arc::new(unused));
    let tags = TagService::new(t.db.clone());
    let library = LibraryService::new(t.db.clone());

    let list = ["space", &long, "jazz"];
    for (source, file) in [
        (ImportSource::MalXml, xml(&list)),
        (ImportSource::MalJson, json(&list)),
    ] {
        let user = common::user(&t.db).await.id;
        let import = pipeline::submit(&t.db, user, source, None, file.into_bytes(), 1 << 20)
            .await
            .unwrap()
            .id;
        let found = pipeline::findings(&t.db, import).await.unwrap().unwrap();
        let [finding] = &found[..] else {
            panic!("one finding, not {found:?}")
        };
        assert_eq!(finding.group, FindingGroup::Unexpected);
        assert_eq!(finding.row, Some(1));
        assert!(finding.value.contains(&long));
        assert!(finding.reason.as_deref().unwrap().contains("100 character"));

        let report = pipeline.run(import).await.unwrap();
        assert_eq!(report.status, ImportStatus::Planned);
        assert_eq!((report.counts.matched, report.counts.failed), (1, 0));
        pipeline::acknowledge(&t.db, import, None).await.unwrap();
        pipeline::adopt(&t.db, import).await.unwrap();

        let entry = library.get(user, show.id).await.unwrap().unwrap();
        assert_eq!(entry.entry.score, Some(80), "the rest of the row");
        let on = tags.get_tags_for_media(user, show.id).await.unwrap();
        let on: Vec<_> = on.into_iter().map(|t| t.name).collect();
        assert_eq!(on, ["jazz", "space"]);
    }
}
