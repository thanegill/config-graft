use super::*;
use crate::format::json::JsonLeaf;
use crate::format::{Format, Json};
use crate::render::{render_fields, render_selector};
use crate::test_support::within_a_minute;
use crate::warning::{DiagnosticPath, WarningKind};
use json_syntax::{Parse, Print};
use serde_json::{json, Value};

/// JSON value to `Node`, so the tests can keep expressing inputs and
/// expectations as readable `json!(...)` literals. Routed through the codec's
/// own value type by text, which is also what the engine sees at runtime.
fn n(v: Value) -> Node<JsonLeaf> {
    let text = v.to_string();
    Json::decode(&json_syntax::Value::parse_str(&text).unwrap().0)
}

/// `Node` to JSON value, for comparing results against `json!(...)`.
fn j(node: &Node<JsonLeaf>) -> Value {
    serde_json::from_str(&Json::encode(node).compact_print().to_string()).unwrap()
}

/// The default options with the global merge-key candidates set.
fn options(global_keys: &[&str]) -> Options {
    Options {
        merge_keys: MergeKeys {
            global: fields(global_keys),
            scoped: HashMap::new(),
            ..MergeKeys::default()
        },
        ..Options::default()
    }
}

/// Reconcile JSON fixtures, returning the result as JSON and the warnings.
fn reconciled_with(
    t: Value,
    d: Value,
    b: Option<Value>,
    opts: &Options,
) -> (Value, Vec<Warning<JsonLeaf>>) {
    let (result, warnings) = reconcile(&n(t), &n(d), b.map(n).as_ref(), opts);
    (j(&result), warnings)
}

fn reconciled(t: Value, d: Value, b: Option<Value>, prune: bool) -> Value {
    let opts = Options {
        prune,
        ..options(&[])
    };
    reconciled_with(t, d, b, &opts).0
}

fn reconciled_arrays(t: Value, d: Value) -> Value {
    reconciled_arrays_base(t, d, None)
}

fn reconciled_arrays_base(t: Value, d: Value, b: Option<Value>) -> Value {
    reconciled_with(t, d, b, &options(&[])).0
}

fn reconciled_keyed(
    target: Value,
    desired: Value,
    base: Option<Value>,
    global_keys: &[&str],
) -> Value {
    reconciled_with(target, desired, base, &options(global_keys)).0
}

/// A path of object keys.
fn keys(segments: &[&str]) -> ManagedPath {
    segments.iter().map(|s| s.to_string()).collect()
}

/// Merge-key fields of one key each, by name.
fn fields(names: &[&str]) -> Vec<ManagedPath> {
    names.iter().map(|name| keys(&[name])).collect()
}

mod keyed {
    use super::*;

    #[test]
    fn keyed_merges_matched_record_fields() {
        // DESIRED bumps replicas; TARGET has an app-added `status` -> one `web`
        // with both, not two entries.
        assert_eq!(
            reconciled_keyed(
                json!({"s": [{"name": "web", "replicas": 2, "status": "up"}]}),
                json!({"s": [{"name": "web", "replicas": 3}]}),
                Some(json!({"s": [{"name": "web", "replicas": 2}]})),
                &["name"],
            ),
            json!({"s": [{"name": "web", "replicas": 3, "status": "up"}]})
        );
    }

    #[test]
    fn keyed_keeps_app_added_and_prunes_dropped() {
        // BASE [web, db]; DESIRED drops db; TARGET added `cache` -> web kept, db
        // pruned (dropped & unchanged), cache preserved.
        assert_eq!(
            reconciled_keyed(
                json!({"s": [{"name": "web"}, {"name": "db"}, {"name": "cache"}]}),
                json!({"s": [{"name": "web"}]}),
                Some(json!({"s": [{"name": "web"}, {"name": "db"}]})),
                &["name"],
            ),
            json!({"s": [{"name": "web"}, {"name": "cache"}]})
        );
    }

    #[test]
    fn keyed_keeps_a_dropped_record_the_app_edited() {
        // A record is pruned as one value, only while TARGET still holds what BASE
        // did (SPEC 6); here the app bumped `v`, so `db` is kept whole.
        assert_eq!(
            reconciled_keyed(
                json!({"s": [{"name": "web"}, {"name": "db", "v": 5}]}),
                json!({"s": [{"name": "web"}]}),
                Some(json!({"s": [{"name": "web"}, {"name": "db", "v": 1}]})),
                &["name"],
            ),
            json!({"s": [{"name": "web"}, {"name": "db", "v": 5}]})
        );
    }

    #[test]
    fn each_record_of_a_repeated_merge_key_is_pruned_while_base_holds_it() {
        // A record DESIRED dropped goes while it still equals one BASE holds, and one
        // the app edited, or added under the same key, stays.
        let prune = |target: Value, base: Value| {
            reconciled_keyed(
                json!({"s": target}),
                json!({"s": []}),
                Some(json!({"s": base})),
                &["id"],
            )
        };
        let v = |v: u32| json!({"id": 1, "v": v});
        assert_eq!(
            prune(json!([v(1), v(9)]), json!([v(1)])),
            json!({"s": [v(9)]})
        );
        assert_eq!(
            prune(json!([v(9), v(1)]), json!([v(1)])),
            json!({"s": [v(9)]})
        );
        assert_eq!(prune(json!([v(1)]), json!([v(1), v(2)])), json!({"s": []}));
        assert_eq!(prune(json!([v(2)]), json!([v(1), v(2)])), json!({"s": []}));
    }

    #[test]
    fn keyed_candidate_falls_through_to_second_field() {
        // `name` absent -> match by `id`.
        assert_eq!(
            reconciled_keyed(
                json!({"s": [{"id": "a", "v": 1}]}),
                json!({"s": [{"id": "a", "v": 2}]}),
                None,
                &["name", "id"],
            ),
            json!({"s": [{"id": "a", "v": 2}]})
        );
    }

    #[test]
    fn a_nested_field_and_a_literal_one_are_different_keys() {
        // `a.b` names `b` inside `a`, never a key spelled `a.b`, so the records here
        // carry no key and are matched by value.
        let opts = Options {
            merge_keys: MergeKeys::parse(&["a.b".to_string()], ".").unwrap(),
            ..Options::default()
        };
        let merged = |t, d| reconciled_with(t, d, None, &opts).0;
        assert_eq!(
            merged(
                json!({"s": [{"a.b": 1, "v": 1}]}),
                json!({"s": [{"a.b": 1, "v": 2}]})
            ),
            json!({"s": [{"a.b": 1, "v": 1}, {"a.b": 1, "v": 2}]})
        );
        assert_eq!(
            merged(
                json!({"s": [{"a": {"b": 1}, "v": 1}]}),
                json!({"s": [{"a": {"b": 1}, "v": 2}]})
            ),
            json!({"s": [{"a": {"b": 1}, "v": 2}]})
        );
    }

    #[test]
    fn keyed_inserts_desired_only_record() {
        // A keyed record present only in DESIRED is inserted.
        assert_eq!(
            reconciled_keyed(
                json!({"s": [{"name": "web"}]}),
                json!({"s": [{"name": "web"}, {"name": "api"}]}),
                None,
                &["name"],
            ),
            json!({"s": [{"name": "web"}, {"name": "api"}]})
        );
    }

    #[test]
    fn keyed_does_not_resurrect_a_record_the_user_removed() {
        // BASE and DESIRED both hold `db`; the user deleted it from TARGET. A
        // managed record the user removed stays removed.
        assert_eq!(
            reconciled_keyed(
                json!({"s": [{"name": "web"}]}),
                json!({"s": [{"name": "web"}, {"name": "db"}]}),
                Some(json!({"s": [{"name": "web"}, {"name": "db"}]})),
                &["name"],
            ),
            json!({"s": [{"name": "web"}]})
        );
    }

    #[test]
    fn keyed_falls_back_to_value_when_not_all_keyed() {
        // A DESIRED element lacks the key -> value-equality for the whole array.
        assert_eq!(
            reconciled_keyed(
                json!({"s": [{"name": "a"}]}),
                json!({"s": [{"other": "b"}]}),
                None,
                &["name"],
            ),
            json!({"s": [{"name": "a"}, {"other": "b"}]})
        );
    }

    #[test]
    fn keyed_scoped_applies_only_to_its_path() {
        // The `servers` array (at the document root) is scoped to key by `name`.
        let opts = Options {
            merge_keys: MergeKeys {
                global: Vec::new(),
                scoped: HashMap::from([(keys(&["servers"]), fields(&["name"]))]),
                ..MergeKeys::default()
            },
            ..Options::default()
        };
        let (out, _) = reconciled_with(
            json!({"servers": [{"name": "web", "up": true}]}),
            json!({"servers": [{"name": "web", "port": 80}]}),
            Some(json!({"servers": [{"name": "web"}]})),
            &opts,
        );
        assert_eq!(
            out,
            json!({"servers": [{"name": "web", "up": true, "port": 80}]})
        );
    }

    #[test]
    fn scoped_path_disambiguates_same_named_arrays_by_depth() {
        // `items` at the root and under `a`. Only `a.items` is keyed (by `id`), so
        // its record merges in place; the root `items` is value-matched, so the
        // changed record reads as delete+insert (two entries).
        let opts = Options {
            merge_keys: MergeKeys {
                global: Vec::new(),
                scoped: HashMap::from([(keys(&["a", "items"]), fields(&["id"]))]),
                ..MergeKeys::default()
            },
            ..Options::default()
        };
        let (out, _) = reconciled_with(
            json!({"items": [{"id": 1, "x": "old"}], "a": {"items": [{"id": 1, "x": "old"}]}}),
            json!({"items": [{"id": 1, "x": "new"}], "a": {"items": [{"id": 1, "x": "new"}]}}),
            None,
            &opts,
        );
        assert_eq!(
            out,
            json!({
                "items": [{"id": 1, "x": "old"}, {"id": 1, "x": "new"}],
                "a": {"items": [{"id": 1, "x": "new"}]}
            })
        );
    }
}

mod maps {
    use super::*;

    #[test]
    fn no_base_deep_merges() {
        assert_eq!(
            reconciled(
                json!({"a":1,"b":{"x":1}}),
                json!({"b":{"y":2},"a":9}),
                None,
                true
            ),
            json!({"a":9,"b":{"x":1,"y":2}})
        );
    }

    #[test]
    fn desired_wins_leaf_conflicts() {
        assert_eq!(
            reconciled(json!({"a":1}), json!({"a":2}), Some(json!({})), true),
            json!({"a":2})
        );
    }

    #[test]
    fn target_only_keys_preserved() {
        assert_eq!(
            reconciled(json!({"app":true}), json!({"a":1}), Some(json!({})), true),
            json!({"app":true,"a":1})
        );
    }

    #[test]
    fn null_is_a_value_not_a_delete() {
        assert_eq!(
            reconciled(json!({"a":1}), json!({"a":null}), Some(json!({})), true),
            json!({"a":null})
        );
    }

    #[test]
    fn three_way_example_from_spec() {
        assert_eq!(
            reconciled(
                json!({"a":1,"b":5,"appOnly":true}),
                json!({"c":3}),
                Some(json!({"a":1,"b":2})),
                true
            ),
            json!({"b":5,"appOnly":true,"c":3})
        );
    }

