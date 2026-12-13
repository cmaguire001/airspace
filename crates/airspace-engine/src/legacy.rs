use std::collections::BTreeSet;
use std::fs::{self, DirBuilder, DirEntry};
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use airspace_model::RequestId;
use airspace_store::RunManifest;
use jiff::Timestamp;

use crate::exec::{atomic_write, private_dir};
use crate::reconcile::clean_legacy_plan;
use crate::{Engine, EngineError};

pub(crate) fn clean_run_artifacts(state_dir: &Path) -> BTreeSet<RequestId> {
    let mut unreadable = BTreeSet::new();
    for entry in entries(&state_dir.join("runs")) {
        let dir = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => {}
            Ok(_) => continue,
            Err(_) => {
                warn(&dir);
                continue;
            }
        }
        for (name, clean) in [
            (
                "plan.json",
                clean_legacy_plan as fn(&Path, &[u8]) -> Result<Option<Vec<u8>>, EngineError>,
            ),
            ("manifest.json", clean_manifest),
        ] {
            let path = dir.join(name);
            let cleaned = artifact_bytes(&path)
                .and_then(|bytes| bytes.map_or(Ok(None), |bytes| clean(&path, &bytes)));
            match cleaned {
                Ok(Some(bytes)) => {
                    if atomic_write(&path, &bytes).is_err() {
                        warn(&path);
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    warn(&path);
                    unreadable.insert(RequestId(entry.file_name().to_string_lossy().into_owned()));
                }
            }
        }
    }
    unreadable
}

fn warn(path: &Path) {
    eprintln!(
        "airspace: warning: could not migrate legacy artifact {}",
        path.display()
    );
}

fn entries(dir: &Path) -> impl Iterator<Item = DirEntry> {
    let listing = match fs::symlink_metadata(dir) {
        Ok(metadata) if metadata.is_dir() => fs::read_dir(dir).map(Some),
        Ok(_) => Err(io::Error::other("expected a directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
    .unwrap_or_else(|_| {
        warn(dir);
        None
    });
    listing
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.map_err(|_| warn(dir)).ok())
}

fn artifact_bytes(path: &Path) -> Result<Option<Vec<u8>>, EngineError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(fs::read(path)?)),
        Ok(_) => Err(io::Error::other("expected a regular file").into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn clean_manifest(_path: &Path, bytes: &[u8]) -> Result<Option<Vec<u8>>, EngineError> {
    let mut manifest: RunManifest = serde_json::from_slice(bytes)?;
    if manifest.shards.iter().all(|shard| shard.env.is_empty()) {
        return Ok(None);
    }
    for shard in &mut manifest.shards {
        shard.env.clear();
    }
    Ok(Some(airspace_store::record_bytes(&manifest)?))
}

fn legacy_logs(dir: &Path, logs: &mut Vec<PathBuf>) {
    for entry in entries(dir) {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => legacy_logs(&path, logs),
            Ok(kind) if kind.is_file() => {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.ends_with(".log") && !name.ends_with(".teardown.log") {
                    logs.push(path);
                }
            }
            Ok(_) => {}
            Err(_) => warn(&path),
        }
    }
}

fn quarantine_batch(root: &Path) -> io::Result<PathBuf> {
    let private = || DirBuilder::new().mode(0o700).create(root);
    match private() {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(root)?;
            if !metadata.is_dir() || metadata.permissions().mode() & 0o777 != 0o700 {
                return Err(io::Error::other("expected a private quarantine directory"));
            }
        }
        Err(error) => return Err(error),
    }
    let batch = root.join(Timestamp::now().to_string());
    DirBuilder::new().mode(0o700).create(&batch)?;
    Ok(batch)
}

#[cfg(target_os = "linux")]
fn logs_to_skip(logs: &[PathBuf]) -> io::Result<BTreeSet<&Path>> {
    use std::collections::BTreeMap;
    use std::os::unix::fs::MetadataExt as _;

    let mut candidates = BTreeMap::new();
    let mut skip = BTreeSet::new();
    for path in logs {
        let Ok(metadata) = fs::symlink_metadata(path) else {
            warn(path);
            skip.insert(path.as_path());
            continue;
        };
        candidates
            .entry((metadata.dev(), metadata.ino()))
            .or_insert_with(Vec::new)
            .push(path.as_path());
    }
    for proc in fs::read_dir("/proc")?.flatten() {
        if proc.file_name().to_string_lossy().parse::<u32>().is_err() {
            continue;
        }
        if let Ok(fds) = fs::read_dir(proc.path().join("fd")) {
            for fd in fds.flatten() {
                if let Ok(metadata) = fs::metadata(fd.path())
                    && let Some(paths) = candidates.remove(&(metadata.dev(), metadata.ino()))
                {
                    skip.extend(paths);
                }
            }
        }
    }
    Ok(skip)
}

#[cfg(not(target_os = "linux"))]
fn logs_to_skip(_: &[PathBuf]) -> io::Result<BTreeSet<&Path>> {
    Ok(BTreeSet::new())
}

impl Engine {
    pub(crate) fn quarantine_legacy_hooks(&self) {
        let state = &self.deps.state_dir;
        let mut logs = Vec::new();
        legacy_logs(&state.join("hooks"), &mut logs);
        let live: BTreeSet<_> = self
            .recovered_setups
            .values()
            .chain(self.hooks.iter().map(|hook| &hook.running))
            .filter_map(|process| {
                let name = process.exit.file_name()?.to_str()?;
                Some(format!("{}.log", name.strip_suffix(".exit.json")?))
            })
            .collect();
        logs.retain(|path| !live.contains(path.file_name().unwrap().to_string_lossy().as_ref()));
        if logs.is_empty() {
            return;
        }
        let Ok(skip) = logs_to_skip(&logs) else {
            warn(&state.join("hooks"));
            return;
        };
        let mut closed = logs
            .iter()
            .filter(|path| !skip.contains(path.as_path()))
            .peekable();
        if closed.peek().is_none() {
            return;
        }
        let root = state.join("legacy-quarantine");
        let Ok(batch) = quarantine_batch(&root) else {
            warn(&root);
            return;
        };
        for path in closed {
            let dest = batch.join(path.strip_prefix(state).unwrap());
            if private_dir(dest.parent().unwrap())
                .and_then(|()| fs::rename(path, &dest))
                .is_err()
            {
                warn(path);
            }
        }
    }
}
