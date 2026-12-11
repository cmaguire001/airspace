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