    #[test]
    fn deeply_nested_merge() {
        assert_eq!(
            reconciled(
                json!({"a":{"b":{"c":{"d":1,"keep":9}}}}),
                json!({"a":{"b":{"c":{"d":2}}}}),
                Some(json!({})),
                true
            ),
            json!({"a":{"b":{"c":{"d":2,"keep":9}}}})
        );
    }

    #[test]
    fn object_replaces_scalar_on_type_change() {
        assert_eq!(
            reconciled(json!({"a":1}), json!({"a":{"x":2}}), Some(json!({})), true),
            json!({"a":{"x":2}})
        );
    }

    #[test]
    fn scalar_replaces_object_on_type_change() {
        assert_eq!(
            reconciled(json!({"a":{"x":2}}), json!({"a":7}), Some(json!({})), true),
            json!({"a":7})
        );
    }

    #[test]
    fn non_object_target_coerced_to_empty() {
        assert_eq!(
            reconciled(json!([1, 2, 3]), json!({"a":1}), None, true),
            json!({"a":1})
        );
    }

    #[test]
    fn empty_desired_no_base_is_noop() {
        assert_eq!(
            reconciled(json!({"a":1,"b":[2]}), json!({}), None, true),
            json!({"a":1,"b":[2]})
        );
    }
}

mod prune {
    use super::*;

    #[test]
    fn prune_dropped_leaf() {
        assert_eq!(
            reconciled(
                json!({"a":{"b":1,"c":2,"d":3}}),
                json!({"a":{"b":1}}),
                Some(json!({"a":{"b":1,"c":2}})),
                true
            ),
            json!({"a":{"b":1,"d":3}})
        );
    }

    #[test]
    fn prune_empties_parent() {
        assert_eq!(
            reconciled(
                json!({"x":{"y":1},"z":2}),
                json!({}),
                Some(json!({"x":{"y":1}})),
                true
            ),
            json!({"z":2})
        );
    }

    #[test]
    fn keep_user_edited_scalar() {
        assert_eq!(
            reconciled(json!({"a":5}), json!({}), Some(json!({"a":1})), true),
            json!({"a":5})
        );
    }

    #[test]
    fn prune_dropped_list() {
        assert_eq!(
            reconciled(
                json!({"a":[1,2],"z":9}),
                json!({}),
                Some(json!({"a":[1,2]})),
                true
            ),
            json!({"z":9})
        );
    }

    #[test]
    fn prune_list_empties_parent() {
        assert_eq!(
            reconciled(
                json!({"x":{"y":[1,2]},"z":2}),
                json!({}),
                Some(json!({"x":{"y":[1,2]}})),
                true
            ),
            json!({"z":2})
        );
    }

    #[test]
    fn prune_keeps_an_object_the_app_already_emptied() {
        assert_eq!(
            reconciled(
                json!({"a":{},"app":true}),
                json!({}),
                Some(json!({"a":{"b":1}})),
                true
            ),
            json!({"a":{},"app":true})
        );
    }

    #[test]
    fn prune_collapse_cascades_only_through_what_it_emptied() {
        assert_eq!(
            reconciled(
                json!({"p":{"c":{"x":1},"d":{}},"q":{"r":{"s":1}},"app":true}),
                json!({}),
                Some(json!({"p":{"c":{"x":1},"d":{"y":1}},"q":{"r":{"s":1}}})),
                true
            ),
            json!({"p":{"d":{}},"app":true})
        );
    }

    #[test]
    fn prune_keeps_an_object_desired_declares_empty() {
        assert_eq!(
            reconciled(
                json!({"a":{"b":1},"app":true}),
                json!({"a":{}}),
                Some(json!({"a":{"b":1}})),
                true
            ),
            json!({"a":{},"app":true})
        );
    }

    #[test]
    fn prune_keeps_a_nested_object_desired_declares_empty() {
        assert_eq!(
            reconciled(
                json!({"a":{"b":{"c":1},"d":{"e":2}},"app":true}),
                json!({"a":{"b":{}}}),
                Some(json!({"a":{"b":{"c":1},"d":{"e":2}}})),
                true
            ),
            json!({"a":{"b":{}},"app":true})
        );
    }

    #[test]
    fn prune_keeps_an_object_a_keyed_record_declares_empty() {
        assert_eq!(
            reconciled_keyed(
                json!({"s":[{"name":"w","cfg":{"x":1}}]}),
                json!({"s":[{"name":"w","cfg":{}}]}),
                Some(json!({"s":[{"name":"w","cfg":{"x":1}}]})),
                &["name"],
            ),
            json!({"s":[{"name":"w","cfg":{}}]})
        );
    }

    #[test]
    fn prune_keeps_an_object_the_app_emptied_in_a_keyed_record() {
        assert_eq!(
            reconciled_keyed(
                json!({"s":[{"name":"w","cfg":{}}]}),
                json!({"s":[{"name":"w"}]}),
                Some(json!({"s":[{"name":"w","cfg":{"x":1}}]})),
                &["name"],
            ),
            json!({"s":[{"name":"w","cfg":{}}]})
        );
    }

    #[test]
    fn keep_user_edited_list() {
        assert_eq!(
            reconciled(
                json!({"a":[1,2,3]}),
                json!({}),
                Some(json!({"a":[1,2]})),
                true
            ),
            json!({"a":[1,2,3]})
        );
    }

    #[test]
    fn no_prune_flag_keeps_dropped() {
        assert_eq!(
            reconciled(
                json!({"a":1,"b":2}),
                json!({"a":1}),
                Some(json!({"a":1,"b":2})),
                false
            ),
            json!({"a":1,"b":2})
        );
    }

    #[test]
    fn no_prune_keeps_array_elements_dropped_from_desired() {
        let opts = Options {
            prune: false,
            ..options(&[])
        };
        let (result, warnings) = reconciled_with(
            json!({"a":[1,2,3]}),
            json!({"a":[1,3,4]}),
            Some(json!({"a":[1,2,3]})),
            &opts,
        );
        assert_eq!(result, json!({"a":[1,2,3,4]}));
        assert!(warnings.is_empty());
    }

    #[test]
    fn no_prune_keeps_keyed_records_dropped_from_desired() {
        let opts = Options {
            prune: false,
            ..options(&["name"])
        };
        let (result, warnings) = reconciled_with(
            json!({"s":[{"name":"a","x":1},{"name":"b","x":2}]}),
            json!({"s":[{"name":"b"}]}),
            Some(json!({"s":[{"name":"a","x":1},{"name":"b","x":2}]})),
            &opts,
        );
        assert_eq!(result, json!({"s":[{"name":"a","x":1},{"name":"b","x":2}]}));
        assert!(warnings.is_empty());
    }

    #[test]
    fn prune_only_when_target_matches_base() {
        // c matches base -> pruned; d was user-changed -> kept.
        assert_eq!(
            reconciled(
                json!({"c":2,"d":9}),
                json!({}),
                Some(json!({"c":2,"d":2})),
                true
            ),
            json!({"d":9})
        );
    }

    #[test]
    fn merge_managed_list_dropped_whole_is_pruned_atomically() {
        // Whole-array drop from DESIRED is still the atomic prune path, even
        // under Merge (arrays are atomic leaf paths for pruning).
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":[1, 2],"z":9}),
                json!({}),
                Some(json!({"a":[1, 2]}))
            ),
            json!({"z":9})
        );
    }
}

mod arrays {
    use super::*;

    #[test]
    fn array_merge_recurses_into_nested_objects() {
        assert_eq!(
            reconciled_arrays(json!({"o":{"a":[1,2]}}), json!({"o":{"a":[2,3]}})),
            json!({"o":{"a":[1,2,3]}})
        );
    }

