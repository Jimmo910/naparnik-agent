use super::{Directories, Staging};
use std::fmt;

impl fmt::Display for Directories {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.shown.is_empty() {
            return write!(out, "{} (names unavailable)", self.more);
        }
        out.write_str(&self.quoted())?;
        if self.more > 0 {
            write!(out, ", and {} more", self.more)?;
        }
        Ok(())
    }
}

impl fmt::Display for Staging {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut reasons = Vec::new();
        if !self.unreadable.is_empty() {
            reasons.push(format!(
                "Git could not open these directories and may have missed new or modified files: {}. \
                 Tell the user to restore access before saving files and removing the copy",
                self.unreadable
            ));
        }
        if !self.nested.is_empty() {
            reasons.push(format!(
                "These directories have a nested .git that is broken or has no commits: {}. \
                 Each nested .git needs to be removed or repaired in the copy",
                self.nested
            ));
        }
        if !self.other.is_empty() {
            reasons.push(format!("git add: {}", self.other));
        }
        out.write_str(&reasons.join(". "))
    }
}
