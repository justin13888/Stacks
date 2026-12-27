//! JSON as a parser walks it: values keep the text the file writes them in,
//! and an object keeps every field it has, in order, repeated ones included
//! (a map would drop all but one of them unseen).

use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;

use crate::import_export::error::ImportExportError;
use crate::import_export::import::fields::{Field, MAX_TAGS, Value, tag_name, too_many_tags};
use crate::import_export::import::report::{Fate, Ledger, Read};

/// One JSON value, as its text.
#[derive(Debug, Clone, Copy)]
pub struct Json<'a>(&'a str);

/// The whole of a JSON file, or `Err` naming `format` when it is not JSON.
pub fn document<'a>(data: &'a [u8], format: &str) -> Result<Json<'a>, ImportExportError> {
    let refuse = |e: String| ImportExportError::ParseError(format!("{format}: not JSON ({e})"));
    let text = std::str::from_utf8(data).map_err(|e| refuse(e.to_string()))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let raw: &RawValue = serde_json::from_str(text).map_err(|e| refuse(e.to_string()))?;
    Ok(Json(raw.get()))
}

struct Members<'a>(Vec<(String, &'a RawValue)>);

impl<'de: 'a, 'a> Deserialize<'de> for Members<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Each;
        impl<'de> Visitor<'de> for Each {
            type Value = Members<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut members = Vec::new();
                while let Some(member) = map.next_entry()? {
                    members.push(member);
                }
                Ok(Members(members))
            }
        }
        deserializer.deserialize_map(Each)
    }
}

/// Where a member of the object at `path` is, in JSONPath.
pub fn member(path: &str, name: &str) -> String {
    let plain = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
    if plain {
        format!("{path}.{name}")
    } else {
        format!("{path}[{}]", serde_json::Value::from(name))
    }
}

impl<'a> Json<'a> {
    /// The members of an object found at `path`; `None` for anything else.
    pub fn members(self, path: &str) -> Option<Vec<Field<Json<'a>>>> {
        let Members(members) = serde_json::from_str(self.0).ok()?;
        Some(
            members
                .into_iter()
                .map(|(name, value)| Field {
                    path: member(path, &name),
                    name,
                    value: Json(value.get()),
                })
                .collect(),
        )
    }

    /// The elements of an array found at `path`; `None` for anything else.
    pub fn elements(self, path: &str) -> Option<Vec<Field<Json<'a>>>> {
        let elements: Vec<&'a RawValue> = serde_json::from_str(self.0).ok()?;
        Some(
            elements
                .into_iter()
                .enumerate()
                .map(|(i, value)| Field {
                    name: i.to_string(),
                    path: format!("{path}[{i}]"),
                    value: Json(value.get()),
                })
                .collect(),
        )
    }

    /// Whether this is an object with a member of that name.
    pub fn has(self, name: &str) -> bool {
        self.members("")
            .is_some_and(|m| m.iter().any(|f| f.name == name))
    }

    fn is_null(self) -> bool {
        self.0 == "null"
    }
}

/// The members of a field that holds an object, for its caller to record.
/// One that holds none (`{}`, `null`) is recorded as saying nothing, and
/// anything else as unexpected.
pub fn nested<'a>(
    ledger: &mut Ledger,
    row: Option<usize>,
    field: &Field<Json<'a>>,
) -> Vec<Field<Json<'a>>> {
    contents(
        ledger,
        row,
        field,
        field.value.members(&field.path),
        "object",
    )
}

/// The elements of a field that holds an array, as [`nested`] does.
pub fn listed<'a>(
    ledger: &mut Ledger,
    row: Option<usize>,
    field: &Field<Json<'a>>,
) -> Vec<Field<Json<'a>>> {
    contents(
        ledger,
        row,
        field,
        field.value.elements(&field.path),
        "array",
    )
}

fn contents<'a>(
    ledger: &mut Ledger,
    row: Option<usize>,
    field: &Field<Json<'a>>,
    found: Option<Vec<Field<Json<'a>>>>,
    expected: &str,
) -> Vec<Field<Json<'a>>> {
    let fate = match &found {
        Some(contents) if !contents.is_empty() => return found.unwrap_or_default(),
        Some(_) => Fate::Mapped,
        None if field.value.is_null() => Fate::Mapped,
        None => Fate::Unexpected(format!("not an {expected}")),
    };
    ledger.record(row, &field.path, field.value.raw(), fate);
    Vec::new()
}

impl Value for Json<'_> {
    fn raw(&self) -> String {
        self.0.to_owned()
    }

    fn is_blank(&self) -> bool {
        self.is_null()
            || matches!(self.text(), Ok(None))
            || self.elements("").is_some_and(|e| e.is_empty())
            || self.members("").is_some_and(|m| m.is_empty())
    }

    fn text(&self) -> Read<String> {
        if self.is_null() {
            return Ok(None);
        }
        let text: String = serde_json::from_str(self.0).map_err(|_| "not a string".to_owned())?;
        if text.contains('\0') {
            return Err("holds a NUL character".into());
        }
        Ok(Some(text.trim().to_owned()).filter(|t| !t.is_empty()))
    }

    fn number(&self) -> Read<f64> {
        if self.is_null() {
            return Ok(None);
        }
        serde_json::from_str(self.0)
            .map(Some)
            .map_err(|_| "not a number".to_owned())
    }

    fn flag(&self) -> Read<bool> {
        match self.0 {
            "null" => Ok(None),
            "true" => Ok(Some(true)),
            "false" => Ok(Some(false)),
            _ => Err("not true or false".into()),
        }
    }

    fn tags(&self, ledger: &mut Ledger, row: Option<usize>, path: &str) -> Vec<String> {
        if self.elements(path).is_some_and(|e| e.len() > MAX_TAGS) {
            ledger.unexpected(row, path, self.raw(), too_many_tags());
            return Vec::new();
        }
        let list = Field {
            name: String::new(),
            path: path.to_owned(),
            value: *self,
        };
        listed(ledger, row, &list)
            .into_iter()
            .filter_map(|tag| {
                let name = tag_name(tag.value.text());
                super::fields::take(ledger, row, &tag, name)
            })
            .collect()
    }
}
