//! Preferencias de la aplicación. No guarda nada de los chats, salvo el identificador de los fijados.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum GroupBy {
    #[default]
    Folder,
    Date,
    Nothing,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum SortBy {
    #[default]
    Updated,
    Title,
}

/// El modo de permisos no se guarda a propósito: cada ventana empieza en el manual.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Settings {
    pub pinned: Vec<String>,
    pub group_by: GroupBy,
    pub sort_by: SortBy,
    /// Solo los chats usados en estos días; cero los muestra todos.
    pub recent_days: u64,
    pub model: Option<String>,
    pub effort: Option<String>,
}

const APP_FOLDER: &str = "claulite";
/// Nombre anterior de la aplicación: de ahí se leen las preferencias hasta que se guarden con el nuevo.
const OLD_APP_FOLDER: &str = "agent-lite";

fn file(app_folder: &str) -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|home| home.join(".config")))
    };
    Some(base?.join(app_folder).join("settings.json"))
}

/// Crea una carpeta vacía para un chat que no es de ningún proyecto.
///
/// Claude Code siempre trabaja en una carpeta. La de estos chats se guarda con los datos de la
/// aplicación, y `scratch-workspaces` es el nombre por el que se reconocen, el mismo que usa la app de Claude.
pub fn new_scratch_folder() -> std::io::Result<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|home| home.join(".local").join("share")))
    };
    let base = base.ok_or_else(|| std::io::Error::other("no encuentro la carpeta de datos"))?;
    create_scratch_in(
        &base.join(APP_FOLDER).join(SCRATCH),
        jiff::ZonedDateTime::now().strftime("%Y-%m-%d").to_string(),
    )
}

/// Carpeta que contiene las de los chats sin proyecto.
pub const SCRATCH: &str = "scratch-workspaces";

fn create_scratch_in(parent: &Path, day: String) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(parent)?;
    let mut number = 1;
    loop {
        let folder = parent.join(format!("{day}-{number}"));
        // `create_dir` falla si ya existe: así dos ventanas a la vez no comparten carpeta.
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => number += 1,
            Err(error) => return Err(error),
        }
    }
}

impl Settings {
    /// Lo que falte o no se entienda toma su valor por defecto.
    pub fn load() -> Self {
        match (file(APP_FOLDER), file(OLD_APP_FOLDER)) {
            (Some(path), Some(old)) => Self::load_first(&path, &old),
            _ => Self::default(),
        }
    }

    pub fn save(&self) {
        if let Some(path) = file(APP_FOLDER) {
            let _ = self.save_to(&path);
        }
    }

    /// El archivo anterior solo cuenta mientras no exista el nuevo, y no se modifica.
    fn load_first(path: &Path, old: &Path) -> Self {
        Self::load_from(if path.exists() { path } else { old })
    }

    fn load_from(path: &Path) -> Self {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let value: Value = serde_json::from_str(&text).unwrap_or_default();
        let text = |key: &str| value[key].as_str().map(str::to_string);
        Self {
            pinned: value["pinned"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|id| id.as_str().map(str::to_string))
                .collect(),
            group_by: match value["groupBy"].as_str() {
                Some("date") => GroupBy::Date,
                Some("none") => GroupBy::Nothing,
                _ => GroupBy::Folder,
            },
            sort_by: if value["sortBy"] == "title" { SortBy::Title } else { SortBy::Updated },
            recent_days: value["recentDays"].as_u64().unwrap_or(0),
            model: text("model"),
            effort: text("effort"),
        }
    }

    fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let value = json!({
            "pinned": self.pinned,
            "groupBy": match self.group_by {
                GroupBy::Folder => "folder",
                GroupBy::Date => "date",
                GroupBy::Nothing => "none",
            },
            "sortBy": match self.sort_by {
                SortBy::Updated => "updated",
                SortBy::Title => "title",
            },
            "recentDays": self.recent_days,
            "model": self.model,
            "effort": self.effort,
        });
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        // Se escribe aparte y se renombra: un corte a medias no deja el archivo roto.
        let partial = path.with_extension("tmp");
        std::fs::write(&partial, format!("{value:#}\n"))?;
        std::fs::rename(partial, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_a_round_trip_and_broken_files() {
        let folder = std::env::temp_dir().join(format!("claulite-settings-{}", std::process::id()));
        let path = folder.join("settings.json");
        assert_eq!(Settings::load_from(&path), Settings::default());
        let settings = Settings {
            pinned: vec!["a".into()],
            group_by: GroupBy::Date,
            sort_by: SortBy::Title,
            recent_days: 7,
            model: Some("opus".into()),
            effort: None,
        };
        settings.save_to(&path).unwrap();
        settings.save_to(&path).unwrap();
        assert_eq!(Settings::load_from(&path), settings);
        std::fs::write(&path, "{ roto").unwrap();
        assert_eq!(Settings::load_from(&path), Settings::default());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn keeps_the_settings_saved_under_the_old_name() {
        let folder = std::env::temp_dir().join(format!("claulite-rename-{}", std::process::id()));
        let (path, old) =
            (folder.join("new").join("settings.json"), folder.join("old").join("settings.json"));
        assert_eq!(Settings::load_first(&path, &old), Settings::default());
        let before = Settings { recent_days: 7, ..Settings::default() };
        before.save_to(&old).unwrap();
        assert_eq!(Settings::load_first(&path, &old), before);
        let after = Settings { recent_days: 30, ..Settings::default() };
        after.save_to(&path).unwrap();
        assert_eq!(Settings::load_first(&path, &old), after);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn every_chat_without_a_project_gets_its_own_folder() {
        let parent = std::env::temp_dir().join(format!("claulite-scratch-{}", std::process::id()));
        let first = create_scratch_in(&parent, "2026-12-31".into()).unwrap();
        let second = create_scratch_in(&parent, "2026-12-31".into()).unwrap();
        assert!(first.is_dir() && second.is_dir());
        assert_ne!(first, second);
        let _ = std::fs::remove_dir_all(&parent);
    }
}
