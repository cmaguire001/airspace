use std::fs::File;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

use airspace_model::{ManifestShard, RequestId};
use serde::{Deserialize, Serialize};

use crate::{StoreError, ensure_file_name, parent_dir, private_dir, write_json};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RunManifest {
    pub id: RequestId,
    pub repo: PathBuf,
    pub gate: String,
    pub seed: u64,
    pub shards: Vec<ManifestShard>,
}

impl RunManifest {
    pub fn write(&self, state_dir: &Path) -> Result<(), StoreError> {
        let path = manifest_path(state_dir, &self.id)?;
        private_dir(parent_dir(&path))?;
        write_json(&path, self)
    }

    pub fn read(state_dir: &Path, id: &RequestId) -> Result<Option<Self>, StoreError> {
        match File::open(manifest_path(state_dir, id)?) {
            Ok(file) => Ok(Some(serde_json::from_reader(BufReader::new(file))?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

fn manifest_path(state_dir: &Path, id: &RequestId) -> io::Result<PathBuf> {
    ensure_file_name(id.as_str())?;
    Ok(state_dir
        .join("runs")
        .join(id.as_str())
        .join("manifest.json"))
}

#[cfg(test)]
mod tests {
    use airspace_model::ThreadRange;
    use std::collections::BTreeMap;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn manifest_round_trips_and_replaces_an_existing_run() {
        let state = tempdir().unwrap();
        let id = RequestId("g-test".into());
        assert_eq!(RunManifest::read(state.path(), &id).unwrap(), None);
        let mut manifest = RunManifest {
            id: id.clone(),
            repo: "/repo".into(),
            gate: "unit".into(),
            seed: 7,
            shards: vec![ManifestShard {
                step: "unit".into(),
                shard: 1,
                of: 1,
                units: vec!["a".into()],
                env: BTreeMap::from([("MODE".into(), "test".into())]),
                port_blocks: BTreeMap::from([("web".into(), 20_000)]),
                threads: ThreadRange { min: 1, max: 2 },
                seed: 7,
            }],
        };
        manifest.write(state.path()).unwrap();
        assert_eq!(
            RunManifest::read(state.path(), &id).unwrap(),
            Some(manifest.clone())
        );
        manifest.seed = 19;
        manifest.shards.clear();
        manifest.write(state.path()).unwrap();
        assert_eq!(
            RunManifest::read(state.path(), &id).unwrap(),
            Some(manifest)
        );
        assert_eq!(
            std::fs::read_dir(state.path().join("runs/g-test"))
                .unwrap()
                .count(),
            1
        );
        assert!(RunManifest::read(state.path(), &RequestId("../g-test".into())).is_err());
    }
}
