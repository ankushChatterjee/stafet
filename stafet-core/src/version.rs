//! Versions of an agent's declaration (`docs/06_handoff.md#versions`): the
//! canonical form a digest is taken over, and which version a rollback
//! copies back. Hashing is `stafet-crypto`'s; this is what it hashes.

use serde_json::Value;

/// The canonical bytes of a JSON value: objects with their keys in byte
/// order, no whitespace, arrays in the order given, scalars as
/// `serde_json` writes them. Two values equal as JSON give the same
/// bytes whatever order their fields were written in.
pub fn canonical_json(v: &Value) -> String {
    let mut out = String::new();
    write(v, &mut out);
    out
}

fn write(v: &Value, out: &mut String) {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(k.clone()).to_string());
                out.push(':');
                write(&m[k], out);
            }
            out.push('}');
        }
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(x, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// The version a rollback copies back: `to`, or the one before `current`.
/// It must be one that exists, and not the current one.
pub fn rollback_target(
    current: u64,
    to: Option<u64>,
    exists: impl Fn(u64) -> bool,
) -> Result<u64, String> {
    let target = match to {
        Some(n) => n,
        None if current > 1 => current - 1,
        None => return Err("there is no earlier version to roll back to".into()),
    };
    if target == current {
        return Err(format!("version {current} is the current one"));
    }
    if target == 0 || !exists(target) {
        return Err(format!("there is no version {target}"));
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    #[test]
    fn canonical_form_sorts_keys_at_every_depth_and_keeps_arrays() {
        let a = json!({"b": [3, {"y": 1, "x": 2}], "a": null, "c": "q\"z"});
        assert_eq!(
            canonical_json(&a),
            r#"{"a":null,"b":[3,{"x":2,"y":1}],"c":"q\"z"}"#
        );
        // An array's order is part of the value.
        assert_ne!(
            canonical_json(&json!([1, 2])),
            canonical_json(&json!([2, 1]))
        );
    }

    fn arb() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::from),
            any::<i64>().prop_map(Value::from),
            "[a-z\"\\\\ ]{0,6}".prop_map(Value::from),
        ];
        leaf.prop_recursive(3, 24, 4, |inner| {
            prop_oneof![
                proptest::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
                proptest::collection::vec(("[a-z]{1,3}", inner), 0..4)
                    .prop_map(|kv| Value::Object(kv.into_iter().collect())),
            ]
        })
    }

    /// The same value with every object's fields written in reverse.
    fn reversed(v: &Value) -> Value {
        match v {
            Value::Object(m) => {
                let mut out = serde_json::Map::new();
                for (k, x) in m.iter().rev() {
                    out.insert(k.clone(), reversed(x));
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.iter().map(reversed).collect()),
            x => x.clone(),
        }
    }

    proptest! {
        #[test]
        fn canonical_bytes_do_not_depend_on_field_order_and_parse_back(v in arb()) {
            let c = canonical_json(&v);
            prop_assert_eq!(&c, &canonical_json(&reversed(&v)));
            let back: Value = serde_json::from_str(&c).unwrap();
            prop_assert_eq!(back, v);
        }

        #[test]
        fn a_rollback_names_an_earlier_existing_version_never_the_current(
            current in 1u64..20,
            to in proptest::option::of(0u64..25),
            have in 1u64..25,
        ) {
            // Versions 1..=have exist (current is one of them or not: the rule does not care).
            match rollback_target(current, to, |n| n <= have) {
                Ok(t) => {
                    prop_assert!(t != current && t >= 1 && t <= have);
                    prop_assert_eq!(t, to.unwrap_or(current - 1));
                }
                Err(_) => {
                    let t = to.unwrap_or(current.saturating_sub(1));
                    prop_assert!(t == current || t == 0 || t > have);
                }
            }
        }
    }

    #[test]
    fn the_default_target_is_the_previous_version() {
        assert_eq!(rollback_target(3, None, |_| true), Ok(2));
        assert!(rollback_target(1, None, |_| true).is_err());
        assert!(rollback_target(3, Some(3), |_| true).is_err());
        assert!(rollback_target(3, Some(9), |n| n <= 3).is_err());
        assert_eq!(rollback_target(3, Some(1), |n| n <= 3), Ok(1));
    }
}
