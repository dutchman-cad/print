//! Optional-field mutations shared by unit and integration fixtures.
use serde_json::Value;

/// Mutate exactly one optional leaf in an otherwise valid synthetic response.
pub fn optional(mut value: Value, change: &Option<(String, Option<Value>)>) -> Value {
    if let Some((pointer, replacement)) = change {
        let (parent, key) = pointer.rsplit_once('/').unwrap();
        if let Some(object) = value.pointer_mut(parent).and_then(Value::as_object_mut) {
            if let Some(replacement) = replacement {
                object.insert(key.into(), replacement.clone());
            } else {
                object.remove(key);
            }
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::optional;
    use serde_json::json;

    #[test]
    fn optional_leaf_can_be_replaced_or_removed() {
        let original = json!({"status":{"progress":0.5,"state":"printing"}});
        let replaced = optional(
            original.clone(),
            &Some(("/status/progress".into(), Some(json!("unknown")))),
        );
        assert_eq!(
            replaced,
            json!({"status":{"progress":"unknown","state":"printing"}})
        );
        let removed = optional(original, &Some(("/status/progress".into(), None)));
        assert_eq!(removed, json!({"status":{"state":"printing"}}));
    }

    #[test]
    fn absent_change_or_parent_preserves_response() {
        let original = json!({"status":{"state":"printing"}});
        assert_eq!(optional(original.clone(), &None), original);
        assert_eq!(
            optional(original.clone(), &Some(("/missing/progress".into(), None))),
            original,
        );
    }
}
