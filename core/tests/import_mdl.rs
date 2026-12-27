//! Reading a pasted MyDramaList list: every case a real copy showed, what is
//! refused, and that no cell between the header and the footer goes
//! unaccounted for. The lists here are invented.

use proptest::prelude::*;
use stacks_core::import_export::ImportEntry;
use stacks_core::import_export::import::mdl::parse_mdl_paste;
use stacks_core::import_export::import::report::{Fate, FindingGroup, Parsed};
use stacks_core::import_export::models::UnmappedList;
use stacks_core::media::MediaKind;

const HEADER: &str = "# \tTitle \tStatus \tCountry \tYear \tType \tScore \tProgress \tNotes";
const FOOTER: &str = "MyDramaList\n© Copyright 2026. All rights reserved.\nApp Store\n    FAQ\n";

/// A page holding `table`, with what a copy has around it.
fn page(table: &str) -> String {
    format!("    Home\n\nWelcome to somebody's Drama List\nCompleted\n{HEADER}\n{table}\n{FOOTER}")
}

/// A row as a browser copies it.
fn row(number: usize, title: &str, facts: &str, score: &str, rest: &str) -> String {
    let facts = facts.replace(" | ", " \t");
    format!("{number}\n{title}\n\t{facts}\n{score}\n\n{rest}\n\n\n")
}

const SEOUL: &str = "Completed | South Korea | 2021 | Drama";

fn parse(text: &str) -> Parsed {
    parse_mdl_paste(text.as_bytes()).unwrap()
}

fn entries(table: &str) -> Vec<ImportEntry> {
    parse(&page(table)).entries()
}

fn refusal(text: &str) -> String {
    parse_mdl_paste(text.as_bytes()).unwrap_err().to_string()
}

/// What of a page is unexpected: each part's value, and its row.
fn unexpected(parsed: &Parsed) -> Vec<(String, Option<i32>)> {
    let findings = parsed.findings().into_iter();
    findings
        .filter(|f| f.group == FindingGroup::Unexpected)
        .map(|f| (f.value, f.row))
        .collect()
}

#[test]
fn every_column_is_read() {
    let table = row(1, "Paper Lanterns", SEOUL, "9.5", "16/16")
        + &row(2, "Ferry", "Watching | Japan | 2024 | Movie", "0.0", "0/1")
        + &row(
            3,
            "Slow Tide",
            "On Hold | Taiwan | 2019 | TV Show",
            "10",
            "3/?",
        )
        + &row(
            4,
            "Nine",
            "Dropped | Hong Kong | 2001 | Special",
            "8",
            "2/40",
        )
        + &row(
            5,
            "Kite",
            "Plan to Watch | Thailand | TBA | Drama",
            "0.0",
            "0/12",
        )
        + &row(
            6,
            "Reef",
            "Plan to Watch | China | 0000 | Drama",
            "0.0",
            "0/12",
        );
    let parsed = parse(&page(&table));
    assert_eq!(unexpected(&parsed), []);
    let rows = parsed.entries();
    let read: Vec<_> = rows
        .iter()
        .map(|e| {
            let country = e.country.as_deref().unwrap_or_default();
            (
                e.status.as_deref().unwrap_or_default(),
                country,
                e.year,
                e.kind,
            )
        })
        .collect();
    let (show, movie) = (Some(MediaKind::Show), Some(MediaKind::Movie));
    assert_eq!(
        read,
        [
            ("completed", "KR", Some(2021), show),
            ("watching", "JP", Some(2024), movie),
            ("paused", "TW", Some(2019), show),
            ("dropped", "HK", Some(2001), None),
            ("planning", "TH", None, show),
            ("planning", "CN", None, show),
        ]
    );
    let progress: Vec<_> = rows
        .iter()
        .map(|e| (e.score, e.progress, e.total_episodes))
        .collect();
    assert_eq!(
        progress,
        [
            (Some(95), Some(16), Some(16)),
            (None, Some(0), Some(1)),
            // A score without a tenth, and a total nobody knows.
            (Some(100), Some(3), None),
            (Some(80), Some(2), Some(40)),
            (None, Some(0), Some(12)),
            (None, Some(0), Some(12)),
        ]
    );
    assert_eq!(rows[0].title.as_deref(), Some("Paper Lanterns"));
    assert_eq!(rows[0].source, "mdl");
    assert_eq!(rows[4].numbers, [5]);
    assert!(
        parsed.rows[0]
            .original
            .starts_with("1\nPaper Lanterns\n\tCompleted")
    );
}

