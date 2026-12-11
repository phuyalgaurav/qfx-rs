use anyhow::{Result, ensure};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub struct State(pub PathBuf);

impl State {
    pub fn new(base: &Path, campaign: &str) -> Result<Self> {
        let dir = base.join(campaign);
        fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    pub fn seen(&self, name: &str) -> bool {
        self.0.join(name).exists()
    }

    pub fn claim(&self, attempt_num: u8, max_attempts: u8, schedule_id: &str) -> Result<()> {
        ensure!(
            attempt_num > 0
                && attempt_num <= max_attempts
                && attempt_num <= 2
                && !self.seen("attempt-2"),
            "attempt limit already reached"
        );

        if attempt_num == 2 {
            let prev = fs::read_to_string(self.0.join("attempt-1"))?;
            ensure!(prev == schedule_id, "schedule changed since first attempt");
        }

        // create_new guarantees we never silently overwrite an existing claim
        let mut f = fs::File::create_new(self.0.join(format!("attempt-{attempt_num}")))?;
        f.write_all(schedule_id.as_bytes())?;
        f.sync_all()?;
        Ok(())
    }

    pub fn store(&self, key: &str, value: &str) -> Result<()> {
        // atomic rename via tempfile so a crash mid-write doesn't leave partial files
        let mut tmp = tempfile::NamedTempFile::new_in(&self.0)?;
        tmp.write_all(value.as_bytes())?;
        tmp.persist(self.0.join(key))?;
        Ok(())
    }
}

#[test]
fn durable_limits() {
    let tmp = tempfile::tempdir().unwrap();
    let state = State::new(tmp.path(), "test-run").unwrap();
    state.claim(1, 2, "abc").unwrap();

    // reopen from disk to make sure limits survive restarts
    let state = State::new(tmp.path(), "test-run").unwrap();
    assert!(state.claim(1, 2, "abc").is_err());
    assert!(state.claim(2, 1, "abc").is_err());
    assert!(state.claim(2, 2, "other").is_err());

    state.claim(2, 2, "abc").unwrap();
    assert!(state.claim(2, 2, "abc").is_err());
    assert!(state.claim(3, 3, "abc").is_err());
}
