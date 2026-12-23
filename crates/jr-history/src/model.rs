//! Validated request types and the matching rules of the history search.
//!
//! [`BuildFilter`] reproduces the predicate of Jenkins' `jenkins.widgets.HistoryPageFilter`
//! (`matches`, `fitsSearchParams`, `fitsSearchString`, `fitsStatus`) over a stored
//! [`pb::BuildSummary`]. Case folding is never done here: the adapter sends the
//! `toLowerCase(Locale.ROOT)` forms computed in Java, so the comparison is a plain byte
//! comparison and cannot differ from Jenkins' own folding. Only `result`, which is one of five
//! ASCII names, is folded here.

use std::cmp::Ordering;

use jr_proto::history::v1 as pb;
use prost::Message as _;
use sha2::{Digest as _, Sha256};

use crate::HistoryError;

/// Longest accepted job full name, in UTF-8 bytes.
pub const MAX_JOB_NAME_BYTES: usize = 1024;

/// Most [`pb::SearchValue`]s one summary may carry.
pub const MAX_SEARCH_VALUES: usize = 1024;

/// The `hudson.model.Result` names (`Result.toString()`); Jenkins has exactly these five.
pub const RESULTS: [&str; 5] = ["SUCCESS", "UNSTABLE", "FAILURE", "NOT_BUILT", "ABORTED"];

/// Status filter value for builds in progress (`jenkins.widgets.BuildStatusFilter.BUILDING`).
pub const STATUS_BUILDING: &str = "BUILDING";

/// A job's full name (`Item.getFullName()`), kept byte for byte.
///
/// Valid when it is not empty, at most [`MAX_JOB_NAME_BYTES`] long and has no control
/// characters. The name never becomes a storage path: storage keys use its SHA-256.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JobName(String);

impl JobName {
    /// Validates `name`.
    ///
    /// # Errors
    ///
    /// [`HistoryError::Invalid`] for an empty, too long or control-character name.
    pub fn parse(name: &str) -> Result<Self, HistoryError> {
        if name.is_empty() {
            return Err(HistoryError::Invalid("job name is empty".into()));
        }
        if name.len() > MAX_JOB_NAME_BYTES {
            return Err(HistoryError::Invalid(format!(
                "job name is {} bytes; the maximum is {MAX_JOB_NAME_BYTES}",
                name.len()
            )));
        }
        if name.chars().any(char::is_control) {
            return Err(HistoryError::Invalid(
                "job name contains a control character".into(),
            ));
        }
        Ok(Self(name.to_owned()))
    }

    /// The name as given.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Lowercase hex SHA-256 of the name's UTF-8 bytes: the job's directory in storage.
    pub fn digest_hex(&self) -> String {
        let digest = Sha256::digest(self.0.as_bytes());
        let mut out = String::with_capacity(64);
        for byte in digest {
            out.push(hex_digit(byte >> 4));
            out.push(hex_digit(byte & 0x0f));
        }
        out
    }
}

fn hex_digit(n: u8) -> char {
    char::from(if n < 10 { b'0' + n } else { b'a' + n - 10 })
}

/// Validates a build number: Jenkins numbers builds from 1.
///
/// # Errors
///
/// [`HistoryError::Invalid`] for 0 or a negative number.
pub(crate) fn check_number(number: i32) -> Result<(), HistoryError> {
    if number < 1 {
        return Err(HistoryError::Invalid(format!(
            "build number {number} is below 1"
        )));
    }
    Ok(())
}

