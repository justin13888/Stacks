//! Every part of an imported file is accounted for: for any file a parser
//! takes, the parts that are mapped, have no place and are unexpected are
//! together the whole of it, each once and with the value the file has.

use std::collections::BTreeMap;

use proptest::prelude::*;
use serde_json::{Value, json};
use stacks_core::import_export::ImportExportError;
use stacks_core::import_export::import::fields::MAX_TAGS;
use stacks_core::import_export::import::report::{Fate, Parsed};
use stacks_core::import_export::import::{mal, tmdb};

fn mal_json(doc: &Value) -> Result<Parsed, ImportExportError> {
    mal::parse_mal_json(doc.to_string().as_bytes())
}

fn tmdb_json(doc: &Value) -> Result<Parsed, ImportExportError> {
    tmdb::parse_tmdb_json(doc.to_string().as_bytes())
}

/// Every node of `value` by its path, and which of them are leaves.
fn walk(value: &Value, path: String, out: &mut BTreeMap<String, (Value, bool)>) {
    let children: Vec<(String, &Value)> = match value {
        Value::Object(members) => members
            .iter()
            .map(|(name, v)| {
                let plain = name.chars().all(|c| c.is_ascii_lowercase() || c == '_');
                let step = if plain {
                    format!(".{name}")
                } else {
                    format!("[{}]", json!(name))
                };
                (step, v)
            })
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (format!("[{i}]"), v))
            .collect(),
        _ => Vec::new(),
    };
    out.insert(path.clone(), (value.clone(), children.is_empty()));
    for (step, child) in children {
        walk(child, format!("{path}{step}"), out);
    }
}

fn covers(part: &str, leaf: &str) -> bool {
    leaf.strip_prefix(part)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
}

/// Each leaf of `doc` is in exactly one part, each part says what `doc` has
/// there, and a field no source writes is always unexpected.
fn assert_whole(doc: &Value, parsed: &Parsed) {
    let mut nodes = BTreeMap::new();
    walk(doc, "$".into(), &mut nodes);
    for (leaf, _) in nodes.iter().filter(|(_, (_, leaf))| *leaf) {
        let parts = parsed.parts.iter().filter(|p| covers(&p.path, leaf));
        assert_eq!(parts.count(), 1, "{leaf} of {doc}");
    }
    for part in &parsed.parts {
        let (value, _) = nodes.get(&part.path).expect("a part is in the file");
        assert_eq!(*value, serde_json::from_str::<Value>(&part.value).unwrap());
        if part.path.contains("zz") {
            assert!(matches!(part.fate, Fate::Unexpected(_)), "{part:?}");
        }
        assert!(part.row.is_none_or(|r| r < parsed.rows.len()));
    }
}

fn any_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        (-3_i64..12).prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        (0_u8..=20).prop_map(|n| Value::from(f64::from(n) / 2.0)),
        prop::sample::select(vec![
            "",
            " ",
            "tv",
            "movie",
            "completed",
            "2024-05-00",
            "0000-00-00",
            "x, y",
            "é\"\\",
            "9",
        ])
        .prop_map(Value::from),
    ];
    leaf.prop_recursive(2, 8, 3, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..3).prop_map(Value::from),
            prop::collection::btree_map("[a-z .]{1,4}", inner, 0..3)
                .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

/// An object with some of `names`, holding anything.
fn object(names: &'static [&'static str]) -> impl Strategy<Value = Value> {
    prop::collection::btree_map(
        prop::sample::select(names).prop_map(str::to_owned),
        any_value(),
        0..names.len(),
    )
    .prop_map(|m| Value::Object(m.into_iter().collect()))
}

fn with(mut object: Value, name: &str, value: Value) -> Value {
    object[name] = value;
    object
}