    #[test]
    fn merge_prunes_base_element_dropped_from_desired() {
        // The headline gap: BASE had [a,b], DESIRED drops to [a], TARGET still
        // holds both unchanged -> b is pruned (set would keep it).
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":["x","y"]}),
                json!({"a":["x"]}),
                Some(json!({"a":["x","y"]}))
            ),
            json!({"a":["x"]})
        );
    }

    #[test]
    fn merge_keeps_unmanaged_target_element() {
        // "z" is in TARGET but never in BASE/DESIRED (app/user wrote it) -> kept.
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":["x","z"]}),
                json!({"a":["x"]}),
                Some(json!({"a":["x"]}))
            ),
            json!({"a":["x","z"]})
        );
    }

    #[test]
    fn merge_appends_desired_insertion() {
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":["x"]}),
                json!({"a":["x","y"]}),
                Some(json!({"a":["x"]}))
            ),
            json!({"a":["x","y"]})
        );
    }

    #[test]
    fn merge_respects_user_deletion_of_base_element() {
        // BASE [x,y], the user deleted y from TARGET; DESIRED still lists it,
        // but a user-removed managed element stays removed.
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":["x"]}),
                json!({"a":["x","y"]}),
                Some(json!({"a":["x","y"]}))
            ),
            json!({"a":["x"]})
        );
    }

    #[test]
    fn merge_without_base_is_union() {
        // No BASE -> every element is an insertion -> a plain union.
        assert_eq!(
            reconciled_arrays_base(json!({"a":[1, 2, 3]}), json!({"a":[3, 2, 4]}), None),
            json!({"a":[1, 2, 3, 4]})
        );
    }

    #[test]
    fn merge_without_base_places_a_desired_insertion_where_desired_does() {
        // Not appended: the merge keeps the order of each pair a branch holds, so
        // `3` stays ahead of `1` and `2`.
        assert_eq!(
            reconciled_arrays_base(json!({"a":[1, 2]}), json!({"a":[3, 1, 2]}), None),
            json!({"a":[3, 1, 2]})
        );
    }

    #[test]
    fn merge_is_idempotent_on_a_settled_list() {
        // TARGET already equals DESIRED with BASE matching -> no change.
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":["x","y"]}),
                json!({"a":["x","y"]}),
                Some(json!({"a":["x","y"]}))
            ),
            json!({"a":["x","y"]})
        );
    }

    #[test]
    fn merge_combines_both_sides_changes() {
        // BASE [a,b,c]; DESIRED drops c and adds d; TARGET kept its own e and
        // dropped b. Result: a (kept), b pruned (DESIRED... no, TARGET removed
        // b -> stays gone), c pruned (DESIRED dropped), e kept (unmanaged), d
        // appended.
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":["a","c","e"]}),
                json!({"a":["a","b","d"]}),
                Some(json!({"a":["a","b","c"]}))
            ),
            // a: in both, kept. c: BASE elem dropped from DESIRED -> pruned.
            // e: unmanaged TARGET elem -> kept. b: BASE elem the user removed
            // from TARGET -> stays removed. d: DESIRED insertion -> appended.
            json!({"a":["a","e","d"]})
        );
    }

    #[test]
    fn an_unkeyed_record_edited_on_both_sides_is_kept_twice() {
        // Matched by whole value, the app's edited `web` and DESIRED's are two
        // different elements, and BASE's is neither: both survive.
        assert_eq!(
            reconciled_arrays_base(
                json!({"s":[{"name":"web","replicas":2,"status":"up"}]}),
                json!({"s":[{"name":"web","replicas":3}]}),
                Some(json!({"s":[{"name":"web","replicas":2}]}))
            ),
            json!({"s":[{"name":"web","replicas":2,"status":"up"},{"name":"web","replicas":3}]})
        );
    }

    #[test]
    fn an_unkeyed_record_only_the_app_edited_is_kept_once() {
        // DESIRED still holds BASE's `web`, which the app replaced with its edit, so
        // that is a deletion on TARGET's side and stays deleted.
        assert_eq!(
            reconciled_arrays_base(
                json!({"s":[{"name":"web","replicas":2,"status":"up"}]}),
                json!({"s":[{"name":"web","replicas":2}]}),
                Some(json!({"s":[{"name":"web","replicas":2}]}))
            ),
            json!({"s":[{"name":"web","replicas":2,"status":"up"}]})
        );
    }

    #[test]
    fn merge_dedups_by_value() {
        assert_eq!(
            reconciled_arrays_base(json!({"a":[1, 1, 2]}), json!({"a":[2, 3, 3]}), None),
            json!({"a":[1, 2, 3]})
        );
    }

    #[test]
    fn merge_array_replaces_when_target_not_array() {
        assert_eq!(
            reconciled_arrays_base(
                json!({"a":5}),
                json!({"a":[1, 2]}),
                Some(json!({"a":[1, 2]}))
            ),
            json!({"a":[1, 2]})
        );
    }

    #[test]
    fn merge_preserves_a_target_move() {
        // BASE [a,b,c]; the user moved a to the end in TARGET; DESIRED unchanged.
        // The move is the only change, so it wins.
        assert_eq!(
            reconciled_arrays_base(
                json!({"l":["b","c","a"]}),
                json!({"l":["a","b","c"]}),
                Some(json!({"l":["a","b","c"]}))
            ),
            json!({"l":["b","c","a"]})
        );
    }

    #[test]
    fn merge_preserves_a_desired_move() {
        // Symmetric: DESIRED moves c to the front, TARGET unchanged -> move wins.
        assert_eq!(
            reconciled_arrays_base(
                json!({"l":["a","b","c"]}),
                json!({"l":["c","a","b"]}),
                Some(json!({"l":["a","b","c"]}))
            ),
            json!({"l":["c","a","b"]})
        );
    }

    #[test]
    fn merge_move_and_insert_combine() {
        // BASE [a,b,c]; TARGET moves c to the front; DESIRED inserts x between a
        // and b. Both non-conflicting changes land: c leads, x sits between a
        // and b.
        assert_eq!(
            reconciled_arrays_base(
                json!({"l":["c","a","b"]}),
                json!({"l":["a","x","b","c"]}),
                Some(json!({"l":["a","b","c"]}))
            ),
            json!({"l":["c","a","x","b"]})
        );
    }

    #[test]
    fn merge_is_idempotent_under_moves() {
        // Re-applying the reconciled result (same DESIRED/BASE) is a fixpoint.
        let t = json!({"l":["a","b","c"]});
        let d = json!({"l":["c","a","b"]});
        let b = json!({"l":["a","b","c"]});
        let once = reconciled_arrays_base(t, d.clone(), Some(b.clone()));
        let twice = reconciled_arrays_base(once.clone(), d, Some(b));
        assert_eq!(once, twice);
    }

    #[test]
    fn merge_worked_example() {
        // A full worked example: BASE TKQNFBP, TARGET KQTNJPFS, DESIRED TKMNPJFX.
        // Q and B are deleted on one branch (pruned); J/P form a contradictory-move
        // cycle. Expected linearization K{TM}N{JP}F{XS} -- our fixed tie-break
        // (TARGET before DESIRED) resolves the arbitrary pairs to KTMNJPFSX.
        assert_eq!(
            reconciled_arrays_base(
                json!({"l":["K", "Q", "T", "N", "J", "P", "F", "S"]}),
                json!({"l":["T", "K", "M", "N", "P", "J", "F", "X"]}),
                Some(json!({"l":["T", "K", "Q", "N", "F", "B", "P"]}))
            ),
            json!({"l":["K", "T", "M", "N", "J", "P", "F", "S", "X"]})
        );
    }

    #[test]
    fn copy_for_merge_leaves_out_only_arrays_both_sides_hold() {
        let target = n(json!({
            "both": [1],
            "vs_map": [2],
            "vs_scalar": [3],
            "target_only": [4],
            "m": {"both": [5], "kept": 6},
        }));
        let desired = n(json!({
            "both": [9],
            "vs_map": {"x": 1},
            "vs_scalar": 1,
            "m": {"both": [9]},
        }));
        assert_eq!(
            j(&copy_for_merge(&target, &desired)),
            json!({
                "both": [],
                "vs_map": [2],
                "vs_scalar": [3],
                "target_only": [4],
                "m": {"both": [], "kept": 6},
            })
        );
    }
}

mod warnings {
    use super::*;

    fn conflict_paths(t: Value, d: Value, b: Option<Value>) -> Vec<String> {
        let (_result, conflicts) = reconciled_with(t, d, b, &options(&[]));
        conflicts.iter().map(|c| c.path.render(".")).collect()
    }

    fn keyed_conflict_paths(
        target: Value,
        desired: Value,
        base: Option<Value>,
        global_keys: &[&str],
    ) -> Vec<String> {
        let opts = options(global_keys);
        let (_result, conflicts) = reconciled_with(target, desired, base, &opts);
        conflicts.iter().map(|c| c.path.render(".")).collect()
    }

    /// Every warning a reconcile produced, rendered with `.` separators.
    fn warnings_of(t: Value, d: Value, global_keys: &[&str]) -> Vec<String> {
        let (_result, warnings) = reconciled_with(t, d, None, &options(global_keys));
        warnings.iter().map(|w| w.render(".")).collect()
    }

    #[test]
    fn merge_warns_when_target_repeats_an_element() {
        let warnings = warnings_of(json!({"l": ["a", "a", "b"]}), json!({"l": ["c"]}), &[]);
        assert_eq!(warnings.len(), 1, "got: {warnings:?}");
        assert!(
            warnings[0].contains("array `l` in TARGET holds \"a\" 2 times"),
            "got: {}",
            warnings[0]
        );
    }

    #[test]
    fn merge_warns_when_desired_repeats_an_element() {
        let warnings = warnings_of(json!({"l": ["b"]}), json!({"l": ["a", "a"]}), &[]);
        assert_eq!(warnings.len(), 1, "got: {warnings:?}");
        assert!(
            warnings[0].contains("array `l` in DESIRED holds \"a\" 2 times"),
            "got: {}",
            warnings[0]
        );
    }

    #[test]
    fn merge_does_not_warn_when_the_two_sides_share_an_element() {
        // The same value on both sides is the union working, not a collapse.
        assert!(warnings_of(json!({"l": ["a", "b"]}), json!({"l": ["a"]}), &[]).is_empty());
    }

    #[test]
    fn a_repeat_is_named_as_the_input_that_repeats_it_spells_it() {
        // TARGET spells the value `1.0`; DESIRED's repeat is its own `1`.
        let warnings = warnings_of(json!({"l": [1.0, 2]}), json!({"l": [1, 1]}), &[]);
        assert_eq!(
            warnings,
            [
                "array `l` in DESIRED holds 1 2 times; TARGET and DESIRED both differ from BASE \
                 here, so the merge keeps one of them"
            ],
        );
    }

    #[test]
    fn keyed_merge_warns_when_one_side_repeats_a_key() {
        // Two records with the same key: only the first survives, so the second
        // record's fields are dropped entirely.
        let warnings = warnings_of(
            json!({"l": [{"id": "a", "v": 1}, {"id": "a", "v": 2}]}),
            json!({"l": [{"id": "b", "v": 3}]}),
            &["id"],
        );
        assert_eq!(warnings.len(), 1, "got: {warnings:?}");
        assert!(
            warnings[0].contains("array `l` in TARGET holds [id=\"a\"] 2 times"),
            "got: {}",
            warnings[0]
        );
    }

    #[test]
    fn merge_conflict_names_the_conflicting_elements() {
        // The conflict carries the elements caught in the contradictory reorder.
        let (_result, conflicts) = reconciled_with(
            json!({"l": ["x", "y"]}),
            json!({"l": ["y", "x"]}),
            None,
            &Options::default(),
        );
        let conflicts: Vec<String> = conflicts.iter().map(|c| c.render(".")).collect();
        assert_eq!(
            conflicts,
            [
                "array `l` had a contradictory reorder of [\"x\", \"y\"] between TARGET and \
                 DESIRED; resolved deterministically (TARGET order preferred)"
            ]
        );
    }

    /// The elements an order conflict names, and what else is warned about.
    fn conflict_names(target: Value, desired: Value, global_keys: &[&str]) -> Vec<String> {
        warnings_of(target, desired, global_keys)
            .into_iter()
            .map(|warning| {
                let names = warning.split_once("reorder of ").map(|(_, rest)| rest);
                let names = names.and_then(|rest| rest.split_once(" between "));
                names.map_or(warning.clone(), |(names, _)| names.to_owned())
            })
            .collect()
    }

