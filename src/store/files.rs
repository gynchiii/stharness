//! Files: attachment blobs keyed by id, stored under the state directory.

use std::path::PathBuf;
use std::sync::Mutex;

use crate::Result as CrateResult;

pub struct Files {
    dir: PathBuf,
    mu: Mutex<()>,
}

pub fn open_files(dir: &std::path::Path) -> CrateResult<Files> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Create {}: {}", dir.display(), e))?;
    Ok(Files {
        dir: dir.to_path_buf(),
        mu: Mutex::new(()),
    })
}

impl Files {
    pub fn put_bytes(&self, data: &[u8]) -> CrateResult<String> {
        let _g = self.mu.lock().unwrap();
        let id = new_file_id();
        std::fs::write(self.dir.join(&id), data)
            .map_err(|e| format!("Write {}: {}", self.dir.join(&id).display(), e))?;
        Ok(id)
    }

    pub fn read(&self, id: &str) -> CrateResult<Vec<u8>> {
        let path = self.dir.join(id);
        std::fs::read(&path).map_err(|e| format!("Read {}: {}", path.display(), e).into())
    }

    pub fn path(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }

    pub fn remove(&self, id: &str) -> CrateResult<()> {
        let _g = self.mu.lock().unwrap();
        std::fs::remove_file(self.dir.join(id)).map_err(|e| format!("Remove {}: {}", id, e).into())
    }
}

pub fn new_file_id() -> String {
    let mut buf = [0u8; 10];
    if crate::fill_random(&mut buf).is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        buf.copy_from_slice(&nanos.to_le_bytes()[..10]);
    }
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::new();
    let mut bits = 0u32;
    let mut acc = 0u32;
    for b in buf {
        acc = (acc << 8) | b as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((acc >> bits) & 31) as usize] as char);
        }
    }
    out
}
