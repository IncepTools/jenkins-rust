use std::fmt::Write as _;

use jr_storage::Key;

use crate::LogError;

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
    /// safe key alphabet.
    pub fn prefix(&self) -> Result<Key, LogError> {
        let mut hex = String::with_capacity(self.job.len() * 2);
        for b in self.job.as_bytes() {
            // Writing to a String cannot fail.
            let _ = write!(hex, "{b:02x}");
        }
        Ok(Key::new(format!("logs/{hex}/{}", self.number))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_is_hex_encoded_and_valid() {
        let b = BuildRef::new("folder/my job", 42).unwrap();
        assert_eq!(b.prefix().unwrap().as_str(), "logs/666f6c6465722f6d79206a6f62/42");
    }

    #[test]
    fn unicode_job_names_work() {
        assert!(BuildRef::new("dossier/tâche-ü", 1).unwrap().prefix().is_ok());
    }

    #[test]
    fn empty_job_rejected() {
        assert!(matches!(BuildRef::new("", 1), Err(LogError::InvalidBuild(_))));
    }

    #[test]
    fn overly_long_job_rejected() {
        let b = BuildRef::new("x".repeat(600), 1).unwrap();
        assert!(matches!(b.prefix(), Err(LogError::Key(_))));
    }
}
