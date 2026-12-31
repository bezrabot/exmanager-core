//! Binary originals live only in the open vault, separate from the text book.

use super::{Opened, Refusal};
use matters_in_files::batch::ensure_dir;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// A local upload, either an existing file or bytes received over a private pipe.
pub enum Upload<'a> {
    File(&'a Path),
    Bytes(&'a [u8]),
}

impl Opened<'_> {
    /// Under the data lock, publish the original and its source together.
    /// The first delivery wins; a retry ignores any replacement upload.
    pub(crate) fn keep_recording(
        &self,
        id: &str,
        source: &str,
        upload: Option<Upload<'_>>,
        limit: usize,
    ) -> Result<PathBuf, Refusal> {
        let vault = self.own_history()?.parent().expect("history is in vault");
        let recordings = vault.join("recordings");
        ensure_dir(&recordings).map_err(super::plan::refused)?;
        sync_directory(vault).map_err(unavailable)?;
        let entry = recordings.join(id);
        match fs::symlink_metadata(&entry) {
            Ok(meta) if meta.is_dir() => {
                let source_path = entry.join("source");
                if !fs::symlink_metadata(&source_path).is_ok_and(|meta| meta.is_file())
                    || fs::read_to_string(source_path).map_err(unavailable)? != source
                {
                    return Err(Refusal::Invalid(
                        "stored recording source does not match".into(),
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let upload = upload.ok_or_else(|| {
                    Refusal::Invalid(
                        "no original was stored; supply --recording for the first delivery".into(),
                    )
                })?;
                let from_file;
                let audio = match upload {
                    Upload::File(path) => {
                        from_file = read_recording(path, limit)?;
                        &from_file
                    }
                    Upload::Bytes(bytes) => checked_audio(bytes, limit)?,
                };
                let stage = recordings.join(format!(".pending-{id}"));
                // An unpublished stage can be left by an interrupted process.
                // The data lock prevents clearing an upload another process is writing.
                match fs::remove_dir_all(&stage) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(unavailable(error)),
                }
                ensure_dir(&stage).map_err(super::plan::refused)?;
                write_new(&stage.join("source"), source.as_bytes()).map_err(unavailable)?;
                write_new(&stage.join("recording.ogg"), audio).map_err(unavailable)?;
                sync_directory(&stage).map_err(unavailable)?;
                fs::rename(&stage, &entry).map_err(unavailable)?;
            }
            Ok(_) => {
                return Err(Refusal::Invalid(
                    "recording entry is not a directory".into(),
                ));
            }
            Err(error) => return Err(unavailable(error)),
        }
        // Also complete the sync if an earlier process stopped after the rename.
        sync_directory(&recordings).map_err(unavailable)?;
        let original = entry.join("recording.ogg");
        if !fs::symlink_metadata(&original).is_ok_and(|meta| meta.is_file()) {
            return Err(Refusal::Invalid(
                "stored recording is not a regular file".into(),
            ));
        }
        Ok(original)
    }
}

pub(crate) fn read_recording(path: &Path, limit: usize) -> Result<Vec<u8>, Refusal> {
    if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
        return Err(Refusal::Invalid("recording is not a regular file".into()));
    }
    let file = File::open(path).map_err(unavailable)?;
    let mut bytes = Vec::new();
    file.take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(unavailable)?;
    checked_audio(&bytes, limit)?;
    Ok(bytes)
}

fn checked_audio(bytes: &[u8], limit: usize) -> Result<&[u8], Refusal> {
    if bytes.is_empty() || bytes.len() > limit {
        return Err(Refusal::Invalid(
            "recording is empty or over the configured size limit".into(),
        ));
    }
    Ok(bytes)
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn sync_directory(path: &Path) -> io::Result<()> {
    if cfg!(unix) {
        File::open(path)?.sync_all()?;
    }
    Ok(())
}

fn unavailable(error: io::Error) -> Refusal {
    Refusal::Invalid(format!("recording storage is unavailable: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_nonempty_recordings_within_the_limit_are_accepted() {
        assert_eq!(checked_audio(b"ab", 2).unwrap(), b"ab");
        assert!(checked_audio(b"abc", 2).is_err());
        assert!(checked_audio(b"", 2).is_err());
    }

    #[test]
    fn storage_error_does_not_name_the_recording() {
        assert_eq!(
            unavailable(io::Error::other("invented failure")).to_string(),
            "recording storage is unavailable: invented failure"
        );
    }
}
