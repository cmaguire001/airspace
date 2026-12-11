use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, de};
use toml::value::{Date, Datetime};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, value};

use crate::{DeclError, Source};

pub const SERIAL_FILE: &str = "airspace.serial.toml";

const EMPTY_FILE: &str = "version = 1\n";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SerialEntry {
    pub step: String,
    pub unit: String,
    pub reason: String,
    pub evidence: Option<String>,
    pub since: Date,
    pub note: Option<String>,
}

/// `airspace.serial.toml`, edited in place so every comment and untouched entry keeps its bytes.
#[derive(Clone, Debug)]
pub struct SerialFile {
    path: PathBuf,
    document: DocumentMut,
    entries: Vec<SerialEntry>,
}

impl SerialFile {
    /// Reads the file at `repo_root`; a missing file loads as an empty lane.
    pub fn load(repo_root: &Path) -> Result<Self, DeclError> {
        let path = repo_root.join(SERIAL_FILE);
        match fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text, &path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::parse(EMPTY_FILE, &path),
            Err(error) => Err(io_error(&path, &error)),
        }
    }

    pub fn parse(text: &str, path: &Path) -> Result<Self, DeclError> {
        let source = Source { file: path, text };
        let raw: RawSerial = toml::from_str(text).map_err(|error| source.toml_error(&error))?;
        if raw.version.get_ref() != &1 {
            return Err(source.error(
                Some(raw.version.span()),
                "version",
                format!("unsupported version {}; expected 1", raw.version.get_ref()),
            ));
        }
        let document: DocumentMut = text.parse().map_err(|error| source.edit_error(&error))?;
        let entries = raw
            .serial
            .into_iter()
            .map(|entry| SerialEntry {
                step: entry.step,
                unit: entry.unit,
                reason: entry.reason,
                evidence: entry.evidence,
                since: entry.since.0,
                note: entry.note,
            })
            .collect();
        Ok(Self {
            path: path.to_path_buf(),
            document,
            entries,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn entries(&self) -> &[SerialEntry] {
        &self.entries
    }

    pub fn contains(&self, step: &str, unit: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.step == step && entry.unit == unit)
    }

    /// Appends each proposal whose step and unit are not already in the lane, after every
    /// existing entry; returns how many were added.
    pub fn append(&mut self, proposals: &[SerialEntry]) -> Result<usize, DeclError> {
        let mut added = 0;
        for proposal in proposals {
            if self.contains(&proposal.step, &proposal.unit) {
                continue;
            }
            let tables = self.tables_mut()?;
            tables.push(entry_table(proposal));
            self.entries.push(proposal.clone());
            added += 1;
        }
        Ok(added)
    }

    /// Removes every entry for `step` and `unit`; returns whether one was present.
    pub fn remove(&mut self, step: &str, unit: &str) -> bool {
        let matches = |table: &Table| {
            table.get("step").and_then(Item::as_str) == Some(step)
                && table.get("unit").and_then(Item::as_str) == Some(unit)
        };
        let Some(tables) = self
            .document
            .get_mut("serial")
            .and_then(Item::as_array_of_tables_mut)
        else {
            return false;
        };
        let before = tables.len();
        tables.retain(|table| !matches(table));
        let removed = tables.len() != before;
        self.entries
            .retain(|entry| !(entry.step == step && entry.unit == unit));
        removed
    }

    /// Replaces the evidence of the entry for `step` and `unit`; returns whether it was present.
    pub fn set_evidence(&mut self, step: &str, unit: &str, evidence: &str) -> bool {
        let Some(tables) = self
            .document
            .get_mut("serial")
            .and_then(Item::as_array_of_tables_mut)
        else {
            return false;
        };
        let mut found = false;
        for table in tables.iter_mut() {
            if table.get("step").and_then(Item::as_str) == Some(step)
                && table.get("unit").and_then(Item::as_str) == Some(unit)
            {
                match table.get_mut("evidence").and_then(Item::as_value_mut) {
                    Some(existing) => {
                        let decor = existing.decor().clone();
                        *existing = evidence.into();
                        *existing.decor_mut() = decor;
                    }
                    None => {
                        table.insert("evidence", value(evidence));
                    }
                }
                found = true;
            }
        }
        for entry in &mut self.entries {
            if entry.step == step && entry.unit == unit {
                entry.evidence = Some(evidence.to_owned());
            }
        }
        found
    }

    pub fn text(&self) -> String {
        self.document.to_string()
    }

    /// Writes the file through a temporary sibling and a rename, so a reader never sees half.
    pub fn save(&self) -> Result<(), DeclError> {
        let directory = self.path.parent().unwrap_or(Path::new("."));
        let temporary = directory.join(format!(".{SERIAL_FILE}.{}.tmp", std::process::id()));
        let write = || -> io::Result<()> {
            let mut file = fs::File::create(&temporary)?;
            file.write_all(self.text().as_bytes())?;
            file.sync_all()?;
            fs::rename(&temporary, &self.path)
        };
        write().map_err(|error| {
            let _ = fs::remove_file(&temporary);
            io_error(&self.path, &error)
        })
    }

    fn tables_mut(&mut self) -> Result<&mut ArrayOfTables, DeclError> {
        let item = self
            .document
            .entry("serial")
            .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()));
        item.as_array_of_tables_mut().ok_or_else(|| DeclError {
            file: self.path.clone(),
            line: None,
            key: "serial".into(),
            message: "serial entries must be written as [[serial]] tables to be edited".into(),
        })
    }
}

fn entry_table(entry: &SerialEntry) -> Table {
    let mut table = Table::new();
    table.insert("step", value(&entry.step));
    table.insert("unit", value(&entry.unit));
    table.insert("reason", value(&entry.reason));
    if let Some(evidence) = &entry.evidence {
        table.insert("evidence", value(evidence));
    }
    table.insert(
        "since",
        value(Datetime {
            date: Some(entry.since),
            time: None,
            offset: None,
        }),
    );
    if let Some(note) = &entry.note {
        table.insert("note", value(note));
    }
    table.decor_mut().set_prefix("\n");
    table
}

fn io_error(path: &Path, error: &io::Error) -> DeclError {
    DeclError {
        file: path.to_path_buf(),
        line: None,
        key: String::new(),
        message: error.to_string(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSerial {
    version: toml::Spanned<u32>,
    #[serde(default)]
    serial: Vec<RawEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    step: String,
    unit: String,
    reason: String,
    evidence: Option<String>,
    since: LocalDate,
    note: Option<String>,
}

struct LocalDate(Date);

impl<'de> Deserialize<'de> for LocalDate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match Datetime::deserialize(deserializer)? {
            Datetime {
                date: Some(date),
                time: None,
                offset: None,
            } => Ok(Self(date)),
            other => Err(de::Error::custom(format!(
                "since must be a TOML local date such as 2026-12-10, not {other}"
            ))),
        }
    }
}
