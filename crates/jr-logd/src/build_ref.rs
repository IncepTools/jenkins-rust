use std::fmt::Write as _;

use jr_storage::Key;

use crate::LogError;

/// The longest key name the log store puts under a build prefix: segment `u32::MAX`
/// (see `segment_key` in `store.rs`; `manifest.json` is shorter).
const LONGEST_CHILD: &str = "seg-4294967295.zst";

/// Identifies one build: the job's full name (e.g. `folder/sub/job`) and build number.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BuildRef {
    job: String,
    number: u64,
}

impl BuildRef {
    /// Creates a build reference. The job name must not be empty.
    pub fn new(job: impl Into<String>, number: u64) -> Result<Self, LogError> {
        let job = job.into();
        if job.is_empty() {
            return Err(LogError::InvalidBuild("job name is empty".into()));
        }
        Ok(Self { job, number })
    }

    /// The job's full name.
    pub fn job(&self) -> &str {
        &self.job
    }

    /// The build number.
    pub fn number(&self) -> u64 {
        self.number
    }

    /// Storage prefix for this build: `logs/<hex(job)>/<number>`.
    ///
    /// Hex encoding is reversible and keeps any job name (Unicode, spaces, `/`) inside the
    /// safe key alphabet. The prefix is accepted only if the longest key the log store derives
    /// from it (the last possible segment) is valid too, so a job name is either fully usable
    /// or rejected here, at the boundary.
    pub fn prefix(&self) -> Result<Key, LogError> {
        let mut hex = String::with_capacity(self.job.len() * 2);
        for b in self.job.as_bytes() {
            // Writing to a String cannot fail.
            let _ = write!(hex, "{b:02x}");
        }
        let prefix = Key::new(format!("logs/{hex}/{}", self.number))?;
        prefix.join(LONGEST_CHILD)?;
        Ok(prefix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_is_hex_encoded_and_valid() {
        let b = BuildRef::new("folder/my job", 42).unwrap();
        assert_eq!(
            b.prefix().unwrap().as_str(),
            "logs/666f6c6465722f6d79206a6f62/42"
        );
    }

    #[test]
    fn unicode_job_names_work() {
        assert!(
            BuildRef::new("dossier/tâche-ü", 1)
                .unwrap()
                .prefix()
                .is_ok()
        );
    }

    #[test]
    fn empty_job_rejected() {
        assert!(matches!(
            BuildRef::new("", 1),
            Err(LogError::InvalidBuild(_))
        ));
    }

    #[test]
    fn job_whose_derived_keys_would_be_too_long_rejected() {
        // Found by the `build_ref` fuzz target: a prefix that fits in a key, while
        // `<prefix>/manifest.json` did not, so every call failed later, deep in the store.
        for n in 490..520 {
            let job = "x".repeat(n);
            let raw = Key::new(format!("logs/{}/1", "78".repeat(n)));
            match BuildRef::new(job, 1).unwrap().prefix() {
                Ok(prefix) => {
                    assert!(prefix.join("manifest.json").is_ok(), "n={n}");
                    assert!(prefix.join(LONGEST_CHILD).is_ok(), "n={n}");
                }
                Err(e) => assert!(matches!(e, LogError::Key(_)), "n={n}"),
            }
            if n == 505 {
                // Without the check, this job name was accepted.
                assert!(raw.is_ok());
                assert!(BuildRef::new("x".repeat(n), 1).unwrap().prefix().is_err());
            }
        }
    }

    #[test]
    fn overly_long_job_rejected() {
        let b = BuildRef::new("x".repeat(600), 1).unwrap();
        assert!(matches!(b.prefix(), Err(LogError::Key(_))));
    }
}
