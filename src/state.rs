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
}
