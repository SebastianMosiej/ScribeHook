//! Everything derived from `--data-root` and the credential service.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use scribehook_core::paths::{archive_dir_in, work_dir_in};
use scribehook_core::secrets::{KeyringStore, SecretError};
use scribehook_core::settings::{self, Settings};

pub struct Ctx {
    pub root: PathBuf,
    pub settings_path: PathBuf,
    /// Job directory used when the settings name none.
    pub default_work_dir: PathBuf,
    /// Archive directory used when the settings name none.
    pub default_archive_dir: PathBuf,
    pub service: String,
    pub secrets: Arc<KeyringStore>,
}

impl Ctx {
    pub fn new(root: PathBuf, service: &str) -> Self {
        Self {
            settings_path: root.join(settings::SETTINGS_FILE),
            default_work_dir: work_dir_in(&root),
            default_archive_dir: archive_dir_in(&root),
            root,
            service: service.to_owned(),
            secrets: Arc::new(KeyringStore::with_service(service)),
        }
    }

    /// Settings as stored; the form to save back.
    pub fn load(&self) -> Result<Settings> {
        let loaded =
            settings::load_or_recover(&self.settings_path).context("cannot read settings")?;
        if let Some(version) = loaded.newer {
            anyhow::bail!(
                "settings were written by a newer version (schema {version}); not changing them"
            );
        }
        if let Some(b) = loaded.moved_aside {
            println!("settings file was corrupt; kept as {}", b.display());
        }
        if !loaded.skipped.is_empty() {
            let kept = match &loaded.copy {
                Some(b) => format!("a copy of the file is at {}", b.display()),
                None => "no copy of the file could be kept".into(),
            };
            println!(
                "settings not understood, defaults used: {}; {kept}",
                loaded.skipped.join(", ")
            );
        }
        Ok(loaded.settings)
    }

    pub fn save(&self, s: &Settings) -> Result<()> {
        settings::save(&self.settings_path, s).context("cannot save settings")
    }

    /// Settings with the work and archive directories resolved under the data root, so
    /// nothing outside it is touched. Never save this form.
    pub fn effective(&self, s: &Settings) -> Settings {
        let mut e = s.clone();
        e.work_dir
            .get_or_insert_with(|| self.default_work_dir.clone());
        e.archive
            .dir
            .get_or_insert_with(|| self.default_archive_dir.clone());
        e
    }

    /// Tells the user which credential service a command is about to use.
    pub fn announce_service(&self) {
        println!("credential service: {}", self.service);
    }
}

/// Converts a secret-store error (a fixed code, never a secret) for `?`.
pub fn secret_err(e: SecretError) -> anyhow::Error {
    anyhow::anyhow!("{e}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn dirs_resolve_under_the_data_root() {
        let root = Path::new("data-root");
        let ctx = Ctx::new(root.to_owned(), "ScribeHook-test");
        assert_eq!(ctx.settings_path, root.join("settings.json"));
        let e = ctx.effective(&Settings::default());
        assert_eq!(e.effective_work_dir(), work_dir_in(root));
        assert_eq!(e.archive.effective_dir(), archive_dir_in(root));
    }

    #[test]
    fn configured_dirs_win() {
        let ctx = Ctx::new(PathBuf::from("data-root"), "ScribeHook-test");
        let s = Settings {
            work_dir: Some(PathBuf::from("elsewhere")),
            ..Settings::default()
        };
        let e = ctx.effective(&s);
        assert_eq!(e.effective_work_dir(), PathBuf::from("elsewhere"));
        assert_eq!(s.archive.dir, None, "the stored form is untouched");
    }
}