const NODE: &[&str] = &[
    "id",
    "title",
    "media_type",
    "num_episodes",
    "start_date",
    "genres",
    "zz",
];
const STATUS: &[&str] = &[
    "status",
    "score",
    "num_episodes_watched",
    "is_rewatching",
    "start_date",
    "finish_date",
    "num_times_rewatched",
    "comments",
    "tags",
    "priority",
    "zz",
    "zz top",
];
const LOOSE_MAL: &[&str] = &[
    "mal_id",
    "title",
    "status",
    "score",
    "episodes_watched",
    "started_at",
    "completed_at",
    "zz",
];
const RESULT: &[&str] = &[
    "id",
    "media_type",
    "title",
    "name",
    "release_date",
    "first_air_date",
    "rating",
    "account_rating",
    "overview",
    "genre_ids",
    "zz",
];
const LOOSE_TMDB: &[&str] = &["tmdb_id", "title", "media_type", "status", "rating", "zz"];
const LISTS: &[&str] = &[
    "rated/movies",
    "rated/tv",
    "watchlist/tv",
    "favorite/movies",
];

/// `(whether it is a TMDB file, the file)`, in every shape either parser
/// reads.
fn any_file() -> impl Strategy<Value = (bool, Value)> {
    let item = (object(NODE), object(STATUS), object(&["zz"]))
        .prop_map(|(node, status, rest)| with(with(rest, "node", node), "list_status", status));
    let items = prop::collection::vec(prop_oneof![9 => item, 1 => any_value()], 1..4);
    let page = (items.clone(), object(&["zz"]), object(&["zz"]))
        .prop_map(|(data, paging, rest)| with(with(rest, "data", data.into()), "paging", paging))
        .boxed();
    let results = prop::collection::vec(prop_oneof![9 => object(RESULT), 1 => any_value()], 0..4);
    let list = (results, object(&["zz", "total_results"]))
        .prop_map(|(results, rest)| with(with(rest, "results", results.into()), "page", json!(1)))
        .boxed();
    let dump = prop::collection::btree_map(
        prop::sample::select(LISTS).prop_map(str::to_owned),
        prop_oneof![
            4 => list.clone(),
            2 => list.clone().prop_map(|l| json!([l])),
            1 => any_value()
        ],
        1..4,
    );
    prop_oneof![
        page.clone().prop_map(|p| (false, p)),
        prop::collection::vec(page, 1..3).prop_map(|p| (false, p.into())),
        items.prop_map(|i| (false, i.into())),
        prop::collection::vec(object(LOOSE_MAL), 0..4).prop_map(|l| (false, l.into())),
        list.clone().prop_map(|l| (true, l)),
        prop::collection::vec(list, 1..3).prop_map(|l| (true, l.into())),
        (dump, object(&["zz"])).prop_map(|(dump, mut rest)| {
            rest.as_object_mut().unwrap().extend(dump);
            (true, rest)
        }),
        prop::collection::vec(object(LOOSE_TMDB), 0..4).prop_map(|l| (true, l.into())),
    ]
}

