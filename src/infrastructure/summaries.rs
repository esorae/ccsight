//! AI summaries at `~/.ccsight/summaries.json`. Each one cost a paid call and
//! cannot be rebuilt from the transcripts, so they live apart from the caches,
//! which any version bump or `--clear-cache` throws away.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct OnDisk {
    #[serde(default)]
    day_summaries: BTreeMap<String, String>,
    #[serde(default)]
    session_summaries: BTreeMap<String, String>,
}

impl OnDisk {
    fn map(&mut self, key: &SummaryKey) -> &mut BTreeMap<String, String> {
        match key {
            SummaryKey::Day(_) => &mut self.day_summaries,
            SummaryKey::Session(_) => &mut self.session_summaries,
        }
    }
}

#[derive(Debug, Clone)]
pub enum SummaryKey {
    Day(NaiveDate),
    Session(PathBuf),
}

impl SummaryKey {
    fn name(&self) -> String {
        match self {
            Self::Day(date) => date.format("%Y-%m-%d").to_string(),
            Self::Session(path) => path.to_string_lossy().to_string(),
        }
    }
}

pub struct Summaries {
    path: PathBuf,
}

impl Summaries {
    pub fn open() -> Result<Self> {
        Ok(Self {
            path: super::state_dir::summaries_path()?,
        })
    }

    pub fn get(&self, key: &SummaryKey) -> Option<String> {
        self.read()?.map(key).remove(&key.name())
    }

    /// Adds one summary to what is on disk now, so two ccsights never drop
    /// each other's.
    pub fn put(&self, key: &SummaryKey, text: String) -> Result<()> {
        Ok(super::with_file_lock(&self.path, || {
            let mut data = match self.read() {
                Some(data) => data,
                None => {
                    super::set_aside_corrupt(&self.path)?;
                    OnDisk::default()
                }
            };
            data.map(key).insert(key.name(), text);
            self.write(&data)
        })?)
    }

    /// `None` when the file exists but does not parse.
    fn read(&self) -> Option<OnDisk> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(OnDisk::default()),
            Err(_) => None,
        }
    }

    fn write(&self, data: &OnDisk) -> std::io::Result<()> {
        super::atomic_write(&self.path, &serde_json::to_vec(data)?)
    }

    /// Take over the summaries that `caches` hold, the most recently written
    /// winning. Runs once: the file it leaves, even an empty one, ends it.
    pub fn import_once(&self, caches: &[PathBuf]) -> Result<()> {
        if self.path.exists() {
            return Ok(());
        }
        let mut caches: Vec<&PathBuf> = caches.iter().collect();
        caches.sort_by_cached_key(|p| modified(p));
        Ok(super::with_file_lock(&self.path, || {
            if self.path.exists() {
                return Ok(());
            }
            let mut data = OnDisk::default();
            for cache in caches {
                let Ok(file) = std::fs::File::open(cache) else {
                    continue;
                };
                if let Ok(found) =
                    serde_json::from_reader::<_, OnDisk>(std::io::BufReader::new(file))
                {
                    data.day_summaries.extend(found.day_summaries);
                    data.session_summaries.extend(found.session_summaries);
                }
            }
            self.write(&data)
        })?)
    }
}

fn modified(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ccsight-sum-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn day(d: u32) -> SummaryKey {
        SummaryKey::Day(NaiveDate::from_ymd_opt(2026, 1, d).unwrap()) // lint-ok: date-literal
    }

    #[test]
    fn two_handles_keep_each_others_summaries() {
        let dir = scratch("two");
        let open = || Summaries {
            path: dir.join("summaries.json"),
        };
        let (a, b) = (open(), open());
        a.put(&day(1), "one".into()).unwrap();
        b.put(&day(2), "two".into()).unwrap();
        a.put(&SummaryKey::Session("/x/s1_2026-01-01".into()), "s".into())
            .unwrap();
        for s in [&a, &b] {
            assert_eq!(s.get(&day(1)).as_deref(), Some("one"));
            assert_eq!(s.get(&day(2)).as_deref(), Some("two"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_file_is_set_aside_not_written_over() {
        let dir = scratch("corrupt");
        let path = dir.join("summaries.json");
        std::fs::write(&path, "{not json").unwrap();
        let s = Summaries { path };
        assert_eq!(s.get(&day(1)), None);
        s.put(&day(1), "one".into()).unwrap();
        assert_eq!(s.get(&day(1)).as_deref(), Some("one"));
        let kept = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .any(|e| std::fs::read(e.path()).is_ok_and(|b| b == b"{not json"));
        assert!(
            kept,
            "the unreadable file is still there under another name"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn caches_hand_their_summaries_over_once() {
        let dir = scratch("import");
        let cache = |name: &str, day: &str, age: u64| {
            let path = dir.join(name);
            let body = format!(
                r#"{{"version":1,"files":{{"/f":{{"modified_secs":1}}}},"day_summaries":{{"2026-01-01":"{day}"}}}}"# // lint-ok: date-literal
            );
            std::fs::write(&path, body).unwrap();
            let at = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(at)
                .unwrap();
            path
        };
        let caches = [
            cache("cache-v2.json", "newer", 10),
            cache("cache-v1.json", "older", 1000),
        ];
        let s = Summaries {
            path: dir.join("summaries.json"),
        };
        s.import_once(&caches).unwrap();
        assert_eq!(s.get(&day(1)).as_deref(), Some("newer"));

        s.put(&day(1), "mine".into()).unwrap();
        s.import_once(&caches).unwrap();
        assert_eq!(s.get(&day(1)).as_deref(), Some("mine"), "imported twice");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
