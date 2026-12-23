use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

const PINS_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct PinsData {
    version: u32,
    pins: Vec<PinEntry>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PinEntry {
    pub path: PathBuf,
    pub pinned_at: DateTime<Utc>,
}

pub struct Pins {
    /// Where `save` writes. `Some` only for pins read from disk by `load`:
    /// an in-memory set never overwrites a file it did not come from.
    data_path: Option<PathBuf>,
    entries: Vec<PinEntry>,
    lookup: HashSet<PathBuf>,
    /// Edits since the last save, in order. `save` replays them on the file as
    /// it is by then, so another ccsight's edits survive.
    unsaved: Vec<PinEdit>,
}

#[derive(Clone)]
enum PinEdit {
    Pin(PinEntry),
    Unpin(PathBuf),
    /// `path` goes right before (`above`) or right after `other`.
    Move {
        path: PathBuf,
        other: PathBuf,
        above: bool,
    },
}

impl PinEdit {
    fn apply(&self, entries: &mut Vec<PinEntry>) {
        let at = |entries: &[PinEntry], path: &Path| entries.iter().position(|e| e.path == path);
        match self {
            Self::Pin(entry) => {
                if at(entries, &entry.path).is_none() {
                    entries.insert(0, entry.clone());
                }
            }
            Self::Unpin(path) => entries.retain(|e| e.path != *path),
            Self::Move { path, other, above } => {
                let (Some(from), Some(_)) = (at(entries, path), at(entries, other)) else {
                    return;
                };
                let entry = entries.remove(from);
                let to = at(entries, other).map_or(from, |i| if *above { i } else { i + 1 });
                entries.insert(to, entry);
            }
        }
    }
}

impl Pins {
    /// An in-memory set that `save` refuses to write: the fallback when the
    /// pins file could not be read, and the set every test state starts with.
    pub fn empty() -> Self {
        Self {
            data_path: None,
            entries: Vec::new(),
            lookup: HashSet::new(),
            unsaved: Vec::new(),
        }
    }

    /// Parse pins file bytes. `Some(entries)` on a valid, current-version
    /// file; `None` on parse failure or version mismatch. The byte seam that
    /// lets `load` tell "no pins" from "unreadable" so it never silently zeros
    /// real data (the pins-safety invariant). Must never panic on arbitrary
    /// bytes; the `SEAM_INPUTS` table and property tests below enforce that.
    pub fn from_bytes(bytes: &[u8]) -> Option<Vec<PinEntry>> {
        match serde_json::from_slice::<PinsData>(bytes) {
            Ok(data) if data.version == PINS_VERSION => Some(data.pins),
            _ => None,
        }
    }

    pub fn load() -> Result<Self> {
        Self::load_from(Self::default_path()?)
    }

    fn load_from(data_path: PathBuf) -> Result<Self> {
        let entries = Self::read(&data_path)?.unwrap_or_default();
        let mut pins = Self {
            data_path: Some(data_path),
            ..Self::empty()
        };
        pins.adopt(entries);
        Ok(pins)
    }

    /// The pins on disk, `None` without a file. One that does not parse is
    /// moved aside instead of read as empty, otherwise the next save would
    /// overwrite real pins; if it cannot be moved, that is an error.
    fn read(path: &Path) -> Result<Option<Vec<PinEntry>>> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let pins = Self::from_bytes(&bytes);
        if pins.is_none() {
            crate::infrastructure::set_aside_corrupt(path)?;
        }
        Ok(pins)
    }

    fn adopt(&mut self, entries: Vec<PinEntry>) {
        self.lookup = entries.iter().map(|e| e.path.clone()).collect();
        self.entries = entries;
    }

    /// Write this set's edits, then hold what the file holds.
    pub fn save(&mut self) -> Result<()> {
        let Some(path) = self.data_path.clone() else {
            return Err(anyhow::anyhow!(
                "pins were not read from disk; not saving over the pins file"
            ));
        };
        let entries = crate::infrastructure::with_file_lock(&path, || -> Result<_> {
            // Without a readable file, this set is the best copy there is.
            let mut entries = Self::read(&path)?.unwrap_or_else(|| self.entries.clone());
            for edit in &self.unsaved {
                edit.apply(&mut entries);
            }
            let data = PinsData {
                version: PINS_VERSION,
                pins: entries,
            };
            crate::infrastructure::atomic_write(&path, &serde_json::to_vec(&data)?)?;
            Ok(data.pins)
        })?;
        self.unsaved.clear();
        self.adopt(entries);
        Ok(())
    }

    fn edit(&mut self, edit: PinEdit) {
        let mut entries = std::mem::take(&mut self.entries);
        edit.apply(&mut entries);
        self.adopt(entries);
        self.unsaved.push(edit);
    }

    pub fn toggle(&mut self, path: &Path) -> bool {
        if self.lookup.contains(path) {
            self.remove(path);
            false
        } else {
            self.edit(PinEdit::Pin(PinEntry {
                path: path.to_path_buf(),
                pinned_at: Utc::now(),
            }));
            true
        }
    }

    pub fn is_pinned(&self, path: &Path) -> bool {
        self.lookup.contains(path)
    }

    pub fn entries(&self) -> &[PinEntry] {
        &self.entries
    }

    pub fn remove(&mut self, path: &Path) {
        self.edit(PinEdit::Unpin(path.to_path_buf()));
    }

    fn move_past(&mut self, idx: usize, other: usize, above: bool) {
        self.edit(PinEdit::Move {
            path: self.entries[idx].path.clone(),
            other: self.entries[other].path.clone(),
            above,
        });
    }

    /// Swap the entry at `idx` with the one above it. No-op when `idx`
    /// is at the top or out of range. Used by the pins popup so users
    /// can rearrange their order manually instead of being stuck with
    /// pin-time ordering.
    pub fn move_up(&mut self, idx: usize) -> bool {
        if idx == 0 || idx >= self.entries.len() {
            return false;
        }
        self.move_past(idx, idx - 1, true);
        true
    }

    /// Swap the entry at `idx` with the one below it.
    pub fn move_down(&mut self, idx: usize) -> bool {
        if idx + 1 >= self.entries.len() {
            return false;
        }
        self.move_past(idx, idx + 1, false);
        true
    }

    fn default_path() -> Result<PathBuf> {
        crate::infrastructure::pins_path()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Byte blobs the config-loader seam must survive, each with its expected
    /// outcome: `None` is the "unreadable" signal `load` needs to move the file
    /// aside, `Some(n)` accepts it with `n` pins. Confusing the two silently
    /// discards a hand-edited `pins.json`. Inline rather than files on disk so
    /// a review diff shows the bytes.
    const SEAM_INPUTS: &[(&str, &[u8], Option<usize>)] = &[
        ("empty", b"", None),
        ("empty_object", b"{}", None),
        ("garbage", b"\xff\x00garbage\x1b[m", None),
        (
            "valid",
            b"{\"version\":1,\"pins\":[{\"path\":\"/tmp/x.jsonl\",\"pinned_at\":\"2026-01-01T00:00:00Z\"}]}",
            Some(1),
        ),
        ("wrong_version", b"{\"version\":99,\"pins\":[]}", None),
        // Shapes a text editor actually produces. Each must reject the whole
        // file rather than yield a short pin list.
        (
            "version_as_string",
            b"{\"version\":\"1\",\"pins\":[]}",
            None,
        ),
        (
            "utf8_bom",
            b"\xef\xbb\xbf{\"version\":1,\"pins\":[]}",
            None,
        ),
        ("trailing_comma", b"{\"version\":1,\"pins\":[],}", None),
        ("pins_as_object", b"{\"version\":1,\"pins\":{}}", None),
        (
            "pinned_at_not_rfc3339",
            b"{\"version\":1,\"pins\":[{\"path\":\"/tmp/x.jsonl\",\"pinned_at\":\"yesterday\"}]}",
            None,
        ),
        // An empty list is the user unpinning everything, not corruption — the
        // one case where `Some(0)` is the right answer.
        (
            "legitimately_empty",
            b"{\"version\":1,\"pins\":[]}",
            Some(0),
        ),
        // A newer ccsight adding a field must not lock this build out.
        (
            "unknown_field_forward_compat",
            b"{\"version\":1,\"pins\":[],\"future\":true}",
            Some(0),
        ),
    ];

    #[test]
    fn seam_inputs_load_to_their_expected_outcome_and_accepted_pins_serialize() {
        for (name, bytes, expected) in SEAM_INPUTS {
            let parsed = Pins::from_bytes(bytes);
            assert_eq!(
                parsed.as_ref().map(Vec::len),
                *expected,
                "{name}: wrong outcome — a rejected file must stay `None`, never an empty set"
            );
            if let Some(entries) = parsed {
                serde_json::to_string(&entries)
                    .unwrap_or_else(|e| panic!("{name}: accepted pins do not serialize: {e}"));
            }
        }
    }

    #[test]
    fn test_toggle_pin() {
        let mut pins = Pins::empty();
        let path = PathBuf::from("/tmp/test.jsonl");

        assert!(!pins.is_pinned(&path));
        assert!(pins.toggle(&path));
        assert!(pins.is_pinned(&path));
        assert!(!pins.toggle(&path));
        assert!(!pins.is_pinned(&path));
    }

    #[test]
    fn test_remove_pin() {
        let mut pins = Pins::empty();
        let path = PathBuf::from("/tmp/test.jsonl");

        pins.toggle(&path);
        assert!(pins.is_pinned(&path));
        pins.remove(&path);
        assert!(!pins.is_pinned(&path));
    }

    #[test]
    fn test_toggle_inserts_at_front() {
        let mut pins = Pins::empty();
        let p1 = PathBuf::from("/tmp/a.jsonl");
        let p2 = PathBuf::from("/tmp/b.jsonl");

        pins.toggle(&p1);
        pins.toggle(&p2);

        assert_eq!(pins.entries[0].path, p2);
        assert_eq!(pins.entries[1].path, p1);
    }

    // A set not read from disk (an unreadable pins file, every test state)
    // must never write: saving it would replace the user's pins with it.
    #[test]
    fn pins_not_read_from_disk_refuse_to_save() {
        let mut pins = Pins::empty();
        pins.toggle(Path::new("/tmp/a.jsonl"));
        let err = pins.save().expect_err("an in-memory set must not save");
        assert!(err.to_string().contains("not read from disk"), "{err}");
    }

    #[test]
    fn test_save_load_roundtrip() {
        // Regression: writing pins to disk and reading them back must reproduce the
        // exact entry list (order + paths). Guards against accidental schema drift.
        let mut path = std::env::temp_dir();
        path.push(format!(
            "ccsight-pins-roundtrip-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);

        let mut pins = Pins {
            data_path: Some(path.clone()),
            ..Pins::empty()
        };
        let p1 = PathBuf::from("/tmp/a.jsonl");
        let p2 = PathBuf::from("/tmp/b.jsonl");
        pins.toggle(&p1);
        pins.toggle(&p2);
        pins.save().expect("save pins");

        // Reload from the same on-disk file.
        let file = std::fs::File::open(&path).expect("open saved pins");
        let reader = std::io::BufReader::new(file);
        let data: PinsData = serde_json::from_reader(reader).expect("parse pins");

        assert_eq!(data.version, PINS_VERSION);
        assert_eq!(data.pins.len(), 2);
        // Most recently toggled is at the front.
        assert_eq!(data.pins[0].path, p2);
        assert_eq!(data.pins[1].path, p1);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("lock"));
    }

    // Two ccsights hold the file open at once: each save adds its own edits
    // to what the other wrote, and takes the other's in.
    #[test]
    fn two_handles_keep_each_others_pins() {
        let path = std::env::temp_dir().join(format!("ccsight-pins2-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let open = || Pins::load_from(path.clone()).unwrap();
        let order = |p: &Pins| -> Vec<String> {
            let names = p.entries().iter();
            names.map(|e| e.path.display().to_string()).collect()
        };
        let (mut a, mut b) = (open(), open());
        a.toggle(Path::new("/a"));
        a.save().unwrap();
        b.toggle(Path::new("/b"));
        b.save().unwrap();
        assert_eq!(order(&b), ["/b", "/a"]);

        // `a` still shows one pin; unpinning it leaves the other's alone.
        a.toggle(Path::new("/a"));
        a.save().unwrap();
        assert_eq!(order(&a), ["/b"]);
        assert_eq!(order(&open()), ["/b"]);

        // `b` reorders around a pin it has not seen.
        a.toggle(Path::new("/c"));
        a.save().unwrap();
        assert!(b.move_down(0));
        b.save().unwrap();
        assert_eq!(order(&b), ["/c", "/b"], "the moved pin's partner is gone");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("lock"));
    }

    // ── Property tests: the `from_bytes(&[u8])` config-loader seam ─────────────
    // `wrong_version_is_none` is the only assertion of the anti-zero
    // (pins-safety) invariant anywhere, so it belongs on the per-commit gate.
    mod prop {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(128))]

            // Adversarial bytes never panic.
            #[test]
            fn from_bytes_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
                let _ = Pins::from_bytes(&bytes);
            }

            // A valid, current-version blob round-trips to the same entry count.
            #[test]
            fn valid_pins_roundtrip(paths in proptest::collection::vec("[a-z0-9/._-]{0,24}", 0..6)) {
                let data = PinsData {
                    version: PINS_VERSION,
                    pins: paths
                        .iter()
                        .map(|p| PinEntry {
                            path: PathBuf::from(p),
                            pinned_at: Utc::now(),
                        })
                        .collect(),
                };
                let bytes = serde_json::to_vec(&data).unwrap();
                let parsed = Pins::from_bytes(&bytes);
                prop_assert!(parsed.is_some());
                prop_assert_eq!(parsed.unwrap().len(), paths.len());
            }

            // Anti-zero invariant: a wrong-version blob yields None (NOT
            // Some(empty)), so load backs the file up instead of zeroing pins.
            #[test]
            fn wrong_version_is_none(v in any::<u32>().prop_filter("current", |v| *v != PINS_VERSION)) {
                let blob = serde_json::json!({"version": v, "pins": []}).to_string();
                prop_assert!(Pins::from_bytes(blob.as_bytes()).is_none());
            }
        }
    }
}
