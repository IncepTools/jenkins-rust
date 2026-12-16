use std::fmt::Write as _;

use jr_storage::Key;

use crate::ArtifactError;

/// The longest key the artifact store puts under a build prefix: a chunk of an upload
/// (see `store.rs`). `manifest.json` and `meta.json` are shorter.
const LONGEST_CHILD: &str = "uploads/00000000000000000000000000000000/c-4294967295";

/// Identifies one build: the job's full name (e.g. `folder/sub/job`) and build number.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BuildRef {
    job: String,
    number: u64,
}

impl BuildRef {
    /// Creates a build reference. The job name must not be empty.
    pub fn new(job: impl Into<String>, number: u64) -> Result<Self, ArtifactError> {
        let job = job.into();
        if job.is_empty() {
            return Err(ArtifactError::InvalidBuild("job name is empty".into()));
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

    /// Storage prefix for this build: `artifacts/<hex(job)>/<number>`.
    ///
    /// Hex encoding is reversible and keeps any job name inside the safe key alphabet. The
    /// prefix is accepted only if the longest key the store derives from it is valid too, so
    /// a job name is either fully usable or rejected here, at the boundary.
    pub fn prefix(&self) -> Result<Key, ArtifactError> {
        let mut hex = String::with_capacity(self.job.len() * 2);
        for b in self.job.as_bytes() {
            // Writing to a String cannot fail.
            let _ = write!(hex, "{b:02x}");
        }
        let prefix = Key::new(format!("artifacts/{hex}/{}", self.number))?;
        prefix.join(LONGEST_CHILD)?;
        Ok(prefix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_is_hex_encoded() {
        let b = BuildRef::new("folder/my job", 42).unwrap();
        assert_eq!(
            b.prefix().unwrap().as_str(),
            "artifacts/666f6c6465722f6d79206a6f62/42"
        );
    }

    #[test]
    fn empty_and_overlong_jobs_rejected() {
        assert!(matches!(
            BuildRef::new("", 1),
            Err(ArtifactError::InvalidBuild(_))
        ));
        let long = BuildRef::new("x".repeat(600), 1).unwrap();
        assert!(matches!(long.prefix(), Err(ArtifactError::Key(_))));
    }

    #[test]
    fn longest_derived_key_fits_whenever_prefix_is_accepted() {
        for n in 400..520 {
            if let Ok(prefix) = BuildRef::new("x".repeat(n), u64::MAX).unwrap().prefix() {
                assert!(prefix.join(LONGEST_CHILD).is_ok(), "n={n}");
            }
        }
    }
}
