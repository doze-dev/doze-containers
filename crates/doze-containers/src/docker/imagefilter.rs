//! Which images, containers, volumes and networks a list or a prune is about: Docker's filters for them, each
//! applied, and any other refused in Docker's words. A filter passed over would widen the answer, and a prune
//! then removes more than was asked: Testcontainers' Ryuk prunes what is labelled with its session, and with the
//! label passed over it removed every image, stopped container, unused volume and network the engine held.

use std::collections::BTreeMap;

use doze_dockerapi::parse::{Timestamp, parse_timestamp};
use doze_dockerapi::{ApiError, Filters};

/// The filters of an image list or prune, read.
#[derive(Debug, Default)]
pub(super) struct ImageFilter {
    labels: Filters,
    dangling: Option<bool>,
    references: Vec<String>,
    /// Only images made before this (unix ms).
    until_ms: Option<u64>,
}

/// `GET /images/json`: Moby's `before` and `since` are not taken (they name an image to compare with).
const LIST: [&str; 4] = ["dangling", "label", "reference", "until"];
/// `POST /images/prune`.
const PRUNE: [&str; 4] = ["dangling", "label", "label!", "until"];

impl ImageFilter {
    /// The filters of `GET /images/json`.
    pub(super) fn for_list(filters: &Filters) -> Result<Self, ApiError> {
        Self::read(filters, &LIST)
    }

    /// The filters of `POST /images/prune`.
    pub(super) fn for_prune(filters: &Filters) -> Result<Self, ApiError> {
        Self::read(filters, &PRUNE)
    }

    fn read(filters: &Filters, allowed: &[&str]) -> Result<Self, ApiError> {
        if let Some(other) = filters.keys().find(|k| !allowed.contains(k)) {
            return Err(ApiError::bad_request(format!("invalid filter '{other}'")));
        }
        let dangling = match filters.get("dangling").first().map(String::as_str) {
            None => None,
            Some("true" | "1") => Some(true),
            Some("false" | "0") => Some(false),
            Some(other) => {
                return Err(ApiError::bad_request(format!(
                    "invalid filter 'dangling={other}'"
                )));
            }
        };
        let now =
            Timestamp::from_nanos(i64::try_from(crate::util::now_nanos()).unwrap_or(i64::MAX));
        let until_ms = filters
            .get("until")
            .first()
            .map(|until| parse_timestamp(until, now))
            .transpose()?
            .map(|at| u64::try_from(at.as_nanos() / 1_000_000).unwrap_or(0));
        let mut labels = Filters::default();
        for key in ["label", "label!"] {
            for value in filters.get(key) {
                labels.add(key, value);
            }
        }
        Ok(Self {
            labels,
            dangling,
            references: filters.get("reference").to_vec(),
            until_ms,
        })
    }

    /// Whether `dangling` was asked for, and how. A list keeps images that are (true) or are not (false)
    /// untagged; a prune without it removes untagged images only, and with `false` every unused one.
    pub(super) fn dangling(&self) -> Option<bool> {
        self.dangling
    }

    /// Whether an image with these tags, labels and time of making is one the filters keep (`dangling` aside).
    pub(super) fn keeps(
        &self,
        tags: &[String],
        labels: &BTreeMap<String, String>,
        made_ms: u64,
    ) -> bool {
        let named = |want: &String| {
            tags.iter()
                .any(|t| t == want || t.split(':').next() == Some(want.as_str()))
        };
        let unlabelled = self.labels.get("label!").iter().all(|not| {
            let mut one = Filters::default();
            one.add("label", not);
            !one.match_kv_list("label", labels)
        });
        (self.references.is_empty() || self.references.iter().any(named))
            && self.labels.match_kv_list("label", labels)
            && unlabelled
            && self.until_ms.is_none_or(|until| made_ms < until)
    }
}

/// The filters of a container, volume or network prune, checked against `allowed` and read: whether a thing with
/// these labels (and, where it has one, this time of making) is one to remove.
pub(super) struct PruneFilter {
    labels: ImageFilter,
}

impl PruneFilter {
    pub(super) fn read(filters: &Filters, allowed: &[&str]) -> Result<Self, ApiError> {
        Ok(Self {
            labels: ImageFilter::read(filters, allowed)?,
        })
    }

    /// Whether a thing with these labels, made at `made_ms` (0 where none is kept), is one to remove.
    pub(super) fn keeps(&self, labels: &BTreeMap<String, String>, made_ms: u64) -> bool {
        self.labels.keeps(&[], labels, made_ms)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn filters(json: &str) -> Filters {
        Filters::parse(json).unwrap()
    }

    fn labels(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn a_label_keeps_only_images_that_carry_it() {
        let f = ImageFilter::for_prune(&filters(
            r#"{"label":["org.testcontainers.sessionId=abc"],"dangling":["false"]}"#,
        ))
        .unwrap();
        let tags = ["alpine:3.20".to_owned()];
        assert!(
            !f.keeps(&tags, &labels(&[]), 0),
            "an image without the label"
        );
        assert!(!f.keeps(
            &tags,
            &labels(&[("org.testcontainers.sessionId", "other")]),
            0
        ));
        assert!(f.keeps(
            &tags,
            &labels(&[("org.testcontainers.sessionId", "abc")]),
            0
        ));
    }

    #[test]
    fn a_negated_label_and_a_time_narrow_a_prune() {
        let f =
            ImageFilter::for_prune(&filters(r#"{"label!":["keep"],"until":["1000"]}"#)).unwrap();
        assert!(f.keeps(&[], &labels(&[]), 999_999));
        assert!(!f.keeps(&[], &labels(&[("keep", "")]), 0), "labelled keep");
        assert!(
            !f.keeps(&[], &labels(&[]), 1_000_000),
            "made at the cut-off"
        );
    }

    #[test]
    fn a_filter_not_taken_is_refused_not_passed_over() {
        assert!(ImageFilter::for_prune(&filters(r#"{"reference":["x"]}"#)).is_err());
        assert!(ImageFilter::for_list(&filters(r#"{"before":["x"]}"#)).is_err());
        assert!(ImageFilter::for_list(&filters(r#"{"dangling":["maybe"]}"#)).is_err());
    }

    #[test]
    fn a_prune_of_other_things_takes_labels_and_refuses_the_rest() {
        let f = PruneFilter::read(&filters(r#"{"label":["s=1"]}"#), &["label", "label!"]).unwrap();
        assert!(f.keeps(&labels(&[("s", "1")]), 0));
        assert!(!f.keeps(&labels(&[]), 0));
        assert!(PruneFilter::read(&filters(r#"{"until":["1h"]}"#), &["label", "label!"]).is_err());
    }

    #[test]
    fn a_list_keeps_dangling_and_references_as_before() {
        let f =
            ImageFilter::for_list(&filters(r#"{"reference":["alpine"],"label":["a"]}"#)).unwrap();
        assert!(f.keeps(&["alpine:3.20".to_owned()], &labels(&[("a", "1")]), 0));
        assert!(!f.keeps(&["nginx:1".to_owned()], &labels(&[("a", "1")]), 0));
        let dangling = ImageFilter::for_list(&filters(r#"{"dangling":["true"]}"#)).unwrap();
        assert_eq!(dangling.dangling(), Some(true));
    }
}