/// Validates a summary sent to `PutBuild` and returns its job name.
///
/// # Errors
///
/// [`HistoryError::Invalid`] for a bad job, number, result or too many search values;
/// [`HistoryError::TooLarge`] when the encoded summary exceeds `max_bytes`.
pub fn check_summary(build: &pb::BuildSummary, max_bytes: usize) -> Result<JobName, HistoryError> {
    let job = JobName::parse(&build.job)?;
    check_number(build.number)?;
    if !build.result.is_empty() && !RESULTS.contains(&build.result.as_str()) {
        return Err(HistoryError::Invalid(format!(
            "result {:?} is not a Jenkins result name",
            build.result
        )));
    }
    if build.search_values.len() > MAX_SEARCH_VALUES {
        return Err(HistoryError::Invalid(format!(
            "{} search values; the maximum is {MAX_SEARCH_VALUES}",
            build.search_values.len()
        )));
    }
    if build.duration_millis < 0 {
        return Err(HistoryError::Invalid("duration_millis is negative".into()));
    }
    let size = build.encoded_len();
    if size > max_bytes {
        return Err(HistoryError::TooLarge {
            size,
            max: max_bytes,
        });
    }
    Ok(job)
}

/// A validated `jr.history.v1.BuildFilter`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildFilter {
    search: Option<Search>,
    statuses: Vec<String>,
    since_millis: i64,
    until_millis: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Search {
    raw: String,
    /// The folded form when the search is case-insensitive.
    folded: Option<String>,
}

impl BuildFilter {
    /// Validates `filter` (`None` matches everything).
    ///
    /// # Errors
    ///
    /// [`HistoryError::Invalid`] for an unknown status or `until_millis <= since_millis`.
    pub fn parse(filter: Option<&pb::BuildFilter>) -> Result<Self, HistoryError> {
        let Some(f) = filter else {
            return Ok(Self::default());
        };
        for status in &f.statuses {
            if status != STATUS_BUILDING && !RESULTS.contains(&status.as_str()) {
                return Err(HistoryError::Invalid(format!(
                    "status {status:?} is neither BUILDING nor a result name"
                )));
            }
        }
        if f.since_millis != 0 && f.until_millis != 0 && f.until_millis <= f.since_millis {
            return Err(HistoryError::Invalid(
                "until_millis must be after since_millis".into(),
            ));
        }
        let search = f.search.as_ref().map(|raw| Search {
            raw: raw.clone(),
            folded: f.case_insensitive.then(|| {
                if f.search_folded.is_empty() {
                    raw.clone()
                } else {
                    f.search_folded.clone()
                }
            }),
        });
        Ok(Self {
            search,
            statuses: f.statuses.clone(),
            since_millis: f.since_millis,
            until_millis: f.until_millis,
        })
    }

    /// Whether a build with this timestamp can match the time range.
    pub fn in_time_range(&self, timestamp_millis: i64) -> bool {
        (self.since_millis == 0 || timestamp_millis >= self.since_millis)
            && (self.until_millis == 0 || timestamp_millis < self.until_millis)
    }

    /// Whether any timestamp in `[min, max]` can match the time range.
    pub fn overlaps_time_range(&self, min: i64, max: i64) -> bool {
        (self.since_millis == 0 || max >= self.since_millis)
            && (self.until_millis == 0 || min < self.until_millis)
    }

    /// Whether `build` matches every condition.
    pub fn matches(&self, build: &pb::BuildSummary) -> bool {
        self.in_time_range(build.timestamp_millis)
            && self.fits_search(build)
            && self.fits_status(build)
    }

    /// `HistoryPageFilter.fitsStatus`, with "no statuses" matching everything.
    fn fits_status(&self, build: &pb::BuildSummary) -> bool {
        if self.statuses.is_empty() {
            return true;
        }
        self.statuses.iter().any(|status| {
            if status == STATUS_BUILDING {
                build.building
            } else {
                !build.building && !build.result.is_empty() && *status == build.result
            }
        })
    }