const ANIME: &[&str] = &[
    "series_animedb_id",
    "series_title",
    "series_type",
    "my_score",
    "my_status",
    "my_start_date",
    "my_tags",
    "my_priority",
    "my_rewatching",
    "zz",
];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    #[test]
    fn the_parts_of_a_json_file_are_the_whole_file((is_tmdb, doc) in any_file()) {
        let read = if is_tmdb { tmdb_json(&doc) } else { mal_json(&doc) };
        match read {
            Ok(parsed) => assert_whole(&doc, &parsed),
            // Only a file in which no row can be told for one is refused.
            Err(e) => prop_assert!(e.to_string().contains("not a "), "{e}: {doc}"),
        }
    }

    #[test]
    fn the_parts_of_a_mal_xml_file_are_the_whole_file(
        rows in prop::collection::vec(
            prop::collection::vec((prop::sample::select(ANIME), "[ -~]{0,8}", any::<bool>()), 0..12),
            0..4,
        )
    ) {
        let mut xml = String::from("<myanimelist>");
        // Each element's row, name and trimmed text.
        let mut leaves = Vec::new();
        for (row, fields) in rows.iter().enumerate() {
            xml.push_str("<anime>");
            if fields.is_empty() {
                leaves.push((row, "anime".to_owned(), String::new()));
            }
            for (name, text, cdata) in fields {
                let text = text.replace("]]>", "");
                let written = if *cdata {
                    format!("<![CDATA[{text}]]>")
                } else {
                    quick_xml_escape(&text)
                };
                xml.push_str(&format!("<{name}>{written}</{name}>"));
                leaves.push((row, (*name).to_owned(), text.trim().to_owned()));
            }
            xml.push_str("</anime>");
        }
        xml.push_str("</myanimelist>");
        let parsed = mal::parse_mal_xml(xml.as_bytes()).unwrap();
        let mut parts: Vec<_> = parsed
            .parts
            .iter()
            .map(|p| {
                let name = p.path.rsplit('/').next().unwrap();
                let name = name.split('[').next().unwrap().to_owned();
                if name == "zz" {
                    assert!(matches!(p.fate, Fate::Unexpected(_)));
                }
                (p.row.unwrap(), name, p.value.clone())
            })
            .collect();
        parts.sort();
        leaves.sort();
        prop_assert_eq!(parts, leaves);
        prop_assert_eq!(parsed.rows.len(), rows.len());
    }
}

fn quick_xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&#62;")
}

/// `n` different tags, then the first of them again when `again`.
fn tags(n: usize, again: bool) -> Vec<String> {
    let first = again.then(|| "t0".to_owned());
    (0..n).map(|i| format!("t{i}")).chain(first).collect()
}

/// What each format makes of one title with those tags: the tags its row
/// has, and the fate of each part of the list.
fn tagged(tags: &[String]) -> [(Vec<String>, Vec<Fate>); 2] {
    let list = tags.join(",");
    let xml = format!("<myanimelist><anime><my_tags>{list}</my_tags></anime></myanimelist>");
    let doc = json!([{"node": {"id": 1}, "list_status": {"tags": tags}}]);
    let of = |parsed: Parsed, name: &str| {
        let fates = parsed.parts.iter().filter(|p| p.path.contains(name));
        let fates = fates.map(|p| p.fate.clone()).collect();
        (parsed.rows[0].entry.tags.clone(), fates)
    };
    [
        of(mal::parse_mal_xml(xml.as_bytes()).unwrap(), "/my_tags"),
        of(mal_json(&doc).unwrap(), ".tags"),
    ]
}

#[test]
fn a_title_keeps_as_many_tags_as_the_limit_each_once_and_in_order() {
    for (read, fates) in tagged(&tags(MAX_TAGS - 1, true)) {
        assert_eq!(read, tags(MAX_TAGS - 1, false));
        assert!(fates.iter().all(|f| *f == Fate::Mapped));
    }
}

#[test]
fn a_list_of_too_many_tags_is_reported_whole_however_long() {
    // The longest is near the 10 MiB an upload may be: comparing each tag to
    // every other would not end within a test run.
    for n in [MAX_TAGS + 1, 1_000_000] {
        for (read, fates) in tagged(&tags(n, false)) {
            assert_eq!(read, Vec::<String>::new());
            assert!(
                matches!(&fates[..], [Fate::Unexpected(why)] if why.contains("200 tags")),
                "{} parts",
                fates.len()
            );
        }
    }
}

#[test]
fn a_list_of_very_many_pages_is_read() {
    let last = 50_000;
    let link = |offset: i32| format!("https://api.example.test/?offset={offset}&limit=1");
    let pages: Vec<Value> = (0..=last)
        .map(|i| {
            let mut paging = json!({});
            if i > 0 {
                paging["previous"] = link(i - 1).into();
            }
            if i < last {
                paging["next"] = link(i + 1).into();
            }
            json!({"data": [], "paging": paging})
        })
        .collect();
    assert!(mal_json(&pages.into()).unwrap().rows.is_empty());
}
