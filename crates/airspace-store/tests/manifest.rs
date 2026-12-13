use std::collections::BTreeMap;

use airspace_model::{ManifestShard, RequestId, ThreadRange};
use airspace_store::RunManifest;
use tempfile::tempdir;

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
            generated_env_only: false,
            port_blocks: BTreeMap::from([("web".into(), 20_000)]),
            threads: ThreadRange { min: 1, max: 2 },
            seed: 7,
        }],
    };
    manifest.write(state.path()).unwrap();
    let path = state.path().join("runs/g-test/manifest.json");
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["seed"], 7);
    assert_eq!(saved["shards"][0]["port_blocks"]["web"], 20_000);
    manifest.shards[0].env.clear();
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
