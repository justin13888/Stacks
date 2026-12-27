//! The cells of a copied page, wherever a browser put their line breaks.

/// One cell of a table, or one line of text outside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Cell {
    /// Its line in the file, from 1.
    pub line: usize,
    /// Its place on a line of several, from 1.
    place: Option<usize>,
    /// Without the space around it, and any run of space in it one space.
    pub text: String,
}

impl Cell {
    /// Where it is, as a finding gives it.
    pub fn path(&self) -> String {
        match self.place {
            None => format!("line {}", self.line),
            Some(place) => format!("line {}, cell {place}", self.line),
        }
    }
}

/// A copied page, as its lines and the cells in them.
pub(super) struct Page {
    lines: Vec<String>,
    pub cells: Vec<Cell>,
}

impl Page {
    /// Blank lines are no cells. A tab ends a cell, so a line has as many as
    /// it has tabs, blank ones between two tabs included; one indent before
    /// the first is not a cell, and neither is space after the last.
    pub fn new(text: &str) -> Self {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
        let mut cells = Vec::new();
        for (at, line) in lines.iter().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let mut own: Vec<String> = line.trim_end().split('\t').map(clean).collect();
            if own[0].is_empty() {
                own.remove(0);
            }
            let several = own.len() > 1;
            cells.extend(own.into_iter().enumerate().map(|(place, text)| Cell {
                line: at + 1,
                place: several.then_some(place + 1),
                text,
            }));
        }
        Self { lines, cells }
    }

    /// The lines the cells are on, from the first to the last.
    pub fn lines(&self, cells: &[Cell]) -> String {
        match (cells.first(), cells.last()) {
            (Some(first), Some(last)) => self.lines[first.line - 1..last.line].join("\n"),
            _ => String::new(),
        }
    }
}

/// Text without the space around it, and with each run of space in it one.
pub(super) fn clean(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
