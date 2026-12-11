use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::{
    PendingFile, StoreError, append_line, ensure_file_name, json_line, private_dir, private_file,
};

#[derive(Debug)]
pub struct AppendLog {
    path: PathBuf,
    previous: PathBuf,
    file: File,
    rotate_bytes: u64,
}

impl AppendLog {
    pub fn open(state_dir: &Path, name: &str, rotate_bytes: u64) -> Result<Self, StoreError> {
        ensure_file_name(name)?;
        private_dir(state_dir)?;
        let path = state_dir.join(name);
        let file = private_file()
            .read(true)
            .append(true)
            .create(true)
            .open(&path)?;
        discard_partial_line(&file)?;
        Ok(Self {
            path,
            previous: state_dir.join(format!("{name}.1")),
            file,
            rotate_bytes,
        })
    }

    pub fn append(&mut self, value: &impl Serialize) -> Result<(), StoreError> {
        let line = json_line(value)?;
        let current = self.file.metadata()?.len();
        if current > 0 && current.saturating_add(line.len() as u64) > self.rotate_bytes {
            let next = PendingFile::create(&self.path)?;
            let new_file = next.file.try_clone()?;
            fs::rename(&self.path, &self.previous)?;
            if let Err(error) = next.replace(&self.path) {
                fs::rename(&self.previous, &self.path)?;
                return Err(error.into());
            }
            self.file = new_file;
        }
        append_line(&mut self.file, &line, Write::flush)?;
        Ok(())
    }
}

fn discard_partial_line(file: &File) -> io::Result<()> {
    let len = file.metadata()?.len();
    let mut end = len;
    let mut chunk = [0; 4096];
    while end > 0 {
        let start = end.saturating_sub(chunk.len() as u64);
        let size = (end - start).try_into().expect("read fits the buffer");
        let bytes = &mut chunk[..size];
        file.read_exact_at(bytes, start)?;
        if let Some(newline) = bytes.iter().rposition(|&byte| byte == b'\n') {
            end = start + newline as u64 + 1;
            break;
        }
        end = start;
    }
    if end != len {
        file.set_len(end)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn appends_are_visible_and_rotation_keeps_one_previous_file() {
        let root = tempdir().unwrap();
        let state = root.path().join("state");
        let path = state.join("waits.jsonl");
        let archive = state.join("waits.jsonl.1");
        let mut log = AppendLog::open(&state, "waits.jsonl", 4).unwrap();
        log.append(&1).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"1\n");
        log.append(&2).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"1\n2\n");
        assert!(!archive.exists());
        log.append(&3).unwrap();
        assert_eq!(fs::read(&archive).unwrap(), b"1\n2\n");
        assert_eq!(fs::read(&path).unwrap(), b"3\n");
        log.append(&4).unwrap();
        log.append(&5).unwrap();
        assert_eq!(fs::read(&archive).unwrap(), b"3\n4\n");
        assert_eq!(fs::read(&path).unwrap(), b"5\n");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&state).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[test]
    fn reopening_discards_an_incomplete_frame_before_appending() {
        let state = tempdir().unwrap();
        let path = state.path().join("decisions.jsonl");
        fs::write(&path, b"1\n{").unwrap();
        let mut log = AppendLog::open(state.path(), "decisions.jsonl", u64::MAX).unwrap();
        log.append(&2).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"1\n2\n");
    }
}
