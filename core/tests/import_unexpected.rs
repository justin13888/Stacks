//! What an importer says of a file it cannot keep all of: an unknown field
//! or a bad value at any level of any shape is reported with where it is and
//! what it says, and a file that is not a whole list of titles is refused.

use serde_json::{Value, json};
use stacks_core::import_export::import::report::{FindingGroup, Parsed};
use stacks_core::import_export::import::{mal, tmdb};
use stacks_core::import_export::{ImportEntry, ImportExportError};

/// What each unexpected part is: its row's number, path and value.
fn unexpected(parsed: &Parsed) -> Vec<(Option<i32>, String, String)> {
    findings(parsed, FindingGroup::Unexpected)
}

fn findings(parsed: &Parsed, group: FindingGroup) -> Vec<(Option<i32>, String, String)> {
    parsed
        .findings()
        .into_iter()
        .filter(|f| f.group == group)
        .inspect(|f| assert_eq!(f.reason.is_some(), group == FindingGroup::Unexpected))
        .map(|f| (f.row, f.path, f.value))
        .collect()
}

fn at(row: impl Into<Option<i32>>, path: &str, value: &str) -> (Option<i32>, String, String) {
    (row.into(), path.into(), value.into())
}

fn refusal(result: Result<Parsed, ImportExportError>) -> String {
    match result {
        Err(ImportExportError::ParseError(why)) => why,
        other => panic!("not refused: {other:?}"),
    }
}

fn mal_json(doc: &Value) -> Result<Parsed, ImportExportError> {
    mal::parse_mal_json(doc.to_string().as_bytes())
}

fn tmdb_json(doc: &Value) -> Result<Parsed, ImportExportError> {
    tmdb::parse_tmdb_json(doc.to_string().as_bytes())
}

// ---------------------------------------------- an unknown field, a bad value