    #[test]
    fn a_conflict_names_a_record_by_its_key() {
        let record = |name: &str, colour: &str| json!({"name": name, "colour": colour});
        assert_eq!(
            conflict_names(
                json!({"l": [record("b", "red"), record("c", "blue")]}),
                json!({"l": [record("c", "green"), record("b", "green")]}),
                &["name"],
            ),
            [r#"[name="b", name="c"]"#]
        );
    }

    #[test]
    fn a_conflict_names_an_element_that_is_no_plain_value_by_its_place() {
        assert_eq!(
            conflict_names(
                json!({"l": [{"colour": "red"}, 5, ["blue"]]}),
                json!({"l": [["blue"], 5, {"colour": "red"}]}),
                &[],
            ),
            ["[`l[0]` in TARGET, 5, `l[2]` in TARGET]"]
        );
    }

    #[test]
    fn a_warning_inside_a_record_names_an_element_by_its_place() {
        let list = |colours: &[&str]| json!({"l": [{"id": "a", "colours": colours}]});
        assert_eq!(
            conflict_names(list(&["red", "blue"]), list(&["blue", "red"]), &["id"]),
            [r#"[`l[id="a"].colours[0]` in TARGET, `l[id="a"].colours[1]` in TARGET]"#]
        );
        let repeats = warnings_of(list(&["blue", "red", "red"]), list(&["green"]), &["id"]);
        assert_eq!(repeats.len(), 1, "{repeats:?}");
        assert!(
            repeats[0].starts_with(
                "array `l[id=\"a\"].colours` in TARGET holds `l[id=\"a\"].colours[1]` 2 times;"
            ),
            "{repeats:?}"
        );
    }

    #[test]
    fn a_repeated_element_that_is_no_plain_value_is_named_by_its_place() {
        let record = json!({"colour": "red"});
        let warnings = warnings_of(
            json!({"l": ["x", record, record]}),
            json!({"l": ["y"]}),
            &[],
        );
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with("array `l` in TARGET holds `l[1]` 2 times;"),
            "{warnings:?}"
        );
    }

    #[test]
    fn merge_reports_contradictory_reorder() {
        // TARGET and DESIRED order the same two elements oppositely, with no BASE
        // to arbitrate -> a conflict at path `l`.
        assert_eq!(
            conflict_paths(json!({"l": ["x", "y"]}), json!({"l": ["y", "x"]}), None),
            vec!["l"]
        );
    }

    #[test]
    fn merge_conflict_path_is_nested_and_dotted() {
        assert_eq!(
            conflict_paths(
                json!({"a": {"b": {"tags": ["x", "y"]}}}),
                json!({"a": {"b": {"tags": ["y", "x"]}}}),
                None
            ),
            vec!["a.b.tags"]
        );
    }

    #[test]
    fn merge_clean_reorder_is_not_a_conflict() {
        // Only DESIRED moves an element, and TARGET agrees with BASE.
        assert!(conflict_paths(
            json!({"l": ["a", "b", "c"]}),
            json!({"l": ["c", "a", "b"]}),
            Some(json!({"l": ["a", "b", "c"]}))
        )
        .is_empty());
    }

    #[test]
    fn keyed_conflict_inside_a_record_points_into_it() {
        // A keyed `servers` list where the `web` record's nested `tags` array is
        // reordered contradictorily -> the conflict locates down to the record.
        assert_eq!(
            keyed_conflict_paths(
                json!({"servers": [{"name": "web", "tags": ["x", "y"]}]}),
                json!({"servers": [{"name": "web", "tags": ["y", "x"]}]}),
                None,
                &["name"],
            ),
            vec!["servers[name=\"web\"].tags"]
        );
    }

    #[test]
    fn a_composite_key_value_renders_in_the_element_selector() {
        // A merge key whose field holds an object rather than a scalar. Degenerate
        // -- real keys are scalars -- but the selector still has to render it, and
        // the rendering is user-visible in a conflict path and in a collapse
        // warning, so pin it rather than leaving it to whichever renderer happens
        // to be wired up. The value renders as `--diff` renders it anywhere else;
        // only the `[field=` around it belongs to the selector.
        assert_eq!(
            keyed_conflict_paths(
                json!({"servers": [{"name": {"host": "web", "port": 80}, "tags": ["x", "y"]}]}),
                json!({"servers": [{"name": {"host": "web", "port": 80}, "tags": ["y", "x"]}]}),
                None,
                &["name"],
            ),
            vec!["servers[name={\"host\":\"web\",\"port\":80}].tags"]
        );
    }

    #[test]
    fn keyed_record_reorder_conflict_reports_at_the_array() {
        // Reordering the keyed records themselves contradictorily is an ordering
        // conflict of the array -> reported at `servers`, with no element selector.
        assert_eq!(
            keyed_conflict_paths(
                json!({"servers": [{"name": "a"}, {"name": "b"}]}),
                json!({"servers": [{"name": "b"}, {"name": "a"}]}),
                None,
                &["name"],
            ),
            vec!["servers"]
        );
    }
}

mod scaling {
    use super::*;

    /// Elements per array, or keys per object, in the scaling tests: large enough
    /// that a step quadratic in it outlasts [`within_a_minute`] in a debug build,
    /// small enough that the work finishes there in seconds.
    const SCALE: i64 = 200_000;

    /// Reconcile `{"a": target}` toward `{"a": desired}` (against `{"a": base}`
    /// when given) within [`within_a_minute`]'s limit. Returns the warning count.
    fn reconciles_in_time(
        target: Vec<Node<JsonLeaf>>,
        desired: Vec<Node<JsonLeaf>>,
        base: Option<Vec<Node<JsonLeaf>>>,
        global_keys: &'static [&'static str],
    ) -> usize {
        within_a_minute(move || {
            let doc = |elements| Node::Map([("a".to_string(), Node::Array(elements))].into());
            let (_, warnings) = reconcile(
                &doc(target),
                &doc(desired),
                base.map(doc).as_ref(),
                &options(global_keys),
            );
            warnings.len()
        })
    }

    fn numbers(values: impl IntoIterator<Item = i64>) -> Vec<Node<JsonLeaf>> {
        values
            .into_iter()
            .map(|i| Node::Leaf(JsonLeaf::Int(i)))
            .collect()
    }

    /// A deterministic shuffle of `0..len`, so the test needs no dependency.
    fn shuffled(len: i64, mut state: u64) -> Vec<Node<JsonLeaf>> {
        let mut elements: Vec<i64> = (0..len).collect();
        for i in (1..elements.len()).rev() {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            elements.swap(i, (state >> 33) as usize % (i + 1));
        }
        numbers(elements)
    }

    // Every survivor is its own component, so the sort places one component per
    // element.
    #[test]
    fn merging_overlapping_arrays_scales() {
        let half = SCALE / 2;
        let warnings =
            reconciles_in_time(numbers(0..SCALE), numbers(half..SCALE + half), None, &[]);
        assert_eq!(warnings, 0);
    }

    // BASE holds the odd elements first, TARGET holds everything ascending and
    // DESIRED reverses everything after `0`, so nearly every pair of elements is
    // reordered by one side and the whole array is sorted.
    #[test]
    fn merging_a_reorder_on_both_sides_scales() {
        let pairs = SCALE / 2;
        let target = [0]
            .into_iter()
            .chain((1..=pairs).flat_map(|i| [2 * i - 1, 2 * i]));
        let desired = [0]
            .into_iter()
            .chain((1..=pairs).rev().flat_map(|i| [2 * i, 2 * i - 1]));
        let base = (1..=pairs)
            .map(|i| 2 * i - 1)
            .chain((1..=pairs).map(|i| 2 * i));
        let warnings =
            reconciles_in_time(numbers(target), numbers(desired), Some(numbers(base)), &[]);
        assert_eq!(warnings, 0);
    }

    // Two unrelated shuffles of BASE contradict each other almost everywhere, so
    // the array has no order and nearly every element is named in the warning.
    #[test]
    fn merging_contradictory_shuffles_scales() {
        let warnings = reconciles_in_time(
            shuffled(SCALE, 1),
            shuffled(SCALE, 2),
            Some(numbers(0..SCALE)),
            &[],
        );
        assert_eq!(warnings, 1);
    }

    // Each value is held twice on each side, so every one of them is a repeat to
    // report.
    #[test]
    fn merging_values_full_of_repeats_scales() {
        let (half, quarter) = (SCALE / 2, SCALE / 4);
        let twice = |range: std::ops::Range<i64>| numbers(range.flat_map(|i| [i, i]));
        let warnings =
            reconciles_in_time(twice(0..half), twice(quarter..half + quarter), None, &[]);
        assert_eq!(warnings, 2 * half as usize);
    }

    // The same with each key held by two records on each side.
    #[test]
    fn merging_records_full_of_repeats_scales() {
        let (half, quarter) = (SCALE / 2, SCALE / 4);
        let records = |range: std::ops::Range<i64>| -> Vec<Node<JsonLeaf>> {
            range
                .flat_map(|i| {
                    [0, 1].map(|v| {
                        Node::Map(
                            [
                                ("id".to_string(), Node::Leaf(JsonLeaf::Int(i))),
                                ("v".to_string(), Node::Leaf(JsonLeaf::Int(v))),
                            ]
                            .into(),
                        )
                    })
                })
                .collect()
        };
        let warnings = reconciles_in_time(
            records(0..half),
            records(quarter..half + quarter),
            None,
            &["id"],
        );
        // One for each key only TARGET holds; the declared ones all stay.
        assert_eq!(warnings, quarter as usize);
    }

    // Every odd key leaves DESIRED: two in three are leaves the prune deletes, the
    // rest objects it empties and the collapse deletes. Deleting either kind one
    // at a time would shift the keys after it, once per key.
    #[test]
    fn pruning_half_of_a_long_object_scales() {
        let object = |step: usize| -> Node<JsonLeaf> {
            let entries = (0..SCALE).step_by(step).map(|i| {
                let leaf = Node::Leaf(JsonLeaf::Int(i));
                let value = if i % 3 == 0 {
                    Node::Map([("v".to_string(), leaf)].into())
                } else {
                    leaf
                };
                (format!("k{i}"), value)
            });
            Node::Map([("a".to_string(), Node::Map(entries.collect()))].into())
        };
        let (target, desired) = (object(1), object(2));
        let result = within_a_minute(move || {
            reconcile(&target, &desired, Some(&target), &Options::default()).0
        });
        assert_eq!(result, object(2));
    }
}

mod merge_keys {
    use super::*;

    #[test]
    fn candidates_matches_exact_path_else_global() {
        let mk = MergeKeys {
            global: fields(&["gid"]),
            scoped: HashMap::from([(keys(&["a", "items"]), fields(&["id"]))]),
            ..MergeKeys::default()
        };
        // Exact path -> the scope's fields.
        assert_eq!(mk.candidates(&keys(&["a", "items"])), fields(&["id"]));
        // The same leaf name at another depth does NOT match the scope -> global.
        assert_eq!(mk.candidates(&keys(&["items"])), fields(&["gid"]));
        assert_eq!(mk.candidates(&keys(&["b", "items"])), fields(&["gid"]));
    }

    #[test]
    fn candidates_empty_without_scope_or_global() {
        assert!(MergeKeys::default().candidates(&keys(&["x"])).is_empty());
    }

    #[test]
    fn an_array_is_keyed_only_by_candidates_every_element_carries() {
        let mk = MergeKeys {
            global: fields(&["gid"]),
            scoped: HashMap::from([(keys(&["a"]), fields(&["id"]))]),
            ..MergeKeys::default()
        };
        let carries = |names: &[&str]| {
            let fields = fields(names);
            move |candidates: &[ManagedPath]| candidates == fields
        };
        assert_eq!(
            mk.keyed_by(&keys(&["a"]), carries(&["id"])),
            Some(&fields(&["id"])[..])
        );
        assert_eq!(
            mk.keyed_by(&keys(&["b"]), carries(&["gid"])),
            Some(&fields(&["gid"])[..])
        );
        assert_eq!(mk.keyed_by(&keys(&["a"]), |_| false), None);
        assert_eq!(MergeKeys::default().keyed_by(&keys(&["a"]), |_| true), None);
    }

