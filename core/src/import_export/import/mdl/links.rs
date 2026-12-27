//! The MyDramaList ids in a copied page's links.
//!
//! A title links to `https://mydramalist.com/<id>-<name>`. Only its text ties
//! a link to a row, so an id is used when every link of that text has it. Two
//! titles of one name have no ids: which link is whose could only be told from
//! their order. Nor has any row when the browser gave no HTML.

use std::collections::HashMap;

use html5gum::{Token, Tokenizer};

use super::cells::clean;

/// The id of each of `titles`, in the order the list has them.
pub(super) fn ids(html: &str, titles: &[&str]) -> Vec<Option<String>> {
    let mut linked: HashMap<String, Vec<String>> = HashMap::new();
    for (text, id) in links(html) {
        linked.entry(text).or_default().push(id);
    }
    let mut listed: HashMap<&str, usize> = HashMap::new();
    for title in titles {
        *listed.entry(title).or_default() += 1;
    }
    titles
        .iter()
        .map(|title| {
            let ids = linked.get(*title)?;
            let id = ids.first()?;
            // Were there not as many links to each row, a row could be
            // without its own.
            let each = ids.len() % listed.get(title)? == 0;
            (each && ids.iter().all(|other| other == id)).then(|| id.clone())
        })
        .collect()
}

/// Each link to a title, as its text and the title's id.
fn links(html: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut open: Option<(String, String)> = None;
    for Ok(token) in Tokenizer::new(html) {
        match token {
            Token::StartTag(tag) if *tag.name == *b"a" => {
                open = tag
                    .attributes
                    .get(&b"href"[..])
                    .and_then(|href| title_id(&String::from_utf8_lossy(href)))
                    .map(|id| (String::new(), id));
            }
            Token::String(text) => {
                if let Some((said, _)) = &mut open {
                    said.push_str(&String::from_utf8_lossy(&text));
                }
            }
            Token::EndTag(tag) if *tag.name == *b"a" => {
                found.extend(open.take().map(|(text, id)| (clean(&text), id)));
            }
            _ => {}
        }
    }
    found.retain(|(text, _)| !text.is_empty());
    found
}

/// The id in a title's address: `/12345-a-title` on mydramalist.com.
fn title_id(href: &str) -> Option<String> {
    let path = match href.split_once("://") {
        Some((_, rest)) => {
            let (host, path) = rest.split_once('/')?;
            let host = host.strip_prefix("www.").unwrap_or(host);
            if host != "mydramalist.com" {
                return None;
            }
            path
        }
        None => href.strip_prefix('/')?,
    };
    let page = path.split(['/', '?', '#']).next()?;
    let (id, _) = page.split_once('-')?;
    (!id.is_empty() && id.len() <= 18 && id.bytes().all(|b| b.is_ascii_digit()))
        .then(|| id.to_owned())
}