    /// `HistoryPageFilter.fitsSearchParams`: display name, description, number, queue id,
    /// result, then the build variables and parameter values.
    fn fits_search(&self, build: &pb::BuildSummary) -> bool {
        let Some(search) = &self.search else {
            return true;
        };
        let text = |value: &str, folded: &str| match &search.folded {
            None => value.contains(search.raw.as_str()),
            Some(f) => {
                let data = if folded.is_empty() { value } else { folded };
                data.contains(f.as_str())
            }
        };
        let exact = |value: &str| value == search.raw;
        text(&build.display_name, &build.display_name_folded)
            || build
                .description
                .as_deref()
                .is_some_and(|d| text(d, &build.description_folded))
            || exact(&build.number.to_string())
            || exact(&build.queue_id.to_string())
            || (!build.result.is_empty() && text(&build.result, &build.result.to_ascii_lowercase()))
            || build.search_values.iter().any(|v| {
                if v.exact {
                    exact(&v.text)
                } else {
                    text(&v.text, &v.folded)
                }
            })
    }
}

/// Drops the fields a `summaries_only` answer leaves out.
pub(crate) fn strip_to_summary(build: &mut pb::BuildSummary) {
    build.description = None;
    build.description_folded.clear();
    build.display_name_folded.clear();
    build.search_values.clear();
}

/// A position in the `SearchBuilds` order: `timestamp_millis` descending, then job ascending
/// (UTF-8 bytes), then number descending. "Less" means "earlier in the results".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchKey {
    /// `BuildSummary.timestamp_millis`.
    pub timestamp_millis: i64,
    /// Job full name.
    pub job: String,
    /// Build number.
    pub number: i32,
}

impl Ord for SearchKey {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .timestamp_millis
            .cmp(&self.timestamp_millis)
            .then_with(|| self.job.as_bytes().cmp(other.job.as_bytes()))
            .then_with(|| other.number.cmp(&self.number))
    }
}

