use std::collections::BTreeMap;

use serde_json::Value;

use crate::error::ApiError;

/// The `filters` query parameter: for each key, the values asked for.
///
/// Clients send `{"label":["a=b"]}`. Clients older than API 1.22, and some libraries still, send
/// `{"label":{"a=b":true}}`. Both parse to the same thing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filters {
    fields: BTreeMap<String, Vec<String>>,
}

impl Filters {
    /// Reads the JSON text of the parameter. The empty string is no filters.
    ///
    /// # Errors
    /// A 400 when the text is not a JSON object of lists of strings or of maps.
    pub fn parse(json: &str) -> Result<Self, ApiError> {
        if json.trim().is_empty() {
            return Ok(Self::default());
        }
        let bad = |why: &str| ApiError::bad_request(format!("invalid filter: {why}"));
        let value: Value = serde_json::from_str(json).map_err(|e| bad(&e.to_string()))?;
        let Value::Object(map) = value else {
            return Err(bad("expected a JSON object"));
        };
        let mut fields = BTreeMap::new();
        for (key, values) in map {
            let list = match values {
                Value::Array(items) => items
                    .into_iter()
                    .map(|v| match v {
                        Value::String(s) => Ok(s),
                        _ => Err(bad("values must be strings")),
                    })
                    .collect::<Result<Vec<_>, _>>()?,
                Value::Object(legacy) => legacy.into_iter().map(|(k, _)| k).collect(),
                Value::Null => Vec::new(),
                _ => return Err(bad("expected a list of strings")),
            };
            fields.insert(key, list);
        }
        Ok(Self { fields })
    }

    /// Adds one value under a key.
    pub fn add(&mut self, key: &str, value: &str) {
        self.fields
            .entry(key.to_owned())
            .or_default()
            .push(value.to_owned());
    }

    /// The values asked for under `key`; empty when the key was not sent.
    #[must_use]
    pub fn get(&self, key: &str) -> &[String] {
        self.fields.get(key).map_or(&[], Vec::as_slice)
    }

    /// Whether the key was sent with at least one value.
    #[must_use]
    pub fn contains(&self, key: &str) -> bool {
        !self.get(key).is_empty()
    }

    /// Whether no key was sent.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// The keys that were sent.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.fields.keys().map(String::as_str)
    }

    /// Refuses a key the endpoint does not know, as Docker does.
    ///
    /// # Errors
    /// A 400 naming the first unknown key.
    pub fn validate(&self, allowed: &[&str]) -> Result<(), ApiError> {
        match self.keys().find(|k| !allowed.contains(k)) {
            Some(k) => Err(ApiError::bad_request(format!("invalid filter '{k}'"))),
            None => Ok(()),
        }
    }

    /// True when the key was not sent, or `source` is one of its values.
    #[must_use]
    pub fn exact_match(&self, key: &str, source: &str) -> bool {
        let values = self.get(key);
        values.is_empty() || values.iter().any(|v| v == source)
    }

    /// True when the key was not sent, or `source` is, or starts with, one of its values.
    #[must_use]
    pub fn fuzzy_match(&self, key: &str, source: &str) -> bool {
        let values = self.get(key);
        values.is_empty() || values.iter().any(|v| source.starts_with(v.as_str()))
    }

    /// The label rule: every value under `key` is `name` or `name=value`, and all of them must hold in `have`.
    #[must_use]
    pub fn match_kv_list(&self, key: &str, have: &BTreeMap<String, String>) -> bool {
        self.get(key).iter().all(|want| match want.split_once('=') {
            Some((name, value)) => have.get(name).is_some_and(|v| v == value),
            None => have.contains_key(want),
        })
    }

    /// The canonical JSON, lists of strings.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.fields).unwrap_or_else(|_| "{}".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_shapes_parse_alike() {
        let new = Filters::parse(r#"{"label":["a=b","c"],"status":["running"]}"#).unwrap();
        let mut old =
            Filters::parse(r#"{"label":{"a=b":true,"c":true},"status":{"running":true}}"#).unwrap();
        assert_eq!(new, old);
        assert_eq!(new.get("label"), ["a=b", "c"]);
        assert!(new.contains("status"));
        assert!(!new.contains("name"));
        old.add("name", "web");
        assert_eq!(old.get("name"), ["web"]);
        assert_eq!(Filters::parse(&new.to_json()).unwrap(), new);
    }

    #[test]
    fn empty_and_bad() {
        assert!(Filters::parse("").unwrap().is_empty());
        assert!(Filters::parse("{}").unwrap().is_empty());
        assert!(
            !Filters::parse(r#"{"dangling":null}"#)
                .unwrap()
                .contains("dangling")
        );
        for bad in ["[", "[]", "1", r#"{"a":1}"#, r#"{"a":[1]}"#, r#"{"a":"b"}"#] {
            assert_eq!(Filters::parse(bad).unwrap_err().status(), 400, "{bad}");
        }
    }

    #[test]
    fn matching_rules() {
        let f = Filters::parse(r#"{"name":["web"],"label":["tier=front","owner"]}"#).unwrap();
        assert!(f.exact_match("name", "web"));
        assert!(!f.exact_match("name", "web2"));
        assert!(f.fuzzy_match("name", "web2"));
        assert!(!f.fuzzy_match("name", "db"));
        assert!(f.exact_match("absent", "anything"));
        let labels = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()
        };
        assert!(f.match_kv_list("label", &labels(&[("tier", "front"), ("owner", "me")])));
        assert!(!f.match_kv_list("label", &labels(&[("tier", "back"), ("owner", "me")])));
        assert!(!f.match_kv_list("label", &labels(&[("tier", "front")])));
        assert!(f.match_kv_list("absent", &labels(&[])));
        assert!(f.validate(&["name", "label"]).is_ok());
        assert_eq!(
            f.validate(&["name"]).unwrap_err().to_string(),
            "invalid filter 'label'"
        );
    }
}
