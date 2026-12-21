//! memory.md: saved notes sent with every prompt, capped at 4096 bytes.

use std::sync::Mutex;

use crate::config::store::Store;
use crate::Result as CrateResult;

pub const MAX_MEMORY_BYTES: usize = 4096;
pub const ERR_MEMORY_CHANGED: &str =
    "Memory changed since it was opened: reopen Settings and try again";
pub const ERR_MEMORY_NOT_FILE: &str = "is not a regular file";

static MEMORY_MU: Mutex<()> = Mutex::new(());

impl Store {
    /// Return the saved notes, one per line of memory.md.
    pub fn memory(&self) -> CrateResult<Vec<String>> {
        let _g = MEMORY_MU.lock().unwrap();
        self.read_memory()
    }

    /// Append one note. A note already saved is not repeated.
    pub fn remember(&self, note: &str) -> CrateResult<()> {
        let note = note.trim();
        if note.is_empty() || note.contains('\n') || note.contains('\r') {
            return Err("A note is one line of text".into());
        }
        let _g = MEMORY_MU.lock().unwrap();
        let mut notes = self.read_memory()?;
        if notes.iter().any(|n| n == note) {
            return Ok(());
        }
        notes.push(note.to_string());
        self.write_memory(&notes)
    }

    /// Remove one note, given as it is saved.
    pub fn forget(&self, note: &str) -> CrateResult<()> {
        let _g = MEMORY_MU.lock().unwrap();
        let mut notes = self.read_memory()?;
        let trimmed = note.trim();
        let Some(i) = notes.iter().position(|n| n == trimmed) else {
            return Err("No saved note reads that: give it exactly as saved".into());
        };
        notes.remove(i);
        self.write_memory(&notes)
    }

    /// Replace the notes, provided they still read as base.
    pub fn set_memory(&self, base: &[String], notes: &[String]) -> CrateResult<Vec<String>> {
        let _g = MEMORY_MU.lock().unwrap();
        let held = self.read_memory()?;
        if held != note_lines(&base.join("\n")) {
            return Err(ERR_MEMORY_CHANGED.into());
        }
        self.write_memory(&note_lines(&notes.join("\n")))?;
        self.read_memory()
    }

    /// Write notes over a memory.md that cannot be read.
    pub fn replace_memory(&self, notes: &[String]) -> CrateResult<Vec<String>> {
        let _g = MEMORY_MU.lock().unwrap();
        match self.read_memory() {
            Ok(_) => return Err(ERR_MEMORY_CHANGED.into()),
            Err(e) if e.to_string().contains(ERR_MEMORY_NOT_FILE) => return Err(e),
            Err(_) => {}
        }
        self.write_memory(&note_lines(&notes.join("\n")))?;
        self.read_memory()
    }

    fn read_memory(&self) -> CrateResult<Vec<String>> {
        let path = &self.paths().memory;
        let not_file = || {
            format!(
                "{} {}: move it aside, then open Settings again",
                path.display(),
                ERR_MEMORY_NOT_FILE
            )
        };
        let meta = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("Read {}: {}", path.display(), e).into()),
        };
        if !meta.is_file() {
            return Err(not_file().into());
        }
        let raw = std::fs::read(path).map_err(|e| format!("Read {}: {}", path.display(), e))?;
        if raw.len() > MAX_MEMORY_BYTES {
            return Err(format!(
                "{} is over {} bytes: shorten it",
                path.display(),
                MAX_MEMORY_BYTES
            )
            .into());
        }
        let text =
            String::from_utf8(raw).map_err(|_| format!("{} is not UTF-8 text", path.display()))?;
        Ok(note_lines(&text))
    }

    fn write_memory(&self, notes: &[String]) -> CrateResult<()> {
        let data = if notes.is_empty() {
            String::new()
        } else {
            format!("{}\n", notes.join("\n"))
        };
        if data.len() > MAX_MEMORY_BYTES {
            return Err(format!(
                "Memory is full at {} bytes: delete a note first",
                MAX_MEMORY_BYTES
            )
            .into());
        }
        crate::config::write_atomic(&self.paths().memory, data.as_bytes(), 0o600)
            .map_err(|e| e.into())
    }
}

pub fn note_lines(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(|l| l.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_lines_trims_and_drops_empty() {
        assert_eq!(note_lines(" a \n\nb\r\n"), vec!["a", "b"]);
    }
}