impl PartialOrd for SearchKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(number: i32) -> pb::BuildSummary {
        pb::BuildSummary {
            job: "folder/app".into(),
            number,
            queue_id: 77,
            display_name: format!("#{number}"),
            result: "FAILURE".into(),
            ..pb::BuildSummary::default()
        }
    }

    fn search(raw: &str, ci: bool) -> BuildFilter {
        BuildFilter::parse(Some(&pb::BuildFilter {
            search: Some(raw.into()),
            case_insensitive: ci,
            search_folded: if ci {
                raw.to_lowercase()
            } else {
                String::new()
            },
            ..pb::BuildFilter::default()
        }))
        .unwrap()
    }

    #[test]
    fn job_names_are_validated() {
        assert!(JobName::parse("").is_err());
        assert!(JobName::parse("a\nb").is_err());
        assert!(JobName::parse(&"x".repeat(MAX_JOB_NAME_BYTES + 1)).is_err());
        assert!(JobName::parse(&"x".repeat(MAX_JOB_NAME_BYTES)).is_ok());
        let name = JobName::parse("folder/ünï code #1").unwrap();
        assert_eq!(name.as_str(), "folder/ünï code #1");
    }

    /// The digest is part of the storage layout: pinned.
    #[test]
    fn digest_is_sha256_hex() {
        let name = JobName::parse("abc").unwrap();
        assert_eq!(
            name.digest_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn numbers_match_exactly_never_as_substrings() {
        let mut b = build(123);
        // A custom display name, so only the number itself can match "123".
        b.display_name = "release".into();
        assert!(search("123", false).matches(&b));
        assert!(
            !search("12", false).matches(&b),
            "number is not a substring match"
        );
        // The default display name "#123" is a text value: substrings match it.
        b.display_name = "#123".into();
        assert!(search("12", false).matches(&b));
        assert!(search("77", false).matches(&b), "queue id");
        assert!(!search("7", false).matches(&b));
    }

    #[test]
    fn result_matches_as_text_and_folds_only_when_case_insensitive() {
        let b = build(1);
        assert!(search("FAIL", false).matches(&b));
        assert!(!search("fail", false).matches(&b));
        assert!(search("fail", true).matches(&b));
        let mut building = build(2);
        building.result.clear();
        assert!(!search("FAIL", false).matches(&building));
    }

    #[test]
    fn description_null_never_matches_but_empty_string_does_for_empty_search() {
        let mut b = build(5);
        b.display_name = "x".into();
        assert!(!search("desc", false).matches(&b));
        b.description = Some("A desc".into());
        assert!(search("desc", false).matches(&b));
        assert!(
            search("", false).matches(&b),
            "empty search matches every build"
        );
    }

    #[test]
    fn folded_forms_come_from_the_adapter() {
        let mut b = build(5);
        b.display_name = "Straße".into();
        // Java's toLowerCase(Locale.ROOT) of "Straße" is "straße"; the adapter sends it.
        b.display_name_folded = "straße".into();
        assert!(search("STRAßE", true).matches(&b));
        assert!(!search("STRA", false).matches(&b));
    }

    #[test]
    fn search_values_exact_and_text() {
        let mut b = build(9);
        b.search_values = vec![
            pb::SearchValue {
                text: "42".into(),
                folded: String::new(),
                exact: true,
            },
            pb::SearchValue {
                text: "Release-Branch".into(),
                folded: "release-branch".into(),
                exact: false,
            },
        ];
        assert!(search("42", false).matches(&b));
        assert!(!search("4", false).matches(&b));
        assert!(search("Release", false).matches(&b));
        assert!(search("release", true).matches(&b));
        assert!(!search("release", false).matches(&b));
    }

    #[test]
    fn statuses_follow_fits_status() {
        let f = |s: &[&str]| {
            BuildFilter::parse(Some(&pb::BuildFilter {
                statuses: s.iter().map(|x| (*x).to_owned()).collect(),
                ..pb::BuildFilter::default()
            }))
            .unwrap()
        };
        let done = build(1);
        let mut running = build(2);
        running.building = true;
        assert!(f(&[]).matches(&running));
        assert!(f(&["FAILURE"]).matches(&done));
        assert!(
            !f(&["FAILURE"]).matches(&running),
            "a building build has no final result"
        );
        assert!(f(&["BUILDING"]).matches(&running));
        assert!(f(&["SUCCESS", "BUILDING"]).matches(&running));
        assert!(!f(&["SUCCESS"]).matches(&done));
        assert!(
            BuildFilter::parse(Some(&pb::BuildFilter {
                statuses: vec!["success".into()],
                ..pb::BuildFilter::default()
            }))
            .is_err()
        );
    }

    #[test]
    fn time_range_is_half_open() {
        let f = BuildFilter::parse(Some(&pb::BuildFilter {
            since_millis: 10,
            until_millis: 20,
            ..pb::BuildFilter::default()
        }))
        .unwrap();
        assert!(!f.in_time_range(9));
        assert!(f.in_time_range(10));
        assert!(f.in_time_range(19));
        assert!(!f.in_time_range(20));
        assert!(f.overlaps_time_range(0, 10));
        assert!(!f.overlaps_time_range(20, 30));
    }

    #[test]
    fn summaries_are_validated() {
        let mut b = build(1);
        assert!(check_summary(&b, 1 << 20).is_ok());
        b.result = "PASSED".into();
        assert!(check_summary(&b, 1 << 20).is_err());
        b.result.clear();
        b.number = 0;
        assert!(check_summary(&b, 1 << 20).is_err());
        b.number = 1;
        b.description = Some("x".repeat(100));
        assert!(matches!(
            check_summary(&b, 50),
            Err(HistoryError::TooLarge { .. })
        ));
    }

    #[test]
    fn search_order() {
        let k = |t, j: &str, n| SearchKey {
            timestamp_millis: t,
            job: j.into(),
            number: n,
        };
        assert!(k(20, "b", 1) < k(10, "a", 1), "newer first");
        assert!(k(10, "a", 1) < k(10, "b", 1), "then job ascending");
        assert!(k(10, "a", 2) < k(10, "a", 1), "then number descending");
    }
}