    /// `MergeKeys::parse` as `(global, scoped)`, with owned strings built from
    /// `&str` literals and each scope `ManagedPath` flattened to its keys, so the
    /// expectations stay readable.
    fn parsed(
        specs: &[&str],
        sep: &str,
    ) -> (Vec<ManagedPath>, HashMap<Vec<String>, Vec<ManagedPath>>) {
        let keys = MergeKeys::parse(&strings(specs), sep).unwrap();
        let scoped = keys
            .scoped
            .into_iter()
            .map(|(path, fields)| (path.to_vec(), fields))
            .collect();
        (keys.global, scoped)
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_bare_field_list_is_global_and_trimmed() {
        let (global, scoped) = parsed(&[" name , id ", "a,,b"], ".");
        assert_eq!(global, fields(&["name", "id", "a", "b"]));
        assert!(scoped.is_empty());
    }

    #[test]
    fn a_scope_splits_on_the_format_separator() {
        let (global, scoped) = parsed(&["spec.containers=name"], ".");
        assert!(global.is_empty());
        assert_eq!(
            scoped,
            HashMap::from([(strings(&["spec", "containers"]), fields(&["name"]))])
        );

        let (_, plist) = parsed(&["spec:containers=name"], ":");
        assert_eq!(
            plist,
            HashMap::from([(strings(&["spec", "containers"]), fields(&["name"]))])
        );
        // The other format's separator is part of the key, not a split.
        let (_, dotted) = parsed(&["spec:containers=name"], ".");
        assert_eq!(
            dotted,
            HashMap::from([(strings(&["spec:containers"]), fields(&["name"]))])
        );
    }

    #[test]
    fn scope_segments_are_trimmed() {
        let (_, scoped) = parsed(&[" a . b = f "], ".");
        assert_eq!(
            scoped,
            HashMap::from([(strings(&["a", "b"]), fields(&["f"]))])
        );
    }

    #[test]
    fn a_spec_with_no_field_or_an_empty_path_or_key_is_refused() {
        for (spec, sep, reason) in [
            ("", ".", "names no FIELD"),
            (",", ".", "names no FIELD"),
            ("servers=", ".", "names no FIELD"),
            ("servers= , ", ":", "names no FIELD"),
            ("=name", ".", "has an empty PATH"),
            (" =name", ":", "has an empty PATH"),
            (".=name", ".", "has an empty key"),
            ("a..b=name", ".", "has an empty key"),
            ("a: :b=name", ":", "has an empty key in its PATH"),
            (".", ".", "has an empty key in its FIELD"),
            ("name,meta.", ".", "has an empty key in its FIELD"),
            ("a.b=meta..name", ".", "has an empty key in its FIELD"),
            ("a=meta: :name", ":", "has an empty key in its FIELD"),
        ] {
            let error = MergeKeys::parse(&strings(&["id", spec]), sep)
                .err()
                .unwrap_or_else(|| panic!("{spec:?} was accepted"));
            assert!(error.starts_with(&format!("{spec:?} {reason}")), "{error}");
        }
        // The same characters are an ordinary key in the other format.
        let (_, scoped) = parsed(&[".=name"], ":");
        assert_eq!(
            scoped,
            HashMap::from([(strings(&["."]), fields(&["name"]))])
        );
    }

    #[test]
    fn a_quoted_key_is_taken_literally() {
        for sep in [".", ":", "/"] {
            let quoted = format!(r#" x {sep} "a{sep}b=c,d" {sep}" e "{sep}""= "f,g=h{sep}i" , j "#);
            let path = [
                "x".to_string(),
                format!("a{sep}b=c,d"),
                " e ".into(),
                String::new(),
            ];
            let (global, scoped) = parsed(&[&quoted, r#"k,"l=m""#, r#""""#], sep);
            assert_eq!(global, fields(&["k", "l=m", ""]));
            assert_eq!(
                scoped,
                HashMap::from([(path.to_vec(), fields(&[&format!("f,g=h{sep}i"), "j"]))])
            );
        }
        // JSON's escapes, an escaped quote and a backslash before the closing one.
        let (global, _) = parsed(&[r#""a\"b\\","\u00e9\ud83d\ude00\n""#], ".");
        assert_eq!(global, fields(&["a\"b\\", "\u{e9}\u{1f600}\n"]));
        // Only a key that starts with a quote is quoted.
        let (_, scoped) = parsed(&[r#"a"b.c"d=f"#], ".");
        assert_eq!(
            scoped,
            HashMap::from([(strings(&["a\"b", "c\"d"]), fields(&["f"]))])
        );
    }

    #[test]
    fn a_malformed_quoted_key_is_refused() {
        for (path, problem) in [
            (r#""a"#, "and is never closed"),
            (r#"x.""#, "and is never closed"),
            (r#""a\""#, "and is never closed"),
            (
                r#""a\x""#,
                "and is not valid JSON (unexpected character `x`)",
            ),
            (
                "\"a\tb\"",
                "and is not valid JSON (unexpected character `\\t`)",
            ),
            (
                r#""\ud800""#,
                "and is not valid JSON (missing low surrogate)",
            ),
            (
                r#""\udc00""#,
                "and is not valid JSON (invalid Unicode code point dc00)",
            ),
            (r#""a"b"#, "and goes on after the closing one"),
            (r#""a" b.c"#, "and goes on after the closing one"),
            (r#""a""b""#, "and goes on after the closing one"),
        ] {
            let reason = |given: &str| {
                format!("{given:?} has a key that starts with a double quote {problem}; ")
            };
            for spec in [path.to_string(), format!("{path}=f"), format!("k={path}")] {
                let error = MergeKeys::parse(&strings(&[&spec]), ".").err().unwrap();
                assert!(error.starts_with(&reason(&spec)), "{spec}: {error}");
            }
            let error = KeptKeys::parse(&strings(&[path]), ".").unwrap_err();
            assert!(error.starts_with(&reason(path)), "{path}: {error}");
        }
        // A `,` splits no PATH, so it cannot follow a quoted key there.
        let error = MergeKeys::parse(&strings(&[r#""a",b=f"#]), ".")
            .err()
            .unwrap();
        assert!(error.contains("goes on after the closing one"), "{error}");
        // `--keep` trims nothing.
        for path in [r#""a" "#, r#""a" .b"#] {
            let error = KeptKeys::parse(&strings(&[path]), ".").unwrap_err();
            assert!(error.contains("goes on after the closing one"), "{error}");
        }
        assert_eq!(
            KeptKeys::parse(&strings(&[r#"x. "a""#]), "."),
            Ok(KeptKeys(vec![keys(&["x", r#" "a""#])]))
        );
    }

    /// A key path `--diff` or a warning prints, given to `--keep` or as a
    /// `--merge-key` PATH or FIELD, names the keys it was printed for.
    #[test]
    fn a_printed_path_reads_back_as_its_keys() {
        let awkward = [
            "a",
            "",
            " ",
            " a ",
            "a b",
            "a.b",
            "a:b",
            "a/b",
            ".",
            "a=b",
            "=",
            "a,b",
            ",",
            "\"",
            "\"a\"",
            "a\"b",
            "'",
            "a\\",
            "\\\"",
            "\t",
            "\n",
            "\u{1b}",
            "\u{7f}",
            "\u{85}",
            "\u{a0}",
            "\u{3000}",
            "\u{202e}",
            "\u{301}",
            "a\u{301}",
            "\u{e9}",
            "\u{1f600}",
            "\u{e0001}",
            "<root>",
            "[b]",
            "a[0]",
            "[n=\"a\"]",
            "@id",
            "#text",
            "-a",
        ];
        for sep in [".", ":", "/"] {
            let mut checked = 0;
            for (first, last) in awkward
                .iter()
                .flat_map(|first| awkward.iter().map(move |last| (first, last)))
            {
                for path in [keys(&[first]), keys(&[first, "x", last])] {
                    let warned = path
                        .iter()
                        .cloned()
                        .map(Step::Key)
                        .collect::<DiagnosticPath>()
                        .render(sep);
                    let document = path
                        .iter()
                        .rfold(json!(1), |inner, key| json!({key: inner}));
                    let diff = n(json!({})).diff(&n(document), sep).to_string();
                    let listed = diff
                        .strip_prefix("+ ")
                        .and_then(|line| line.strip_suffix(" = 1\n"))
                        .unwrap();
                    let field = path.to_vec();
                    let (candidates, _) =
                        parsed(&[&render_fields(&[field.clone(), field.clone()], sep)], sep);
                    assert_eq!(candidates, [path.clone(), path.clone()], "{path:?}");
                    let selector = render_selector(&field, 1, sep);
                    let in_selector = selector
                        .strip_prefix('[')
                        .and_then(|rest| rest.strip_suffix("=1]"))
                        .unwrap();
                    let (candidates, _) = parsed(&[in_selector], sep);
                    assert_eq!(candidates, std::slice::from_ref(&path), "{selector}");
                    for shown in [warned.as_str(), listed] {
                        assert_eq!(
                            KeptKeys::parse(&strings(&[shown]), sep),
                            Ok(KeptKeys(vec![path.clone()])),
                            "{shown}"
                        );
                        let (_, scoped) = parsed(&[&format!("{shown}=id")], sep);
                        assert_eq!(
                            scoped,
                            HashMap::from([(path.to_vec(), fields(&["id"]))]),
                            "{shown}"
                        );
                        checked += 1;
                    }
                }
            }
            assert_eq!(checked, awkward.len() * awkward.len() * 4);
        }
    }

    #[test]
    fn a_field_splits_on_the_format_separator() {
        let (global, scoped) = parsed(&["meta.name, a . b .c,id", "l=x.y,z"], ".");
        assert_eq!(
            global,
            [
                keys(&["meta", "name"]),
                keys(&["a", "b", "c"]),
                keys(&["id"])
            ]
        );
        assert_eq!(
            scoped,
            HashMap::from([(strings(&["l"]), vec![keys(&["x", "y"]), keys(&["z"])])])
        );
        // Neither the other format's separator nor one in quotes is a split.
        let (dotted, _) = parsed(&["meta.name"], ":");
        assert_eq!(dotted, [keys(&["meta.name"])]);
        let (quoted, _) = parsed(&[r#"meta."a.b,c=d".id , "x.y",z"#], ".");
        assert_eq!(
            quoted,
            [
                keys(&["meta", "a.b,c=d", "id"]),
                keys(&["x.y"]),
                keys(&["z"])
            ]
        );
    }

    #[test]
    fn repeated_specs_extend_the_same_rule() {
        let (global, scoped) = parsed(&["servers=name", "id", "servers=id", "key"], ".");
        assert_eq!(global, fields(&["id", "key"]));
        assert_eq!(
            scoped,
            HashMap::from([(strings(&["servers"]), fields(&["name", "id"]))])
        );
    }
}

mod paths {
    use super::*;

    #[test]
    fn get_path_reads_nested_and_misses() {
        let v = n(json!({"a":{"b":7}}));
        assert_eq!(v.get_path(&keys(&["a", "b"])), Some(&n(json!(7))));
        assert_eq!(v.get_path(&keys(&["a", "x"])), None);
        assert_eq!(v.get_path(&keys(&["nope"])), None);
    }

    #[test]
    fn a_prune_keeps_the_survivors_order_in_every_map() {
        let held = json!({"z": 1, "a": {"y": 1, "b": 2, "x": 3, "c": 4}, "m": 2, "b": 3, "k": 4});
        let kept = json!({"a": {"y": 1, "x": 3}, "b": 3, "k": 4});
        let (result, _) = reconciled_with(held.clone(), kept, Some(held), &Options::default());
        let order = |map: &Value| map.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(order(&result), ["a", "b", "k"]);
        assert_eq!(order(&result["a"]), ["y", "x"]);
    }
}

mod kept_keys {
    use super::*;

    fn parse(paths: &[&str], sep: &str) -> Result<KeptKeys, String> {
        let paths: Vec<String> = paths.iter().map(ToString::to_string).collect();
        KeptKeys::parse(&paths, sep)
    }

    /// The JSON result of reconciling with `kept` as `--keep` paths.
    fn keeping(kept: &[&str], target: Value, desired: Value, base: Value) -> Value {
        let opts = Options {
            kept_keys: parse(kept, ".").unwrap(),
            ..options(&["name"])
        };
        reconciled_with(target, desired, Some(base), &opts).0
    }

    #[test]
    fn a_kept_key_stays_and_its_siblings_are_pruned() {
        assert_eq!(
            keeping(
                &["ui.theme"],
                json!({"ui": {"theme": "dark", "font": 2}, "port": 1, "app": true}),
                json!({}),
                json!({"ui": {"theme": "dark", "font": 2}, "port": 1}),
            ),
            json!({"ui": {"theme": "dark"}, "app": true})
        );
    }

    #[test]
    fn a_kept_object_keeps_its_whole_subtree() {
        let held =
            json!({"users": {"admin": {"role": "owner", "tags": ["a"], "empty": {}}, "guest": 1}});
        assert_eq!(
            keeping(&["users.admin"], held.clone(), json!({}), held),
            json!({"users": {"admin": {"role": "owner", "tags": ["a"], "empty": {}}}})
        );
    }

    #[test]
    fn a_kept_object_the_app_emptied_holds_its_parent() {
        assert_eq!(
            keeping(
                &["users.admin"],
                json!({"users": {"admin": {}, "guest": 1}}),
                json!({}),
                json!({"users": {"admin": {"role": 1}, "guest": 1}}),
            ),
            json!({"users": {"admin": {}}})
        );
    }

    /// A key that only starts with a kept one's name is another key.
    #[test]
    fn a_kept_key_covers_whole_keys_only() {
        assert_eq!(
            keeping(
                &["ui.theme"],
                json!({"ui": {"theme2": 1}, "ui.theme": 2}),
                json!({}),
                json!({"ui": {"theme2": 1}, "ui.theme": 2}),
            ),
            json!({})
        );
    }

    /// [`keeping`]'s result, and the array each warning is about.
    fn keeping_warned(
        kept: &[&str],
        target: Value,
        desired: Value,
        base: Value,
    ) -> (Value, Vec<String>) {
        let opts = Options {
            kept_keys: parse(kept, ".").unwrap(),
            ..options(&["name"])
        };
        let (result, warnings) = reconciled_with(target, desired, Some(base), &opts);
        (result, warnings.iter().map(|w| w.render(".")).collect())
    }

    /// An array's elements have no key to tell the kept one by, so none is pruned,
    /// whether DESIRED still holds the array, by value or by merge key, or dropped it.
    #[test]
    fn a_path_running_into_an_array_keeps_all_of_it_and_warns() {
        let path = r#""a.b".list.x"#;
        let warning = r#"--keep `"a.b".list.x` runs into the array `"a.b".list`, whose elements a PATH cannot name, so nothing in that array is pruned"#;
        for (held, desired, merged) in [
            (
                json!([{"x": 1, "y": 1}, 2]),
                json!([2]),
                json!([{"x": 1, "y": 1}, 2]),
            ),
            (
                json!([{"name": "a", "x": 1, "y": 1}, {"name": "b"}]),
                json!([{"name": "a", "y": 1}]),
                json!([{"name": "a", "x": 1, "y": 1}, {"name": "b"}]),
            ),
        ] {
            let held = json!({"a.b": {"list": held, "other": [1]}});
            assert_eq!(
                keeping_warned(
                    &[path],
                    held.clone(),
                    json!({"a.b": {"list": desired}}),
                    held.clone()
                ),
                (json!({"a.b": {"list": merged}}), vec![warning.to_string()])
            );
            assert_eq!(
                keeping_warned(&[path], held.clone(), json!({}), held.clone()),
                (
                    json!({"a.b": {"list": held["a.b"]["list"]}}),
                    vec![warning.to_string()]
                )
            );
        }
    }

    /// Nothing there was going to be pruned: the array is the app's alone, or BASE's,
    /// DESIRED still holds all of it or replaces it, the user changed it, a path names
    /// the array itself, or the run prunes nothing.
    #[test]
    fn a_path_is_warned_about_only_where_it_stops_a_prune() {
        let held = json!({"list": [{"x": 1}], "a": 1});
        let kept = json!({"list": [{"x": 1}]});
        for (paths, target, desired, base, result) in [
            (&["list.x"][..], &held, json!({}), &json!({"a": 1}), &kept),
            (
                &["list.x"],
                &json!({"list": {"x": 1}}),
                json!({}),
                &held,
                &json!({"list": {"x": 1}}),
            ),
            (&["list.x"], &held, held.clone(), &held, &held),
            (
                &["list.x"],
                &kept,
                json!({"list": {"y": 1}}),
                &kept,
                &json!({"list": {"y": 1}}),
            ),
            (
                &["list.x"],
                &json!({"list": [{"x": 2}]}),
                json!({}),
                &kept,
                &json!({"list": [{"x": 2}]}),
            ),
            (&["list"], &held, json!({}), &held, &kept),
            (&["list", "list.x"], &held, json!({}), &held, &kept),
        ] {
            assert_eq!(
                keeping_warned(paths, target.clone(), desired.clone(), base.clone()),
                (result.clone(), vec![]),
                "{paths:?} of {target} with {desired} and {base}"
            );
        }
        let opts = Options {
            prune: false,
            kept_keys: parse(&["list.x"], ".").unwrap(),
            ..options(&[])
        };
        let (_, warnings) = reconciled_with(held.clone(), json!({}), Some(held), &opts);
        assert!(warnings.is_empty());
    }

    #[test]
    fn each_path_that_stops_a_prune_is_warned_about_once() {
        let held = json!({"a": [1], "b": [1], "c": [1]});
        let (result, warnings) = keeping_warned(
            &["a.x", "b.x", "a.x", "a.y", "c.x"],
            held.clone(),
            json!({"c": [1]}),
            held.clone(),
        );
        assert_eq!(result, held);
        let named: Vec<&str> = warnings
            .iter()
            .filter_map(|warning| warning.split('`').nth(1))
            .collect();
        assert_eq!(named, ["a.x", "b.x", "a.y"]);
    }

    /// The path names nothing in BASE, and the leaf above it is pruned as ever.
    #[test]
    fn a_path_below_a_leaf_keeps_nothing() {
        assert_eq!(
            keeping(&["a.b"], json!({"a": 1}), json!({}), json!({"a": 1})),
            json!({})
        );
    }

    #[test]
    fn a_kept_key_desired_still_sets_is_set() {
        assert_eq!(
            keeping(&["a"], json!({"a": 1}), json!({"a": 2}), json!({"a": 1})),
            json!({"a": 2})
        );
    }

    #[test]
    fn a_kept_array_loses_no_element_or_record() {
        let held = json!({
            "kept": [1, 2],
            "pruned": [1, 2],
            "records": [{"name": "a", "x": 1, "y": 2}, {"name": "b"}],
        });
        assert_eq!(
            keeping(
                &["kept", "records"],
                held.clone(),
                json!({"kept": [1], "pruned": [1], "records": [{"name": "a", "x": 1}]}),
                held,
            ),
            json!({
                "kept": [1, 2],
                "pruned": [1],
                "records": [{"name": "a", "x": 1, "y": 2}, {"name": "b"}],
            })
        );
    }

    /// A record's own fields are not paths from the document root.
    #[test]
    fn a_kept_key_is_not_looked_for_inside_a_record() {
        assert_eq!(
            keeping(
                &["port"],
                json!({"port": 1, "servers": [{"name": "a", "port": 1}]}),
                json!({"servers": [{"name": "a"}]}),
                json!({"port": 1, "servers": [{"name": "a", "port": 1}]}),
            ),
            json!({"port": 1, "servers": [{"name": "a"}]})
        );
    }

    #[test]
    fn paths_split_at_the_separator_and_keep_each_key_as_written() {
        assert_eq!(
            parse(&["a.b", " x .y=1"], "."),
            Ok(KeptKeys(vec![keys(&["a", "b"]), keys(&[" x ", "y=1"])]))
        );
        assert_eq!(
            parse(&["a.b:c"], ":"),
            Ok(KeptKeys(vec![keys(&["a.b", "c"])]))
        );
        assert_eq!(parse(&[], "."), Ok(KeptKeys::default()));
        assert_eq!(
            parse(&[r#" x."a.b"."""#], "."),
            Ok(KeptKeys(vec![keys(&[" x", "a.b", ""])]))
        );
    }

    #[test]
    fn a_path_that_names_no_key_is_refused() {
        assert!(parse(&["a", ""], ".")
            .unwrap_err()
            .contains("PATH is empty"));
        for path in [".", ".a", "a.", "a..b"] {
            let error = parse(&["a", path], ".").unwrap_err();
            assert!(error.contains(&format!("{path:?}")), "{error}");
            assert!(
                error.contains(r#"empty key; a key that is empty or holds `.` is written in double quotes (`""`, `"a.b"`)"#),
                "{error}"
            );
        }
    }
}

mod repeats {
    use super::*;
    use std::fmt;

    type List = [Node<JsonLeaf>];

    fn list(elements: Value) -> Vec<Node<JsonLeaf>> {
        match n(elements) {
            Node::Array(elements) => elements,
            other => panic!("not a list: {other}"),
        }
    }

    /// Every list of up to `longest` of `elements`, repeats included.
    fn lists(elements: Value, longest: usize) -> Vec<Vec<Node<JsonLeaf>>> {
        let elements = list(elements);
        let mut all = vec![Vec::new()];
        let mut shorter = 0;
        while all[shorter].len() < longest {
            for element in &elements {
                all.push([&all[shorter][..], std::slice::from_ref(element)].concat());
            }
            shorter += 1;
        }
        all
    }

    fn count(list: &List, element: &Node<JsonLeaf>) -> usize {
        list.iter().filter(|held| *held == element).count()
    }

    /// The list a run leaves, and its warnings about repeats.
    fn run(
        target: &List,
        desired: &List,
        base: Option<&List>,
        opts: &Options,
    ) -> (Vec<Node<JsonLeaf>>, Vec<String>) {
        let document = |list: &List| {
            let entry = ("l".to_string(), Node::Array(list.to_vec()));
            Node::Map([entry].into_iter().collect())
        };
        let (result, warnings) = reconcile(
            &document(target),
            &document(desired),
            base.map(document).as_ref(),
            opts,
        );
        let Some(Node::Array(list)) = result.get_path(&keys(&["l"])) else {
            panic!("no longer a list: {result}");
        };
        let repeats = warnings
            .iter()
            .filter(|warning| matches!(warning.kind, WarningKind::DuplicateCollapsed { .. }))
            .map(|warning| warning.render("."))
            .collect();
        (list.clone(), repeats)
    }

    /// The three inputs, for a failure's message, written only then.
    fn shown<'a>(
        target: &'a List,
        desired: &'a List,
        base: Option<&'a List>,
    ) -> impl fmt::Display + 'a {
        let json = |list: &List| Node::Array(list.to_vec()).to_string();
        fmt::from_fn(move |f| {
            let base = base.map(json);
            write!(
                f,
                "target {}, desired {}, base {base:?}",
                json(target),
                json(desired)
            )
        })
    }

    /// Fails unless a second run changes nothing, whether BASE is the same or has
    /// moved on to DESIRED.
    fn assert_settled(
        result: &List,
        desired: &List,
        base: Option<&List>,
        opts: &Options,
        case: &dyn fmt::Display,
    ) {
        for next_base in [base, Some(desired)] {
            let (again, _) = run(result, desired, next_base, opts);
            assert_eq!(
                again, result,
                "{case}: changed again with BASE {next_base:?}"
            );
        }
    }

    #[test]
    fn a_list_only_one_side_changed_is_taken_from_it_as_it_stands() {
        let elements = list(json!([0, 1, 2]));
        let lists = lists(json!([0, 1, 2]), 3);
        let no_prune = Options {
            prune: false,
            ..Options::default()
        };
        let mut compared = 0;
        for target in &lists {
            for desired in &lists {
                for base in lists.iter().map(|base| Some(&base[..])).chain([None]) {
                    let case = shown(target, desired, base);
                    let applied = base.unwrap_or_default();
                    // Which value is which makes no difference, so take the inputs that
                    // first hold them in order.
                    let mut first_held: Vec<&Node<JsonLeaf>> = Vec::new();
                    for element in target.iter().chain(desired).chain(applied) {
                        if !first_held.contains(&element) {
                            first_held.push(element);
                        }
                    }
                    if first_held != elements[..first_held.len()].iter().collect::<Vec<_>>() {
                        continue;
                    }

                    let (result, repeats) = run(target, desired, base, &Options::default());
                    // An app's list that is BASE's without its repeats is what an earlier
                    // version left of it.
                    let mut once: Vec<Node<JsonLeaf>> = Vec::new();
                    for element in applied {
                        if !once.contains(element) {
                            once.push(element.clone());
                        }
                    }
                    let expected = if target == applied || *target == once {
                        Some(desired)
                    } else if desired == applied {
                        Some(target)
                    } else {
                        None
                    };
                    if let Some(expected) = expected {
                        assert_eq!(&result, expected, "{case}");
                        assert_eq!(repeats, Vec::<String>::new(), "{case}");
                    }
                    let lost = target.iter().any(|element| {
                        let removed =
                            count(applied, element).saturating_sub(count(desired, element));
                        count(target, element) > count(&result, element) + removed
                    });
                    let warned = repeats.iter().any(|warning| warning.contains("in TARGET"));
                    assert!(warned || !lost, "{case}: {result:?}");
                    assert_settled(&result, desired, base, &Options::default(), &case);

                    let (kept, repeats) = run(target, desired, base, &no_prune);
                    let lost = target
                        .iter()
                        .any(|element| count(&kept, element) < count(target, element));
                    assert_eq!(
                        lost,
                        repeats.iter().any(|r| r.contains("in TARGET")),
                        "{case}"
                    );
                    assert_settled(
                        &kept,
                        desired,
                        base,
                        &no_prune,
                        &format_args!("{case}, no prune"),
                    );
                    compared += 1;
                }
            }
        }
        assert_eq!(compared, 10_974);
    }

    // `x` stands for a field the app added to a record.
    #[test]
    fn records_sharing_a_key_settle_in_one_run() {
        let records = json!([
            {"id": "a", "v": 1},
            {"id": "a", "v": 2},
            {"id": "a", "v": 1, "x": 1},
            {"id": "a"},
            {"id": "b", "v": 1},
        ]);
        let lists = lists(records, 3);
        let mut opts = options(&["id"]);
        let mut compared = 0;
        // Coprime strides walk the three inputs through a sample of the combinations.
        for i in 0..15_000 {
            let [target, desired] = [
                &lists[i * 7 % lists.len()],
                &lists[i * 31 / 7 % lists.len()],
            ];
            let base = &lists[i * 13 / 11 % lists.len()];
            opts.prune = i % 4 != 0;
            let case = shown(target, desired, Some(base));
            let (result, _) = run(target, desired, Some(base), &opts);
            assert_settled(&result, desired, Some(base), &opts, &case);
            compared += 1;
        }
        assert_eq!(compared, 15_000);
    }

    #[test]
    fn a_list_an_earlier_version_cut_is_not_the_apps_change() {
        let settled = |target: Value, desired: Value, base: Value, merge_keys: &[&str]| {
            let opts = options(merge_keys);
            let (result, warnings) = reconciled_with(target, desired.clone(), Some(base), &opts);
            let warnings: Vec<String> = warnings.iter().map(|w| w.render(".")).collect();
            assert_eq!(warnings, Vec::<String>::new());
            let (again, _) = reconciled_with(result.clone(), desired.clone(), Some(desired), &opts);
            assert_eq!(again, result);
            result
        };
        let zeros = json!({"l": [0, 0, 0]});
        assert_eq!(
            settled(
                json!({"l": [0]}),
                json!({"l": [0, 0, 0]}),
                zeros.clone(),
                &[]
            ),
            zeros
        );
        assert_eq!(
            settled(
                json!({"l": [0]}),
                json!({"l": [0, 0, 1]}),
                zeros.clone(),
                &[]
            ),
            json!({"l": [0, 0, 1]})
        );
        assert_eq!(
            settled(json!({"l": [0]}), json!({}), zeros.clone(), &[]),
            json!({})
        );
        assert_eq!(
            settled(json!({"l": [0]}), json!({"l": []}), zeros, &[]),
            json!({"l": []})
        );

        let two = json!({"l": [{"id": 1, "v": 1, "rgb": [0, 0]}, {"id": 1, "v": 2}]});
        let plain = json!({"l": [{"id": 1, "v": 1}, {"id": 1, "v": 2}]});
        for (applied, cut) in [
            (&two, json!({"l": [{"id": 1, "v": 1, "rgb": [0]}]})),
            (&plain, json!({"l": [{"id": 1, "v": 1}]})),
        ] {
            let after =
                |desired: &Value| settled(cut.clone(), desired.clone(), applied.clone(), &["id"]);
            assert_eq!(after(applied), *applied);
            assert_eq!(after(&json!({})), json!({}));
            assert_eq!(after(&json!({"l": []})), json!({"l": []}));
            assert_eq!(
                after(&json!({"l": [{"id": 1, "v": 2}]}))["l"][0]["v"],
                json!(2)
            );
        }
        assert_eq!(
            settled(
                json!({"l": [{"id": 1, "v": 1, "rgb": [0, 0], "token": "t"}]}),
                two.clone(),
                two.clone(),
                &["id"]
            ),
            json!({"l": [{"id": 1, "v": 1, "rgb": [0, 0], "token": "t"}, {"id": 1, "v": 2}]})
        );
        let other = json!({"l": [{"id": 2, "rgb": [1, 1]}]});
        assert_eq!(
            settled(
                json!({"l": [{"id": 2, "rgb": [1]}]}),
                json!({"l": []}),
                other,
                &["id"]
            ),
            json!({"l": []})
        );
    }

    #[test]
    fn a_record_an_earlier_version_cut_is_written_whole_without_a_prune_too() {
        let applied = list(json!([{"id": 1, "rgb": [0, 0]}, {"id": 1, "v": 2}]));
        let cut = list(json!([{"id": 1, "rgb": [0]}]));
        let no_prune = Options {
            prune: false,
            ..options(&["id"])
        };
        let (result, _) = run(&cut, &applied, Some(&applied), &no_prune);
        assert_eq!(result, applied);

        let changed = list(json!([{"id": 1, "v": 3}, {"id": 1, "v": 2}]));
        let (result, _) = run(&cut, &changed, Some(&applied), &no_prune);
        assert!(result.contains(&cut[0]), "{result:?}");
    }

    #[test]
    fn a_list_an_earlier_version_cut_gets_its_repeats_back_without_a_prune_too() {
        let no_prune = Options {
            prune: false,
            ..Options::default()
        };
        let (result, repeats) = run(
            &list(json!([0, 1])),
            &list(json!([0, 0])),
            Some(&list(json!([0, 0, 1]))),
            &no_prune,
        );
        assert_eq!(result, list(json!([0, 1, 0])));
        assert_eq!(repeats, Vec::<String>::new());
    }

    #[test]
    fn a_lone_record_the_app_extended_inside_an_array_still_counts_as_the_one_applied() {
        let applied = list(json!([{"id": 1, "rgb": [1, 2]}, {"id": 1, "v": 2}]));
        let (result, _) = run(
            &list(json!([{"id": 1, "rgb": [1, 2, 3]}])),
            &applied,
            Some(&applied),
            &options(&["id"]),
        );
        assert_eq!(
            result,
            list(json!([{"id": 1, "rgb": [1, 2, 3]}, {"id": 1, "v": 2}]))
        );
    }

    #[test]
    fn records_under_a_key_desired_dropped_go_without_a_warning_while_they_are_bases() {
        let applied = json!([{"id": 1, "v": 1}, {"id": 1, "v": 2}]);
        let (result, repeats) = run(
            &list(json!([{"id": 1, "v": 1}, {"id": 1, "v": 2}, {"id": 3}])),
            &list(json!([{"id": 2}])),
            Some(&list(applied)),
            &options(&["id"]),
        );
        assert_eq!(result, list(json!([{"id": 3}, {"id": 2}])));
        assert_eq!(repeats, Vec::<String>::new());
    }

    #[test]
    fn an_app_record_warns_only_where_it_may_be_the_one_added() {
        // The app extended `a`, which is still declared, and `n` is new: no doubt.
        let extended = with_tokens(&["a"])[0].clone();
        let target = json!([extended, {"type": "ssh", "host": "b"}]);
        let both = declared(&["a", "b"]);
        assert_eq!(tokens(&target, &declared(&["a", "b", "n"]), &both).1, 0);
        // It may be `n` where DESIRED replaced one with it, though TARGET lacks a
        // declared one as well.
        let three = declared(&["a", "b", "c"]);
        assert_eq!(tokens(&target, &declared(&["a", "b", "n"]), &three).1, 1);
        // Nor is there doubt where the app wrote nothing.
        let (target, desired) = (declared(&["a", "b"]), declared(&["a", "b", "n"]));
        assert_eq!(tokens(&target, &desired, &three).1, 0);
    }

    #[test]
    fn a_plain_record_and_one_that_holds_it_are_two() {
        let declared = json!([{"id": 1, "v": 1}, {"id": 1}]);
        let (result, _) = run(
            &list(json!([{"id": 1, "v": 1}])),
            &list(declared.clone()),
            Some(&list(declared.clone())),
            &options(&["id"]),
        );
        assert_eq!(result, list(declared));
    }

    #[test]
    fn a_key_desired_holds_once_is_one_record() {
        // What a run that matched by value left: the app's record beside DESIRED's.
        let left =
            json!([{"id": "a", "v": 1, "x": 1}, {"id": "a", "v": 2}, {"id": "b"}, {"id": "b"}]);
        let declared = json!([{"id": "a", "v": 2}]);
        for base in [Some(json!({"l": declared})), None] {
            let (result, warnings) = reconciled_with(
                json!({"l": left}),
                json!({"l": declared}),
                base,
                &options(&["id"]),
            );
            assert_eq!(
                result,
                json!({"l": [{"id": "a", "v": 2, "x": 1}, {"id": "b"}, {"id": "b"}]})
            );
            let warnings: Vec<String> = warnings.iter().map(|w| w.render(".")).collect();
            assert_eq!(
                warnings,
                [
                    "array `l` in TARGET holds [id=\"a\"] 2 times; DESIRED holds one record under \
                  that key, so the merge keeps the first and drops the rest"
                ]
            );
        }
    }

    /// `app` marks a record the app edited, each its own way, so BASE never holds it.
    #[test]
    fn no_record_the_app_edited_is_lost_without_a_warning() {
        let lists = lists(json!([{"id": "a"}, {"id": "a", "v": 1}, {"id": "b"}]), 3);
        let opts = options(&["id"]);
        let (mut compared, mut lost) = (0, 0);
        for i in 0..lists.len().pow(3) {
            let [target, desired, base] =
                [i, i / lists.len(), i / lists.len().pow(2)].map(|i| &lists[i % lists.len()]);
            // Every other record of TARGET's is as it was applied.
            let mut target = target.clone();
            for (place, record) in target.iter_mut().enumerate().skip(i % 2).step_by(2) {
                if let Node::Map(fields) = record {
                    fields.insert("app".to_string(), n(json!(place)));
                }
            }
            let (result, repeats) = run(&target, desired, Some(base), &opts);
            let marks = |list: &List| -> Vec<String> {
                let mark = |record: &Node<JsonLeaf>| record.get_path(&keys(&["app"])).cloned();
                list.iter()
                    .filter_map(mark)
                    .map(|mark| mark.to_string())
                    .collect()
            };
            let kept = marks(&result);
            if marks(&target).iter().any(|mark| !kept.contains(mark)) {
                lost += 1;
                assert!(
                    repeats.iter().any(|warning| warning.contains("in TARGET")),
                    "{}: {:?}",
                    shown(&target, desired, Some(base)),
                    Node::Array(result).to_string()
                );
            }
            compared += 1;
        }
        assert_eq!(compared, 64_000);
        assert!(lost > 0);
    }

    #[test]
    fn a_dropped_record_the_app_edited_is_reported_though_desired_dropped_one_too() {
        let (result, repeats) = run(
            &list(json!([{"id": 1, "v": 1}, {"id": 1, "v": 2, "app": 9}])),
            &list(json!([{"id": 1, "v": 1}])),
            Some(&list(json!([{"id": 1, "v": 1}, {"id": 1, "v": 2}]))),
            &options(&["id"]),
        );
        assert_eq!(result, list(json!([{"id": 1, "v": 1}])));
        assert_eq!(repeats.len(), 1, "{repeats:?}");
    }

    #[test]
    fn a_record_the_app_added_under_a_key_stays_beside_the_one_desired_adds() {
        let (result, repeats) = run(
            &list(json!([{"id": 1}, {"id": 1, "app": "x"}])),
            &list(json!([{"id": 1}, {"id": 1, "z": 3}, {"id": 2}])),
            Some(&list(json!([{"id": 1}]))),
            &options(&["id"]),
        );
        assert_eq!(
            result,
            list(json!([{"id": 1}, {"id": 1, "app": "x"}, {"id": 1, "z": 3}, {"id": 2}]))
        );
        assert_eq!(repeats, Vec::<String>::new());
    }

    /// How many of a run's warnings are about records that match none.
    fn unmatched(warnings: &[Warning<JsonLeaf>]) -> usize {
        let about = |w: &&Warning<JsonLeaf>| matches!(w.kind, WarningKind::UnmatchedRecords { .. });
        warnings.iter().filter(about).count()
    }

    /// The host and the app's token of each record of the list a run leaves, and how many
    /// keys it warned about, under `--merge-key type`. A host stands for a declared record.
    fn tokens(target: &Value, desired: &Value, base: &Value) -> (Vec<(String, String)>, usize) {
        let document = |list: &Value| json!({"l": list});
        let (result, warnings) = reconciled_with(
            document(target),
            document(desired),
            Some(document(base)),
            &options(&["type"]),
        );
        let text = |record: &Value, field: &str| record[field].as_str().unwrap_or("").to_owned();
        let records = result["l"].as_array().unwrap();
        let tokens = records.iter().map(|r| (text(r, "host"), text(r, "token")));
        (tokens.collect(), unmatched(&warnings))
    }

    fn declared(hosts: &[&str]) -> Value {
        hosts
            .iter()
            .map(|host| json!({"type": "ssh", "host": host}))
            .collect()
    }

    /// `hosts` as the app holds them, each with a token named for its host.
    fn with_tokens(hosts: &[&str]) -> Value {
        hosts
            .iter()
            .map(|host| json!({"type": "ssh", "host": host, "token": format!("of {host}")}))
            .collect()
    }

    /// Every list of up to three of `hosts`, none twice.
    fn host_lists<'a>(hosts: &[&'a str]) -> Vec<Vec<&'a str>> {
        let mut all: Vec<Vec<&str>> = vec![Vec::new()];
        for longer in 0..3 {
            for i in 0..all.len() {
                if all[i].len() == longer {
                    for host in hosts
                        .iter()
                        .filter(|host| !all[i].contains(host))
                        .copied()
                        .collect::<Vec<_>>()
                    {
                        all.push([&all[i][..], &[host]].concat());
                    }
                }
            }
        }
        all
    }

    #[test]
    fn no_token_ends_up_with_another_record() {
        let lists = host_lists(&["a", "b", "c", "n"]);
        let (mut compared, mut warned) = (0, 0);
        for target in &lists {
            for desired in lists.iter().filter(|desired| desired.len() > 1) {
                for base in &lists {
                    let (records, warnings) =
                        tokens(&with_tokens(target), &declared(desired), &declared(base));
                    let case = || format!("target {target:?}, desired {desired:?}, base {base:?}");
                    for (host, token) in &records {
                        let own = token.is_empty() || *token == format!("of {host}");
                        assert!(own, "{}: {records:?}", case());
                    }
                    for host in target.iter() {
                        let kept = (host.to_string(), format!("of {host}"));
                        assert!(records.contains(&kept), "{}: {records:?}", case());
                    }
                    for host in desired {
                        let left_deleted = base.contains(host) && target.len() != 1;
                        assert!(
                            left_deleted || records.iter().any(|(h, _)| h == host),
                            "{}: {records:?}",
                            case()
                        );
                    }
                    warned += warnings;
                    compared += 1;
                }
            }
        }
        assert_eq!(compared, 41 * 36 * 41);
        assert!(warned > 0);
    }

    #[test]
    fn reordering_the_declared_records_moves_no_token() {
        for base in host_lists(&["a", "b", "c"]) {
            for desired in host_lists(&["a", "b", "c"]) {
                if desired.len() != base.len() || desired.iter().any(|host| !base.contains(host)) {
                    continue;
                }
                let (records, warned) =
                    tokens(&with_tokens(&base), &declared(&desired), &declared(&base));
                let expected: Vec<(String, String)> = base
                    .iter()
                    .map(|host| (host.to_string(), format!("of {host}")))
                    .collect();
                assert_eq!((records, warned), (expected, 0), "{base:?} to {desired:?}");
            }
        }
    }

    #[test]
    fn records_under_one_key_are_told_apart_by_what_they_hold() {
        let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter()
                .map(|(h, t)| (h.to_string(), t.to_string()))
                .collect()
        };
        let both = declared(&["a", "b"]);
        // The app put one of its own before them.
        assert_eq!(
            tokens(&with_tokens(&["x", "a", "b"]), &both, &both),
            (pairs(&[("x", "of x"), ("a", "of a"), ("b", "of b")]), 0)
        );
        // It deleted one of three, which stays deleted. One left of several is what an
        // earlier version kept of them, so there the others come back.
        let three = declared(&["a", "b", "c"]);
        assert_eq!(
            tokens(&with_tokens(&["b", "c"]), &three, &three),
            (pairs(&[("b", "of b"), ("c", "of c")]), 0)
        );
        assert_eq!(
            tokens(&with_tokens(&["b"]), &both, &both),
            (pairs(&[("b", "of b"), ("a", "")]), 0)
        );
        // DESIRED added one, or dropped the first of three, which the app had
        // put its token in.
        assert_eq!(
            tokens(
                &with_tokens(&["a", "b"]),
                &declared(&["n", "a", "b"]),
                &both
            ),
            (pairs(&[("a", "of a"), ("b", "of b"), ("n", "")]), 0)
        );
        assert_eq!(
            tokens(
                &with_tokens(&["a", "b", "c"]),
                &declared(&["b", "c"]),
                &declared(&["a", "b", "c"])
            ),
            (pairs(&[("a", "of a"), ("b", "of b"), ("c", "of c")]), 0)
        );
        // It changed one: nothing says that `n` was `b`, so both stay, with a warning.
        assert_eq!(
            tokens(&with_tokens(&["a", "b"]), &declared(&["a", "n"]), &both),
            (pairs(&[("a", "of a"), ("b", "of b"), ("n", "")]), 1)
        );
        // Unless the app wrote nothing in it, and it is still BASE's.
        assert_eq!(
            tokens(&both, &declared(&["a", "n"]), &both),
            (pairs(&[("a", ""), ("n", "")]), 0)
        );
    }

    #[test]
    fn an_unmatched_record_is_reported_by_its_key() {
        let (_, warnings) = reconciled_with(
            json!({"l": with_tokens(&["a", "b"])}),
            json!({"l": declared(&["m", "n"])}),
            None,
            &options(&["type"]),
        );
        let warnings: Vec<String> = warnings.iter().map(|w| w.render(".")).collect();
        assert_eq!(
            warnings,
            [
                "array `l` holds a record [type=\"ssh\"] that matches none of the several DESIRED \
              holds under that key, so it is kept, and DESIRED's is added beside it; remove one \
              if they are the same record"
            ]
        );
    }

    #[test]
    fn records_sharing_a_key_keep_the_fields_the_app_added() {
        let declared = json!([{"id": "a", "v": 1}, {"id": "a", "v": 2}]);
        let (result, warnings) = reconciled_with(
            json!({"l": [{"id": "a", "v": 1, "x": 1}, {"id": "a", "v": 2}]}),
            json!({"l": declared}),
            Some(json!({"l": declared})),
            &options(&["id"]),
        );
        assert_eq!(
            result,
            json!({"l": [{"id": "a", "v": 1, "x": 1}, {"id": "a", "v": 2}]})
        );
        assert!(warnings.is_empty());
    }

    #[test]
    fn an_element_that_stays_keeps_targets_spelling() {
        let parse = |text: &str| Json::parse(text.as_bytes()).unwrap();
        let (result, _) = reconcile(
            &parse(r#"{"l": [0.0, 1.0, 0]}"#),
            &parse(r#"{"l": [0, 0.0, 0, 2]}"#),
            Some(&parse(r#"{"l": [0, 1, 0]}"#)),
            &Options::default(),
        );
        assert_eq!(result.to_string(), r#"{"l":[0.0,0,0,2]}"#);
    }

    #[test]
    fn both_sides_changing_a_list_keep_each_element_once() {
        let (result, repeats) = run(
            &list(json!([0, 0, 0, 5])),
            &list(json!([0, 0, 1])),
            Some(&list(json!([0, 0, 0]))),
            &Options::default(),
        );
        assert_eq!(result, list(json!([0, 5, 1])));
        assert_eq!(repeats.len(), 2, "{repeats:?}");
    }
}
