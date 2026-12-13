//! Opt-in local Attract clips. A container, file name, or placement in
//! the background slot says nothing about whether a video shows gameplay.
//! Only a reviewed cut for this exact game and content may move.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use heronite_images::animation::{file_motion, Motion};
use serde::Deserialize;
use sha2::{Digest, Sha256};

const MAX_REVIEW: u64 = 1024;
const MAX_CLIP: u64 = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    kind: String,
    game: String,
    sha256: String,
}

/// Check a managed file and its adjacent *.gameplay.json review off the
/// UI thread. The review is a local assertion about the entire cut. This
/// draft deliberately has no automatic source of reviews.
pub fn reviewed(path: &Path, root: &Path, game: &str) -> Option<PathBuf> {
    if game.is_empty() || !path.starts_with(root) || root.is_symlink() || !regular(path, MAX_CLIP) {
        return None;
    }
    let path = path.canonicalize().ok()?;
    if !path.starts_with(root.canonicalize().ok()?) || path.to_str().is_none() {
        return None;
    }
    let review = path.with_added_extension("gameplay.json");
    if !regular(&review, MAX_REVIEW) {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(review).ok()?.take(MAX_REVIEW + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_REVIEW {
        return None;
    }
    let review: Review = serde_json::from_slice(&bytes).ok()?;
    if review.kind != "gameplay-only" || review.game != game || file_motion(&path) != Some(Motion::Video) {
        return None;
    }
    // Replacing the hero in place invalidates its review. Bound reads even
    // if the file grows while the digest is being computed.
    let mut sha = Sha256::new();
    let len = io::copy(&mut File::open(&path).ok()?.take(MAX_CLIP + 1), &mut sha).ok()?;
    (len <= MAX_CLIP && review.sha256 == format!("{:x}", sha.finalize())).then_some(path)
}

fn regular(path: &Path, limit: u64) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0 && m.len() <= limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const GAME: &str = "sideload:example";
    const HEADER: &[u8] = b"\x00\x00\x00\x18ftypisom";

    fn mark(path: &Path, kind: &str, bytes: &[u8]) {
        let value = json!({"kind": kind, "game": GAME, "sha256": format!("{:x}", Sha256::digest(bytes))});
        fs::write(path.with_added_extension("gameplay.json"), value.to_string()).unwrap();
    }

    #[test]
    fn an_ordinary_movie_or_non_gameplay_review_never_plays() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("gameplay.mp4");
        fs::write(&path, HEADER).unwrap();
        assert!(reviewed(&path, root, GAME).is_none());
        for kind in ["trailer", "music", "intro", "logo", "promo", "unknown", "gameplay+promo", ""] {
            mark(&path, kind, HEADER);
            assert!(reviewed(&path, root, GAME).is_none(), "{kind}");
        }
        for bad in [b"{}".to_vec(), b"not JSON".to_vec(), vec![0; MAX_REVIEW as usize + 1]] {
            fs::write(path.with_added_extension("gameplay.json"), bad).unwrap();
            assert!(reviewed(&path, root, GAME).is_none());
        }
    }

    #[test]
    fn reviews_bind_one_game_and_one_exact_cut() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("hero.mp4");
        mark(&path, "gameplay-only", HEADER);
        assert!(reviewed(&path, root, GAME).is_none());
        fs::write(&path, HEADER).unwrap();
        assert_eq!(reviewed(&path, root, GAME), path.canonicalize().ok());
        assert!(reviewed(&path, root, "sideload:other").is_none());
        fs::write(&path, b"\x00\x00\x00\x18ftypmp42").unwrap();
        assert!(reviewed(&path, root, GAME).is_none());
        let playlist = b"#EXTM3U";
        fs::write(&path, playlist).unwrap();
        mark(&path, "gameplay-only", playlist);
        assert!(reviewed(&path, root, GAME).is_none());
        File::create(&path).unwrap().set_len(MAX_CLIP + 1).unwrap();
        assert!(!regular(&path, MAX_CLIP));
    }

    #[test]
    fn files_and_reviews_must_remain_inside_managed_art() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("art");
        fs::create_dir(&root).unwrap();
        let other = dir.path().join("other.mp4");
        fs::write(&other, HEADER).unwrap();
        mark(&other, "gameplay-only", HEADER);
        assert!(reviewed(&other, &root, GAME).is_none());
        assert!(reviewed(&root.join("../other.mp4"), &root, GAME).is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let inside = root.join("hero.mp4");
            symlink(&other, &inside).unwrap();
            assert!(reviewed(&inside, &root, GAME).is_none());
            fs::remove_file(&inside).unwrap();
            fs::write(&inside, HEADER).unwrap();
            symlink(other.with_added_extension("gameplay.json"), inside.with_added_extension("gameplay.json")).unwrap();
            assert!(reviewed(&inside, &root, GAME).is_none());
        }
    }
}
