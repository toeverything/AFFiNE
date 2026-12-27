use std::{
    io::Write as _,
    path::Path,
    process::{Command, Stdio},
};

use serde_json::{Value, json};

pub(crate) fn run(project: &Path, script: &str, payload: &Value) -> Vec<u8> {
    let mut child = Command::new("node")
        .current_dir(project)
        .args(["--input-type=module", "-e", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start Node.js");
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(payload.to_string().as_bytes()).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "Yjs test failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

pub(crate) fn seed(project: &Path, script: &str, payload: &Value) -> Vec<u8> {
    serde_json::from_slice(&run(project, script, payload)).unwrap()
}

pub(crate) fn assert_map_arrays(project: &Path, update: &[u8], paths_and_values: &Value) {
    run(
        project,
        r#"
        import assert from 'node:assert/strict';
        import { readFileSync } from 'node:fs';
        import * as Y from 'yjs';
        const { update, checks } = JSON.parse(readFileSync(0, 'utf8'));
        const bytes = Uint8Array.from(update);
        const doc = new Y.Doc();
        Y.applyUpdate(doc, bytes);
        const { structs } = Y.decodeUpdate(bytes);
        for (const [[root, ...rest], expected] of checks) {
          const key = rest.pop();
          const map = rest.reduce((parent, part) => parent.get(part), doc.getMap(root));
          const context = [root, ...rest, key].join('.');
          assert.ok(map instanceof Y.Map, context);
          assert.deepEqual(map.get(key), expected, context);

          const item = map._map.get(key);
          const wireItem = structs.find(struct =>
            struct.id.client === item.id.client && struct.id.clock === item.id.clock
          );
          const reference = new Y.Doc();
          reference.getMap('oracle').set(key, expected);
          const [oracleItem] = Y.decodeUpdate(Y.encodeStateAsUpdate(reference)).structs;
          assert.equal(wireItem.content.constructor, oracleItem.content.constructor, context);
          assert.equal(wireItem.length, oracleItem.length, context);
          assert.deepEqual(wireItem.content.getContent(), oracleItem.content.getContent(), context);
        }
        "#,
        &json!({ "update": update, "checks": paths_and_values }),
    );
}

pub(crate) fn array_cases() -> [Value; 5] {
    [
        json!([]),
        json!([1]),
        json!([1, 2]),
        json!([[1], [2]]),
        json!([{ "ids": [1] }]),
    ]
}

pub(crate) fn assert_native_map_arrays<M: Clone + Send + Sync + 'static>(
    doc: &y_octo::DocSession<M>,
    checks: &Value,
) {
    use super::any_to_normalized_json;
    use y_octo::{Any, SessionReadValue, TypePath, TypeTarget};

    for check in checks.as_array().unwrap() {
        let path = check[0].as_array().unwrap();
        let (key, parents) = path.split_last().unwrap();
        let target = parents[1..].iter().fold(
            TypePath::root(parents[0].as_str().unwrap()),
            |path, part| match part {
                Value::String(key) => path.key(key.as_str()),
                index => path.index(index.as_u64().unwrap()),
            },
        );
        let actual = doc
            .get_map_value(&TypeTarget::Path(target), key.as_str().unwrap())
            .unwrap();
        let Some(SessionReadValue::Any(array @ Any::Array(_))) = actual else {
            panic!("expected plain array at {path:?}, got {actual:?}");
        };
        assert_eq!(any_to_normalized_json(&array), check[1], "{path:?}");
    }
}