#[test]
fn mal_xml_reports_an_unknown_field_and_a_bad_value_at_every_level() {
    let parsed = mal::parse_mal_xml(
        br#"<myanimelist version="2">
        stray
        <extra><deep a="1">x</deep></extra>
        <myinfo>
            <user_name>ada</user_name>
            <user_export_type>7</user_export_type>
            <user_total_anime>9</user_total_anime>
            <user_badge>gold</user_badge>
        </myinfo>
        <anime id="5">
            <series_animedb_id>x1</series_animedb_id>
            <series_title lang="en">Cowboy Bebop</series_title>
            <series_type>Radio</series_type>
            <series_episodes>many</series_episodes>
            <my_watched_episodes>10001</my_watched_episodes>
            <my_start_date>2024-13-01</my_start_date>
            <my_finish_date>soon</my_finish_date>
            <my_score>11</my_score>
            <my_score>5</my_score>
            <my_status>Reading</my_status>
            <my_comments><b>bold</b></my_comments>
            <my_times_watched>1001</my_times_watched>
            <my_rewatching>maybe</my_rewatching>
            <my_tags>space, jazz,,space</my_tags>
            <my_priority>HIGH</my_priority>
            <my_storage></my_storage>
            <my_mood>blue &amp; low</my_mood>
        </anime>
    </myanimelist>"#,
    )
    .unwrap();
    let anime = |field: &str| format!("/myanimelist/anime[1]/{field}");
    let mut found = unexpected(&parsed);
    found.sort();
    let mut expected = vec![
        at(None, "/myanimelist/@*", r#"version="2""#),
        at(None, "/myanimelist/text()", "stray"),
        at(
            None,
            "/myanimelist/extra",
            r#"<extra><deep a="1">x</deep></extra>"#,
        ),
        at(None, "/myanimelist/myinfo/user_export_type", "7"),
        at(None, "/myanimelist/myinfo/user_total_anime", "9"),
        at(None, "/myanimelist/myinfo/user_badge", "gold"),
        at(1, &anime("@*"), r#"id="5""#),
        at(1, &anime("series_animedb_id"), "x1"),
        at(1, &anime("series_title/@*"), r#"lang="en""#),
        at(1, &anime("series_type"), "Radio"),
        at(1, &anime("series_episodes"), "many"),
        at(1, &anime("my_watched_episodes"), "10001"),
        at(1, &anime("my_start_date"), "2024-13-01"),
        at(1, &anime("my_finish_date"), "soon"),
        at(1, &anime("my_score"), "11"),
        at(1, &anime("my_score[2]"), "5"),
        at(1, &anime("my_status"), "Reading"),
        at(
            1,
            &anime("my_comments"),
            "<my_comments><b>bold</b></my_comments>",
        ),
        at(1, &anime("my_times_watched"), "1001"),
        at(1, &anime("my_rewatching"), "maybe"),
        at(1, &anime("my_mood"), "blue & low"),
    ];
    expected.sort();
    assert_eq!(found, expected);
    // A known field with no place is listed with its value; one that says
    // nothing has nothing to list.
    assert_eq!(
        findings(&parsed, FindingGroup::NoPlace),
        [
            at(1, &anime("my_priority"), "HIGH"),
            at(None, "/myanimelist/myinfo/user_name", "ada"),
        ]
    );
    // What can be read is, and nothing stands in for the rest.
    let row = &parsed.rows[0];
    assert!(row.original.starts_with(r#"<anime id="5">"#) && row.original.ends_with("</anime>"));
    let blocked = row.entry.blocked.clone();
    assert!(blocked.as_deref().unwrap().contains("Reading"));
    assert_eq!(
        row.entry,
        ImportEntry {
            source: "mal".into(),
            title: Some("Cowboy Bebop".into()),
            tags: vec!["space".into(), "jazz".into()],
            blocked,
            ..Default::default()
        }
    );
}

#[test]
fn mal_xml_with_nothing_in_an_element_still_reports_its_attributes() {
    let empty = mal::parse_mal_xml(br#"<myanimelist version="2"/>"#).unwrap();
    assert_eq!(
        unexpected(&empty),
        [at(None, "/myanimelist/@*", r#"version="2""#)]
    );
    let row = mal::parse_mal_xml(br#"<myanimelist><anime id="5"/></myanimelist>"#).unwrap();
    assert_eq!(
        unexpected(&row),
        [at(1, "/myanimelist/anime[1]/@*", r#"id="5""#)]
    );
    assert_eq!(row.rows.len(), 1, "an empty row is still a row");
    let twice = br#"<myanimelist><myinfo a="1"/><myinfo b="2"/><anime><anime c="3"/></anime></myanimelist>"#;
    assert_eq!(
        unexpected(&mal::parse_mal_xml(twice).unwrap()),
        [
            at(None, "/myanimelist/myinfo[2]/@*", r#"b="2""#),
            at(None, "/myanimelist/myinfo[2]", ""),
            at(1, "/myanimelist/anime[1]/anime[1]/@*", r#"c="3""#),
            at(1, "/myanimelist/anime[1]/anime[1]", ""),
            at(None, "/myanimelist/myinfo/@*", r#"a="1""#),
        ]
    );
}

/// A list entry of the MAL API with something wrong in every member, and
/// what is unexpected in it, by path within the entry.
fn bad_api_item() -> (Value, Vec<(&'static str, &'static str)>) {
    (
        json!({
            "node": {
                "id": 0, "title": 7, "media_type": "radio", "num_episodes": -1,
                "start_date": "1995-02-30", "mean": 8.5, "aired": true
            },
            "list_status": {
                "status": "rewound", "score": 8.5, "num_episodes_watched": "12",
                "is_rewatching": "no", "start_date": 2024, "finish_date": "2024-00-05",
                "num_times_rewatched": 5000, "comments": ["x"], "tags": ["a", 3],
                "priority": 2, "mood": "blue"
            },
            "ranking": 4
        }),
        vec![
            (".node.id", "0"),
            (".node.title", "7"),
            (".node.media_type", "\"radio\""),
            (".node.num_episodes", "-1"),
            (".node.start_date", "\"1995-02-30\""),
            (".node.aired", "true"),
            (".list_status.status", "\"rewound\""),
            (".list_status.score", "8.5"),
            (".list_status.num_episodes_watched", "\"12\""),
            (".list_status.is_rewatching", "\"no\""),
            (".list_status.start_date", "2024"),
            (".list_status.finish_date", "\"2024-00-05\""),
            (".list_status.num_times_rewatched", "5000"),
            (".list_status.comments", "[\"x\"]"),
            (".list_status.tags[1]", "3"),
            (".list_status.mood", "\"blue\""),
            (".ranking", "4"),
        ],
    )
}

#[test]
fn a_mal_api_list_reports_an_unknown_field_and_a_bad_value_at_every_level() {
    let (item, bad) = bad_api_item();
    let page = json!({
        "data": [item, "not an entry"],
        "paging": {"next": 5, "first": "x"},
        "season": {"year": 2024}
    });
    // One page, several, and the bare `data` array.
    for (doc, page_at, data_at) in [
        (page.clone(), "$", "$.data"),
        (json!([page, 5]), "$[0]", "$[0].data"),
        (page["data"].clone(), "", "$"),
    ] {
        let parsed = mal_json(&doc).unwrap();
        let mut expected: Vec<_> = bad
            .iter()
            .map(|(path, value)| at(1, &format!("{data_at}[0]{path}"), value))
            .collect();
        expected.push(at(None, &format!("{data_at}[1]"), "\"not an entry\""));
        if !page_at.is_empty() {
            expected.push(at(None, &format!("{page_at}.paging.next"), "5"));
            expected.push(at(None, &format!("{page_at}.paging.first"), "\"x\""));
            expected.push(at(None, &format!("{page_at}.season"), "{\"year\":2024}"));
        }
        if page_at == "$[0]" {
            expected.push(at(None, "$[1]", "5"));
        }
        let mut found = unexpected(&parsed);
        found.sort();
        expected.sort();
        assert_eq!(found, expected);
        assert_eq!(
            findings(&parsed, FindingGroup::NoPlace),
            [
                at(1, &format!("{data_at}[0].list_status.priority"), "2"),
                at(1, &format!("{data_at}[0].node.mean"), "8.5"),
            ]
        );
        assert_eq!(parsed.rows.len(), 1);
        assert_eq!(parsed.rows[0].entry.tags, ["a"]);
        assert!(parsed.rows[0].entry.refusal().is_some());
    }
}

#[test]
fn the_loose_mal_array_reports_an_unknown_field_and_a_bad_value() {
    // Written out, so a repeated member and the row's own spacing are kept.
    let file = r#"[ {"mal_id": 1.5, "title": {}, "status": 2, "score": -1,
        "episodes_watched": 2.5, "started_at": "x",  "completed_at": false,
        "volume": 1, "volume": 2}, null, {"mal_id": 5, "score": 7} ]"#;
    let parsed = mal::parse_mal_json(file.as_bytes()).unwrap();
    assert_eq!(
        unexpected(&parsed),
        [
            at(1, "$[0].volume", "2"),
            at(1, "$[0].mal_id", "1.5"),
            at(1, "$[0].title", "{}"),
            at(1, "$[0].status", "2"),
            at(1, "$[0].score", "-1"),
            at(1, "$[0].episodes_watched", "2.5"),
            at(1, "$[0].started_at", "\"x\""),
            at(1, "$[0].completed_at", "false"),
            at(1, "$[0].volume", "1"),
            at(None, "$[1]", "null"),
        ]
    );
    assert!(parsed.rows[0].original.contains(r#""x",  "completed_at""#));
    assert_eq!(parsed.rows[1].original, r#"{"mal_id": 5, "score": 7}"#);
    assert_eq!(parsed.rows[1].entry.score, Some(70));
}

#[test]
fn tmdb_lists_report_an_unknown_field_and_a_bad_value_at_every_level() {
    let page = json!({
        "page": 1, "total_pages": "1", "total_results": 9, "dates": {"a": 1},
        "results": [
            {
                "id": 550, "title": "Fight Club", "name": "Another", "media_type": "person",
                "release_date": "1999-99-99", "rating": 9.55, "vote_count": 3, "mood": "x",
                "account_rating": {"value": 11, "created_at": "2024-01-02", "device": "tv"}
            },
            false
        ]
    });
    for (doc, path) in [
        (page.clone(), "$"),
        (json!([page, {}]), "$[0]"),
        (
            json!({"rated/movies": page, "rated/tv": 5, "seen/movies": [1]}),
            r#"$["rated/movies"]"#,
        ),
        (
            json!({"rated/movies": [page, {}], "rated/tv": 5, "seen/movies": [1]}),
            r#"$["rated/movies"][0]"#,
        ),
    ] {
        let parsed = tmdb_json(&doc).unwrap();
        let result = |field: &str| format!("{path}.results[0].{field}");
        let mut expected = vec![
            at(None, &format!("{path}.total_pages"), "\"1\""),
            at(None, &format!("{path}.total_results"), "9"),
            at(None, &format!("{path}.dates"), "{\"a\":1}"),
            at(None, &format!("{path}.results[1]"), "false"),
            at(1, &result("name"), "\"Another\""),
            at(1, &result("media_type"), "\"person\""),
            at(1, &result("release_date"), "\"1999-99-99\""),
            at(1, &result("rating"), "9.55"),
            at(1, &result("mood"), "\"x\""),
            at(1, &result("account_rating.value"), "11"),
            at(1, &result("account_rating.device"), "\"tv\""),
        ];
        if doc.get("rated/tv").is_some() {
            expected.push(at(None, r#"$["rated/tv"]"#, "5"));
            expected.push(at(None, r#"$["seen/movies"]"#, "[1]"));
        }
        if let Some(i) = path.strip_suffix("[0]") {
            expected.push(at(None, &format!("{i}[1]"), "{}"));
        }
        // `serde_json` writes an object's members by name, so `name` is read
        // before `title`, and it is the title that disagrees.
        expected[4] = at(1, &result("title"), "\"Fight Club\"");
        let mut found = unexpected(&parsed);
        found.sort();
        expected.sort();
        assert_eq!(found, expected, "{doc}");
        assert_eq!(
            findings(&parsed, FindingGroup::NoPlace),
            [
                at(1, &result("vote_count"), "3"),
                at(1, &result("account_rating.created_at"), "\"2024-01-02\""),
            ]
        );
        let entry = &parsed.rows[0].entry;
        assert_eq!((entry.score, entry.year), (None, None));
        // Rated, though the rating cannot be read: not on the watchlist.
        assert_eq!(entry.status.as_deref(), Some("completed"));
        assert!(entry.refusal().unwrap().contains("person"));
    }
}

#[test]
fn the_loose_tmdb_array_reports_an_unknown_field_and_a_bad_value() {
    let parsed = tmdb_json(&json!([
        {"tmdb_id": 3_000_000_000_u64, "title": "a\u{0}b", "media_type": "book",
         "status": "Abandoned", "rating": true, "review": "x"},
        7
    ]))
    .unwrap();
    assert_eq!(
        unexpected(&parsed),
        [
            at(1, "$[0].media_type", "\"book\""),
            at(1, "$[0].rating", "true"),
            at(1, "$[0].review", "\"x\""),
            at(1, "$[0].status", "\"Abandoned\""),
            at(1, "$[0].title", "\"a\\u0000b\""),
            at(1, "$[0].tmdb_id", "3000000000"),
            at(None, "$[1]", "7"),
        ]
    );
}

#[test]
fn what_one_tmdb_list_says_against_another_is_reported() {
    let parsed = tmdb_json(&json!({
        "favorite/movies": {"results": [{"id": 550, "title": "Fight Club", "rating": 8}]},
        "rated/movies": {"results": [{"id": 550, "title": "Fight Club", "rating": 9.5}]},
    }))
    .unwrap();
    assert_eq!(
        unexpected(&parsed),
        [at(1, r#"$["rated/movies"].results[0].rating"#, "9.5")]
    );
    let [row] = &parsed.rows[..] else {
        panic!("one title is one row")
    };
    assert_eq!(row.entry.score, Some(80));
    assert_eq!(row.entry.favourite, Some(true));
    assert_eq!(
        row.original.lines().count(),
        2,
        "both occurrences are kept: {}",
        row.original
    );
}

// ------------------------------------------------------ files refused outright

#[test]
fn a_manga_list_is_refused_whatever_says_so() {
    for xml in [
        "<myanimelist><myinfo><user_export_type>2</user_export_type></myinfo></myanimelist>",
        "<myanimelist><manga><manga_mangadb_id>2</manga_mangadb_id></manga></myanimelist>",
        "<myanimelist><anime><series_type>Light Novel</series_type></anime></myanimelist>",
    ] {
        let why = refusal(mal::parse_mal_xml(xml.as_bytes()));
        assert!(why.contains("manga list"), "{why}");
    }
    for doc in [
        json!({"data": [{"node": {"id": 2, "num_chapters": 1}}]}),
        json!({"data": [{"node": {"id": 2}, "list_status": {"num_chapters_read": 1}}]}),
        json!([{"node": {"id": 2}, "list_status": {"is_rereading": false}}]),
        json!([{"mal_id": 2, "num_volumes_read": 1}]),
        json!([{"mal_id": 2, "media_type": "manga"}]),
        json!({"data": [{"node": {"id": 1, "media_type": "tv"}},
                        {"node": {"id": 2, "media_type": "one_shot"}}]}),
        json!([{"node": {"id": 2, "media_type": "Manhwa"}}]),
    ] {
        let why = refusal(mal_json(&doc));
        assert!(why.contains("manga list"), "{why}");
    }
    let why = refusal(mal::parse_mal_xml(b"<export><anime/></export>"));
    assert!(why.contains("<export>"), "{why}");
}

#[test]
fn a_malformed_xml_file_is_refused_with_what_is_wrong_in_it() {
    for (xml, wrong) in [
        ("<myanimelist><anime></myanimelist>", "`</anime>`"),
        ("<myanimelist>&#0;</myanimelist>", "0x0"),
        ("<myanimelist>&#xzz;</myanimelist>", "invalid digit"),
        ("<myanimelist><!-- ", "comment"),
    ] {
        let why = refusal(mal::parse_mal_xml(xml.as_bytes()));
        assert!(why.starts_with("MAL XML: ") && why.contains(wrong), "{why}");
    }
}

fn mal_page(id: i32, previous: Option<&str>, next: Option<&str>) -> Value {
    let mut paging = serde_json::Map::new();
    for (name, link) in [("previous", previous), ("next", next)] {
        if let Some(query) = link {
            paging.insert(
                name.into(),
                json!(format!("https://api.example.test/{query}")),
            );
        }
    }
    json!({"data": [{"node": {"id": id}}], "paging": paging})
}

#[test]
fn a_mal_list_with_a_page_missing_is_refused_and_a_whole_one_is_read() {
    let first = mal_page(1, None, Some("?offset=10&limit=10"));
    let second = mal_page(2, Some("?offset=0&limit=10"), Some("?offset=20&limit=10"));
    let third = mal_page(3, Some("?offset=10&limit=10"), None);
    for (pages, missing) in [
        (json!(first), "another page after page 1"),
        (json!([first, third]), "another page after page 1"),
        (json!([first, second]), "another page after page 2"),
        (json!([second, third]), "another page before page 1"),
        (json!([mal_page(1, None, Some("next"))]), "after page 1"),
        (json!([mal_page(1, Some("prev"), None)]), "before page 1"),
    ] {
        let why = refusal(mal_json(&pages));
        assert!(why.contains(missing), "{why}");
        assert!(why.contains("as one array"), "{why}");
    }
    for pages in [
        json!([first, second, third]),
        json!([third, first, second]),
        // Links that name no place: the pages have to be in order.
        json!([
            mal_page(1, None, Some("next")),
            mal_page(2, Some("prev"), None)
        ]),
    ] {
        let parsed = mal_json(&pages).unwrap();
        assert_eq!(parsed.rows.len(), pages.as_array().unwrap().len());
        assert_eq!(unexpected(&parsed), []);
    }
}

fn tmdb_page(id: i32, page: i32, pages: i32, results: i32) -> Value {
    json!({"page": page, "total_pages": pages, "total_results": results,
           "results": [{"id": id, "title": "x"}]})
}

#[test]
fn a_tmdb_list_with_a_page_missing_is_refused_and_a_whole_one_is_read() {
    let first = tmdb_page(1, 1, 2, 2);
    let second = tmdb_page(2, 2, 2, 2);
    for (doc, missing) in [
        (first.clone(), "page 2 of a list of 2"),
        (second.clone(), "page 1 of a list of 2"),
        (json!({"rated/movies": first}), "page 2 of a list of 2"),
        (
            json!({"rated/movies": [first, second], "rated/tv": [second]}),
            "page 1 of a list of 2",
        ),
        // Two lists of two pages, one of them without its second.
        (json!([first, second, first]), "page 2 of a list of 2"),
        (
            json!({"page": 3, "results": [{"id": 1}]}),
            "page 1 of a list of 3",
        ),
        (tmdb_page(1, 1, i32::MAX, 2), "page 2 of a list of"),
    ] {
        let why = refusal(tmdb_json(&doc));
        assert!(why.contains(missing), "{why}");
    }
    for (doc, rows) in [
        (json!([second, first]), 2),
        (json!([first, second, tmdb_page(3, 1, 1, 1)]), 3),
        (json!([first, second, first, second]), 2),
        (json!({"rated/movies": [first, second]}), 2),
    ] {
        let parsed = tmdb_json(&doc).unwrap();
        assert_eq!(parsed.rows.len(), rows);
        assert_eq!(unexpected(&parsed), []);
    }
}

#[test]
fn a_file_with_more_parts_than_can_be_kept_is_refused() {
    let file = format!("[{{\"mal_id\":1{}}}]", ",\"\":0".repeat(500_001));
    assert!(refusal(mal::parse_mal_json(file.as_bytes())).contains("split it"));
}