#[test]
fn lists_that_are_no_status_are_kept_as_what_they_are() {
    let rows = entries(
        &(row(1, "Kite", "Undecided | Japan | 2020 | Drama", "0.0", "0/12")
            + &row(
                2,
                "Ferry",
                "Not Interested | China | 2020 | Drama",
                "0.0",
                "0/24",
            )),
    );
    assert_eq!(rows[0].list, Some(UnmappedList::Undecided));
    assert_eq!(rows[1].list, Some(UnmappedList::NotInterested));
    for row in &rows {
        assert_eq!(row.status, None);
        assert_eq!(row.refusal(), None);
    }
}

#[test]
fn notes_and_leftover_buttons_have_their_place() {
    let rows = entries(
        &(row(1, "Kite", SEOUL, "8.0", "16/16\n\nBest ending, 10/10 again")
            + &row(2, "Ferry", SEOUL, "8.5", "−\n0/1\n+")
            + &row(3, "Tide", SEOUL, "8.5", "−\n0/1\n+\n\n3")
            + &row(4, "Reef", SEOUL, "8.5", "1/1\n\n+")),
    );
    assert_eq!(rows[0].notes.as_deref(), Some("Best ending, 10/10 again"));
    assert_eq!(
        (rows[1].progress, rows[1].notes.as_deref()),
        (Some(0), None)
    );
    // A note that is a number is not the next row's.
    assert_eq!(rows[2].notes.as_deref(), Some("3"));
    // Without its other half, that is no button.
    assert_eq!(rows[3].notes.as_deref(), Some("+"));
}

#[test]
fn titles_may_be_numbers_or_end_in_punctuation() {
    let titles = [
        "1987",
        "2",
        "Who Are You?",
        "Wait,",
        "Yes!",
        "24/7",
        "Completed",
        "8",
    ];
    let table: String = (1..)
        .zip(titles)
        .map(|(n, title)| row(n, title, SEOUL, "10", "16/16"))
        .collect();
    let parsed = parse(&page(&table));
    let read: Vec<_> = parsed
        .entries()
        .into_iter()
        .filter_map(|e| e.title)
        .collect();
    assert_eq!(read, titles);
    assert_eq!(unexpected(&parsed), []);
}

#[test]
fn a_row_listed_twice_is_one_and_one_that_differs_is_not() {
    let table = row(1, "Kite", SEOUL, "8.0", "16/16")
        + &row(2, "Ferry", SEOUL, "8.0", "16/16")
        + &row(3, "Kite", SEOUL, "8.0", "16/16")
        + &row(
            4,
            "Kite",
            "Completed | Japan | 2009 | Drama",
            "8.0",
            "16/16",
        )
        + &row(5, "Kite", SEOUL, "8.0", "16/16\n\nagain");
    let parsed = parse(&page(&table));
    let numbers: Vec<_> = parsed.entries().into_iter().map(|e| e.numbers).collect();
    assert_eq!(numbers, [vec![1, 3], vec![2], vec![4], vec![5]]);
    // Both are in the row's own words.
    let original = &parsed.rows[0].original;
    assert!(original.starts_with("1\nKite") && original.contains("\n3\nKite"));
}

/// The same list whatever a browser or a platform does with its spacing.
#[test]
fn spacing_changes_nothing() {
    let table = row(1, "Paper  Lanterns", SEOUL, "9.5", "16/16\n\nnotes of mine")
        + &row(
            2,
            "Ferry",
            "Undecided | Japan | 2020 | Drama",
            "0.0",
            "−\n0/12\n+",
        );
    let text = page(&table);
    let want = parse(&text).entries();
    assert_eq!(want.len(), 2);
    let one_line_a_row = page(
        "1\tPaper Lanterns\tCompleted\tSouth Korea\t2021\tDrama\t9.5\t16/16\tnotes of mine\n\
         2\tFerry\tUndecided\tJapan\t2020\tDrama\t0.0\t0/12\t",
    );
    for variant in [
        text.replace('\n', "\r\n"),
        text.replace('\n', "\r"),
        text.replace("\n\n", "\n"),
        text.replace('\n', "\n\n"),
        text.replace(" \t", "\t"),
        text.replace('\t', "\u{a0}\t  "),
        text.replace('\n', " \n"),
        format!("\u{feff}{text}"),
        one_line_a_row,
    ] {
        assert_eq!(parse(&variant).entries(), want, "{variant:?}");
        assert_eq!(unexpected(&parse(&variant)), []);
    }
}

