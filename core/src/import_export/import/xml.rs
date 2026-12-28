//! XML as a parser walks it: a small tree of the elements, each with the
//! markup it was written as. Comments and the declaration hold no data and
//! are left out; everything else is in the tree.

use quick_xml::Reader;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesStart, Event};

use crate::import_export::error::ImportExportError;
use crate::import_export::import::fields::{Field, MAX_TAGS, Value, tag_name, too_many_tags};
use crate::import_export::import::report::{Fate, Ledger, Read};

/// How deep elements may nest. An export nests three deep.
const MAX_DEPTH: usize = 32;

/// One element.
#[derive(Debug, Clone)]
pub struct Element<'a> {
    pub name: String,
    /// Its attributes as written, trimmed.
    pub attributes: String,
    pub children: Vec<Element<'a>>,
    /// Its own text and CDATA, without its children's.
    pub text: String,
    /// Its whole markup.
    pub source: &'a str,
    start: usize,
}

fn refuse(e: impl std::fmt::Display) -> ImportExportError {
    ImportExportError::ParseError(format!("MAL XML: {e}"))
}

/// Refuse what the reader refused. Its errors name only the kind of failure;
/// what was wrong is in their sources.
fn malformed(e: quick_xml::Error) -> ImportExportError {
    let causes = std::iter::successors(Some(&e as &dyn std::error::Error), |e| e.source());
    refuse(
        causes
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(": "),
    )
}

/// The root element of an XML file.
pub fn document(data: &[u8]) -> Result<Element<'_>, ImportExportError> {
    let xml = std::str::from_utf8(data).map_err(refuse)?;
    let xml = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    if xml.contains('\0') {
        return Err(refuse("the file holds a NUL character, which XML forbids"));
    }
    let mut reader = Reader::from_str(xml);
    let mut open: Vec<Element<'_>> = Vec::new();
    let mut root = None;
    loop {
        let start = position(&reader);
        let event = reader.read_event().map_err(malformed)?;
        let end = position(&reader);
        match event {
            Event::Start(tag) => {
                if open.len() >= MAX_DEPTH {
                    return Err(refuse("its elements nest too deep"));
                }
                open.push(element(&tag, start));
            }
            Event::Empty(tag) => {
                close(&mut open, &mut root, element(&tag, start), &xml[start..end])?
            }
            Event::End(_) => {
                // The reader has checked that it closes the open element.
                let Some(done) = open.pop() else {
                    return Err(refuse("a closing tag closes nothing"));
                };
                let source = &xml[done.start..end];
                close(&mut open, &mut root, done, source)?;
            }
            Event::Text(text) => say(&mut open, &text.xml10_content())?,
            Event::CData(text) => say(&mut open, &text.xml10_content())?,
            Event::GeneralRef(entity) => {
                let name = entity.xml10_content();
                match entity.resolve_char_ref().map_err(malformed)? {
                    Some(c) => say(&mut open, c.encode_utf8(&mut [0; 4]))?,
                    None => say(
                        &mut open,
                        resolve_predefined_entity(&name)
                            .ok_or_else(|| refuse(format!("unknown entity &{name};")))?,
                    )?,
                }
            }
            Event::PI(_) | Event::DocType(_) => {
                return Err(refuse(format!(
                    "{} is not part of a MyAnimeList export",
                    &xml[start..end]
                )));
            }
            Event::Comment(_) | Event::Decl(_) => {}
            Event::Eof => break,
        }
    }
    if let Some(unclosed) = open.last() {
        return Err(refuse(format!("<{}> is never closed", unclosed.name)));
    }
    root.ok_or_else(|| refuse("the file has no elements"))
}

fn position(reader: &Reader<&[u8]>) -> usize {
    usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX)
}

fn element<'a>(tag: &BytesStart<'_>, start: usize) -> Element<'a> {
    Element {
        name: tag.name().into_inner().to_owned(),
        attributes: tag.attributes_raw().trim().to_owned(),
        children: Vec::new(),
        text: String::new(),
        source: "",
        start,
    }
}

/// Put a finished element in the one around it, or make it the root.
fn close<'a>(
    open: &mut [Element<'a>],
    root: &mut Option<Element<'a>>,
    mut done: Element<'a>,
    source: &'a str,
) -> Result<(), ImportExportError> {
    done.source = source;
    match open.last_mut() {
        Some(parent) => parent.children.push(done),
        None if root.is_none() => *root = Some(done),
        None => return Err(refuse("the file has more than one root element")),
    }
    Ok(())
}

