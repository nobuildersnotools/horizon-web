//! A world's zip brought into the world list: one the game made (a backup, or in the browser
//! Open World Folder) or any other with a `level.dat`, in a folder or not.
use crate::Result;
use horizon_os::fs;
use std::{
    io::{Cursor, Read},
    path::{Component, Path, PathBuf},
};

/// The most a world may unpack to: the browser keeps it all in memory.
const MOST: u64 = 1 << 30;

/// Unpacks `zip` (a file called `name`) into a new folder of `saves`, which `folder` picks from
/// the name the world has in it. Returns that folder; nothing stays of a world that fails.
pub(super) fn import(
    saves: &Path,
    name: &str,
    zip: &[u8],
    folder: impl FnOnce(&str) -> String,
) -> Result<String> {
    let mut archive =
        zip::ZipArchive::new(Cursor::new(zip)).map_err(|e| format!("{name} is not a zip: {e}"))?;
    // The world's folder is the outermost with a level.dat; a path that leaves the zip isn't one.
    let mut files = Vec::new();
    let mut size = 0u64;
    for i in 0..archive.len() {
        let file = archive.by_index_raw(i)?;
        if file.is_dir() || file.is_symlink() {
            continue;
        }
        let Some(path) = file.enclosed_name() else {
            return Err(format!(
                "{name} holds a file outside its folder: {}",
                file.name().unwrap_or_default()
            )
            .into());
        };
        size = size.saturating_add(file.size());
        files.push((i, path));
    }
    if size > MOST {
        return Err(format!("{name} is too large: {} MB unpacked", size >> 20).into());
    }
    let root: PathBuf = files
        .iter()
        .filter(|(_, path)| path.file_name().is_some_and(|f| f == "level.dat"))
        .filter_map(|(_, path)| path.parent())
        .min_by_key(|root| root.components().count())
        .ok_or_else(|| format!("{name} holds no world (no level.dat)"))?
        .to_owned();
    let stem = Path::new(name).file_stem().unwrap_or_default();
    let called = root.file_name().unwrap_or(stem).to_string_lossy();
    let folder = folder(&called);
    let to = saves.join(&folder);
    let unpacked = (|| -> Result<()> {
        let mut left = MOST;
        for (i, path) in &files {
            let Ok(inside) = path.strip_prefix(&root) else {
                continue;
            };
            // Another game's lock says nothing here.
            if inside == Path::new("session.lock")
                || !inside
                    .components()
                    .all(|c| matches!(c, Component::Normal(_)))
            {
                continue;
            }
            let mut bytes = Vec::new();
            // What it says it unpacks to may be a lie.
            archive
                .by_index(*i)?
                .take(left + 1)
                .read_to_end(&mut bytes)?;
            left = left
                .checked_sub(bytes.len() as u64)
                .ok_or_else(|| format!("{name} is too large"))?;
            let file = to.join(inside);
            fs::create_dir_all(file.parent().unwrap_or(&to))?;
            fs::write(file, bytes)?;
        }
        Ok(())
    })();
    if let Err(e) = unpacked {
        let _ = fs::remove_dir_all(&to);
        return Err(e);
    }
    Ok(folder)
}

/// The Select World screen's button, in the browser only: a desktop has its file manager.
#[cfg(target_arch = "wasm32")]
pub(super) const BUTTON: u8 = 16;

#[cfg(target_arch = "wasm32")]
impl super::Title {
    /// Asks the browser for a zip; [`Self::poll_import`] takes it.
    pub(super) fn pick_import() {
        horizon_os::web::pick_file("world", ".zip,application/zip");
    }

    /// The world the player picked, once the browser has read it.
    pub(super) fn poll_import(&mut self) {
        if !matches!(self.mode, super::Mode::Select { .. }) {
            return;
        }
        let Some((name, zip)) = horizon_os::web::take_picked_named("world") else {
            return;
        };
        match import(&self.saves, &name, &zip, |called| {
            self.target_folder(called)
        }) {
            Ok(folder) => self.return_to_list(Some(&folder)),
            Err(e) => self.failed(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zipped(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn saves(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("horizon-import-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_backup_comes_back_as_a_world() {
        let saves = saves("backup");
        let zip = zipped(&[
            ("My World/level.dat", b"level"),
            ("My World/region/r.0.0.mca", b"region"),
            ("My World/session.lock", b"lock"),
            ("My World/datapacks/a/level.dat", b"not this one"),
        ]);
        let folder = import(&saves, "2026-12-22_My World.zip", &zip, |called| {
            assert_eq!(called, "My World");
            "My World (1)".into()
        })
        .unwrap();
        let world = saves.join(folder);
        assert_eq!(fs::read(world.join("level.dat")).unwrap(), b"level");
        assert_eq!(fs::read(world.join("region/r.0.0.mca")).unwrap(), b"region");
        assert!(!world.join("session.lock").exists());
        fs::remove_dir_all(saves).unwrap();
    }

    #[test]
    fn a_world_without_a_folder_takes_the_zips_name() {
        let saves = saves("flat");
        let zip = zipped(&[("level.dat", b"level")]);
        let folder = import(&saves, "Castle.zip", &zip, str::to_owned).unwrap();
        assert_eq!(folder, "Castle");
        assert!(saves.join("Castle/level.dat").exists());
        fs::remove_dir_all(saves).unwrap();
    }

    #[test]
    fn what_holds_no_world_or_leaves_its_folder_is_refused() {
        let saves = saves("bad");
        let none = zipped(&[("notes.txt", b"hello")]);
        assert!(import(&saves, "a.zip", &none, str::to_owned).is_err());
        let out = zipped(&[("w/level.dat", b"level"), ("../../out.txt", b"x")]);
        assert!(import(&saves, "b.zip", &out, str::to_owned).is_err());
        assert!(import(&saves, "c.zip", b"not a zip", str::to_owned).is_err());
        assert_eq!(fs::read_dir(&saves).unwrap().count(), 0);
        fs::remove_dir_all(saves).unwrap();
    }
}