#[test]
fn what_does_not_fit_is_quoted() {
    let table = format!(
        "Sorted by you\n{}{}{}{}",
        row(
            1,
            "Kite",
            "Rewatching | Japan | 20x1 | Drama",
            "8.0",
            "16/16"
        ),
        row(
            2,
            "Ferry",
            "Completed | Atlantis | 2020 | Drama",
            "11",
            "twelve"
        ),
        row(
            3,
            "Tide",
            "Completed | Japan | 2020 | Play",
            "7.0",
            "13/12\n\nmine\nAd"
        ),
        row(4, "Reef", SEOUL, "7.25", "20000/?"),
    );
    let parsed = parse(&page(&table));
    let quoted = unexpected(&parsed);
    let quoted: Vec<_> = quoted.iter().map(|(v, r)| (v.as_str(), *r)).collect();
    assert_eq!(
        quoted,
        [
            ("Sorted by you", None),
            ("Rewatching", Some(1)),
            ("20x1", Some(1)),
            ("Atlantis", Some(2)),
            ("11", Some(2)),
            ("twelve", Some(2)),
            ("", Some(2)),
            ("", Some(2)),
            ("Play", Some(3)),
            ("13/12", Some(3)),
            ("Ad", Some(3)),
            ("7.25", Some(4)),
            ("20000/?", Some(4)),
            ("", Some(4)),
        ]
    );
    let rows = parsed.entries();
    // No status is made up for a row, so it cannot be adopted.
    assert!(
        rows[0]
            .refusal()
            .is_some_and(|why| why.contains("Rewatching"))
    );
    assert_eq!(rows[1].refusal(), None);
    assert_eq!((rows[2].progress, rows[2].total_episodes), (None, None));
    assert_eq!(rows[2].notes.as_deref(), Some("mine"));
}

#[test]
fn a_copy_that_is_not_whole_is_refused() {
    let two = row(1, "Kite", SEOUL, "8.0", "16/16") + &row(2, "Ferry", SEOUL, "8.0", "16/16");
    let whole = page(&two);
    for (text, why) in [
        (whole.replace(HEADER, ""), "header"),
        (whole.replace("\tNotes", ""), "header"),
        (whole.replace(FOOTER, ""), "footer"),
        (whole[..whole.find("Ferry").unwrap()].to_owned(), "footer"),
        (page(""), "no titles"),
        (page(&two.replace("2\nFerry", "4\nFerry")), "row 4 (line"),
        (page(&two.replace("1\nKite", "2\nKite")), "row 2 (line"),
        (page(&(two.clone() + &two)), "row 1 (line"),
        (String::new(), "header"),
        ("{\"text\": 1}".into(), "not a copied page"),
        ("{\"text\": \"\", \"extra\": 1}".into(), "extra"),
    ] {
        let said = refusal(&text);
        assert!(said.contains(why), "{said}");
    }
    // It says what to do.
    assert!(refusal("").contains("select everything on the page and copy it"));
    assert!(parse_mdl_paste(&[0xff, 0xfe, 0x31, 0]).is_err());
}

/// The text is what is read; the HTML beside it only adds ids.
#[test]
fn a_clipboards_html_gives_the_titles_their_ids() {
    let table = row(1, "Kite & Co", SEOUL, "8.0", "16/16")
        + &row(2, "Ferry", SEOUL, "8.0", "16/16")
        + &row(3, "Ferry", SEOUL, "8.0", "16/16")
        + &row(4, "Tide", SEOUL, "8.0", "16/16")
        + &row(5, "Reef", SEOUL, "8.0", "16/16")
        + &row(6, "Elsewhere", SEOUL, "8.0", "16/16")
        + &row(7, "Kite & Co", SEOUL, "8.0", "16/16");
    let html = r##"<html><body><a href="/">Home</a><table><tr>
        <td><a href="https://mydramalist.com/11-kite-co"><img src="x"></a>
            <a class="title" href="https://mydramalist.com/11-kite-co"><b>Kite</b>
            &amp; Co</a></td></tr>
        <tr><td><a href="/22-ferry">Ferry</a></td></tr>
        <tr><td><a href="/33-ferry?x=1">Ferry</a></td></tr>
        <tr><td><a href="/44-tide">Tide</a> <a href="/45-tide">Tide</a></td></tr>
        <tr><td><a href="/people/5-reef">Reef</a><a href="#">Reef</a></td></tr>
        <tr><td><a href="https://example.com/66-elsewhere">Elsewhere</a></td></tr>
        <tr><td><a href="/11-kite-co">Kite &amp; Co</a></td></tr>"##;
    let clipboard = serde_json::json!({ "text": page(&table), "html": html }).to_string();
    let rows = parse(&clipboard).entries();
    let ids: Vec<_> = rows
        .iter()
        .map(|e| e.external_ids.mdl_id.as_deref())
        .collect();
    // Which of the two links is which Ferry's, only their order says: it has
    // no id, and is one row as it is without the HTML. A title listed twice
    // has one id.
    assert_eq!(ids, [Some("11"), None, None, None, None]);
    assert_eq!(rows[0].numbers, [1, 7]);
    assert_eq!(rows[1].numbers, [2, 3]);

    let without = serde_json::json!({ "text": page(&table) }).to_string();
    let numbers = |rows: &[ImportEntry]| rows.iter().map(|e| e.numbers.clone()).collect::<Vec<_>>();
    assert_eq!(numbers(&parse(&without).entries()), numbers(&rows));
}