fn say(open: &mut [Element<'_>], text: &str) -> Result<(), ImportExportError> {
    match open.last_mut() {
        Some(element) => element.text.push_str(text),
        None if text.trim().is_empty() => {}
        None => return Err(refuse("there is text outside the root element")),
    }
    Ok(())
}

impl<'a> Element<'a> {
    /// The elements inside this one, which is at `path`. Its attributes and
    /// its own text, which no element Stacks looks inside has, are recorded
    /// as unexpected. So are the attributes of the plain elements inside it,
    /// but for those named in `walked`: the caller looks inside them in turn.
    /// An element repeated beside others is told from the first by its
    /// number.
    pub fn fields(
        self,
        ledger: &mut Ledger,
        row: Option<usize>,
        path: &str,
        walked: &[&str],
    ) -> Vec<Field<Element<'a>>> {
        self.record_attributes(ledger, row, path);
        let text = self.text.trim();
        if !text.is_empty() {
            ledger.unexpected(
                row,
                &format!("{path}/text()"),
                text.to_owned(),
                "text where only elements belong",
            );
        }
        let mut seen = std::collections::HashMap::<String, usize>::new();
        self.children
            .into_iter()
            .map(|child| {
                let nth = seen.entry(child.name.clone()).or_default();
                *nth += 1;
                // Rows are always numbered; other elements only when repeated.
                let path = if *nth > 1 || child.name == "anime" {
                    format!("{path}/{}[{nth}]", child.name)
                } else {
                    format!("{path}/{}", child.name)
                };
                // One holding elements is kept whole, with its markup.
                if child.children.is_empty() && !walked.contains(&child.name.as_str()) {
                    child.record_attributes(ledger, row, &path);
                }
                Field {
                    name: child.name.clone(),
                    path,
                    value: child,
                }
            })
            .collect()
    }

    /// Record the attributes of an element, which an export never has.
    pub fn record_attributes(&self, ledger: &mut Ledger, row: Option<usize>, path: &str) {
        if !self.attributes.is_empty() {
            ledger.unexpected(
                row,
                &format!("{path}/@*"),
                self.attributes.clone(),
                "Stacks does not know these attributes",
            );
        }
    }
}

impl Value for Element<'_> {
    fn raw(&self) -> String {
        if self.children.is_empty() {
            self.text.trim().to_owned()
        } else {
            self.source.to_owned()
        }
    }

    fn is_blank(&self) -> bool {
        self.children.is_empty() && self.text.trim().is_empty()
    }

    fn text(&self) -> Read<String> {
        if !self.children.is_empty() {
            return Err("holds elements where a value belongs".into());
        }
        Ok(Some(self.text.trim().to_owned()).filter(|t| !t.is_empty()))
    }

    fn number(&self) -> Read<f64> {
        let Some(text) = self.text()? else {
            return Ok(None);
        };
        // `f64` also reads `inf`, `NaN` and exponents, which no export has.
        Some(&text)
            .filter(|t| {
                t.chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, '-' | '.'))
            })
            .and_then(|t| t.parse().ok())
            .map(Some)
            .ok_or_else(|| "not a number".into())
    }

    fn flag(&self) -> Read<bool> {
        match self.text()?.as_deref() {
            None => Ok(None),
            Some("1" | "true" | "yes") => Ok(Some(true)),
            Some("0" | "false" | "no") => Ok(Some(false)),
            Some(_) => Err("not 1 or 0".into()),
        }
    }

    /// MyAnimeList writes an entry's tags as one comma-separated line, which
    /// is one part of the file. When a name in it cannot be kept, each name is
    /// a part of its own, so that only that one is unexpected.
    fn tags(&self, ledger: &mut Ledger, row: Option<usize>, path: &str) -> Vec<String> {
        let line = match self.text() {
            Ok(line) => line.unwrap_or_default(),
            Err(why) => {
                ledger.unexpected(row, path, self.raw(), why);
                return Vec::new();
            }
        };
        // Each name, and its number among the pieces between the commas.
        let names: Vec<(usize, &str)> = (1..)
            .zip(line.split(',').map(str::trim))
            .filter(|(_, name)| !name.is_empty())
            .take(MAX_TAGS + 1)
            .collect();
        if names.len() > MAX_TAGS {
            ledger.unexpected(row, path, self.raw(), too_many_tags());
            return Vec::new();
        }
        let read: Vec<(usize, &str, Read<String>)> = names
            .into_iter()
            .map(|(nth, name)| (nth, name, tag_name(Ok(Some(name.to_owned())))))
            .collect();
        if read.iter().all(|(_, _, name)| name.is_ok()) {
            ledger.record(row, path, self.raw(), Fate::Mapped);
        } else {
            for (nth, raw, name) in &read {
                let fate = match name {
                    Ok(_) => Fate::Mapped,
                    Err(why) => Fate::Unexpected(why.clone()),
                };
                let path = format!("{path}/tokenize(., ',')[{nth}]");
                ledger.record(row, &path, (*raw).to_owned(), fate);
            }
        }
        read.into_iter()
            .filter_map(|(_, _, name)| name.ok().flatten())
            .collect()
    }
}