/// The user's own copy, for checking the parser by hand: set `MDL_PASTE` to a
/// file. Says how many rows there are, and nothing of what is in them.
#[test]
#[ignore = "needs a copied list in MDL_PASTE"]
fn a_real_copy_is_read_whole() {
    let file = std::env::var("MDL_PASTE").expect("MDL_PASTE names a file");
    let parsed = parse_mdl_paste(&std::fs::read(file).unwrap()).unwrap();
    let listed: usize = parsed.rows.iter().map(|r| r.entry.numbers.len()).sum();
    println!(
        "{listed} rows, {} titles, {} unexpected",
        parsed.rows.len(),
        unexpected(&parsed).len()
    );
    for part in &parsed.parts {
        if let Fate::Unexpected(why) = &part.fate {
            println!("{}: {why}", part.path);
        }
    }
}

// ------------------------------------------------------------------ whole

/// Text a page may hold anywhere, some of it like a row's own.
fn anything() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => "[a-z]{1,8}( [a-z]{1,5})?",
        1 => "[0-9]{1,4}",
        1 => "[0-9]{1,2}/([0-9]{1,2}|\\?)",
        1 => "[0-9]{1,2}\\.[0-9]",
        1 => Just("−".to_owned()),
        1 => Just("+".to_owned()),
        1 => Just("Completed".to_owned()),
        1 => Just("MyDramaList".to_owned()),
        1 => Just("Drama \t2020 ".to_owned()),
    ]
}

/// A row's lines, with noise after some of them.
fn noisy_row() -> impl Strategy<Value = (Vec<String>, Vec<Option<String>>)> {
    let status = prop::sample::select(vec!["Completed", "Undecided", "Dropped", "Shelved"]);
    let lines = (
        anything(),
        status,
        1950..2030_i32,
        "[0-9]{1,2}(\\.[05])?",
        0..30,
        0..30,
    )
        .prop_map(|(title, status, year, score, watched, total)| {
            vec![
                title.replace('\t', " "),
                format!("\t{status} \tJapan \t{year} \tDrama"),
                score,
                format!("{watched}/{total}"),
            ]
        });
    (
        lines,
        prop::collection::vec(prop::option::weighted(0.2, anything()), 2),
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    /// Each cell between the header and the footer is in exactly one part,
    /// which says what the page has there.
    #[test]
    fn no_line_between_the_header_and_the_footer_goes_unaccounted_for(
        rows in prop::collection::vec(noisy_row(), 1..6),
        before in prop::option::of("[a-z]{3,9}"),
    ) {
        let mut table: Vec<String> = before.into_iter().collect();
        for (n, (lines, noise)) in rows.iter().enumerate() {
            table.push((n + 1).to_string());
            table.extend(lines.iter().cloned());
            table.extend(noise.iter().flatten().cloned());
            table.push(String::new());
        }
        let text = page(&table.join("\n"));
        // What reads as a row out of its order is refused, never passed over.
        let Ok(parsed) = parse_mdl_paste(text.as_bytes()) else { return Ok(()) };
        let mut parts: Vec<(String, String)> = parsed
            .parts
            .iter()
            .filter(|p| !p.value.is_empty())
            .map(|p| (p.path.clone(), p.value.clone()))
            .collect();
        let mut cells = Vec::new();
        let first = text.lines().position(|l| l == HEADER).unwrap();
        let last = text.lines().position(|l| l.starts_with('©')).unwrap();
        for (at, line) in text.lines().enumerate().take(last).skip(first) {
            let line = line.strip_prefix('\t').unwrap_or(line).trim_end();
            // The page's own name goes with its footer.
            if line.is_empty() || at == last - 1 {
                continue;
            }
            let several = line.contains('\t');
            for (place, cell) in line.split('\t').enumerate() {
                let path = if several {
                    format!("line {}, cell {}", at + 1, place + 1)
                } else {
                    format!("line {}", at + 1)
                };
                cells.push((path, cell.split_whitespace().collect::<Vec<_>>().join(" ")));
            }
        }
        cells.sort();
        parts.sort();
        prop_assert_eq!(parts, cells);
        let numbers: usize = parsed.rows.iter().map(|r| r.entry.numbers.len()).sum();
        prop_assert_eq!(numbers, rows.len());
        for part in &parsed.parts {
            prop_assert!(part.row.is_none_or(|r| r < parsed.rows.len()));
            prop_assert!(part.fate != Fate::NoPlace);
        }
    }
}
