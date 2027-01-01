//! Rama y cambios sin confirmar de una carpeta. Solo lee.

use std::{fmt::Write as _, path::Path};

use crate::process;

/// Árbol vacío de Git: sirve de referencia cuando aún no hay ningún commit.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// Un archivo nuevo más grande no se muestra: suele ser generado.
const MAX_NEW_FILE: u64 = 512 * 1024;
const MAX_NEW_FILES: usize = 200;

fn git(folder: &Path, args: &[&str]) -> Option<String> {
    let output = process::hidden("git")
        // La configuración de un repositorio ajeno podría ejecutar programas al consultarlo.
        .args(["-c", "core.fsmonitor=false", "-c", "core.quotepath=false"])
        .args(args)
        .current_dir(folder)
        .output()
        .ok()?;
    output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Nombre que la persona puso en su configuración de Git.
pub fn user_name() -> Option<String> {
    let output = process::hidden("git").args(["config", "--global", "user.name"]).output().ok()?;
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string()).filter(|name| !name.is_empty())
}

/// Líneas añadidas y quitadas de una comparación.
pub fn count_lines(diff: &str) -> (usize, usize) {
    // Las cabeceras `+++` y `---` solo aparecen antes del primer bloque de cada archivo.
    let (mut added, mut removed, mut in_block) = (0, 0, false);
    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            in_block = false;
        } else if line.starts_with("@@") {
            in_block = true;
        } else if in_block {
            added += usize::from(line.starts_with('+'));
            removed += usize::from(line.starts_with('-'));
        }
    }
    (added, removed)
}

/// Nombre de la rama, o el commit si no hay ninguna. Nada si no es un repositorio.
pub fn branch(folder: &Path) -> Option<String> {
    let name = git(folder, &["symbolic-ref", "--short", "-q", "HEAD"])
        .or_else(|| git(folder, &["rev-parse", "--short", "HEAD"]))?;
    Some(name.trim().to_string()).filter(|name| !name.is_empty())
}

/// Cambios del árbol de trabajo respecto al último commit, con los archivos nuevos incluidos.
pub fn working_tree_diff(folder: &Path) -> Option<String> {
    let root = git(folder, &["rev-parse", "--show-toplevel"])?;
    let root = Path::new(root.trim());
    let base =
        if git(root, &["rev-parse", "-q", "--verify", "HEAD"]).is_some() { "HEAD" } else { EMPTY_TREE };
    let mut diff = git(root, &["diff", "--no-color", "--no-ext-diff", "--no-textconv", base])?;
    let untracked = git(root, &["ls-files", "--others", "--exclude-standard", "-z"]).unwrap_or_default();
    for name in untracked.split('\0').filter(|name| !name.is_empty()).take(MAX_NEW_FILES) {
        let path = root.join(name);
        // Los enlaces simbólicos podrían llevar fuera del repositorio.
        let small = path.symlink_metadata().is_ok_and(|data| data.is_file() && data.len() <= MAX_NEW_FILE);
        if small && let Ok(text) = std::fs::read_to_string(&path) {
            diff.push_str(&new_file_diff(name, &text));
        }
    }
    Some(diff)
}

fn new_file_diff(name: &str, text: &str) -> String {
    let mut diff = format!("diff --git a/{name} b/{name}\nnew file mode 100644\n");
    let count = text.lines().count();
    if count > 0 {
        let _ = writeln!(diff, "--- /dev/null\n+++ b/{name}\n@@ -0,0 +1,{count} @@");
        for line in text.lines() {
            let _ = writeln!(diff, "+{line}");
        }
    }
    diff
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_edited_and_new_files() {
        let folder = std::env::temp_dir().join(format!("agent-lite-git-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert!(git(&folder, &["init", "-q", "-b", "trunk"]).is_some());
        std::fs::write(folder.join("a.txt"), "uno\n").unwrap();
        assert_eq!(branch(&folder).as_deref(), Some("trunk"));
        // Sin commits todo es nuevo.
        assert!(working_tree_diff(&folder).unwrap().contains("+++ b/a.txt"));
        git(&folder, &["add", "."]).unwrap();
        git(&folder, &["-c", "user.name=x", "-c", "user.email=x@x", "commit", "-qm", "x"]).unwrap();
        assert_eq!(working_tree_diff(&folder).as_deref(), Some(""));
        std::fs::write(folder.join("a.txt"), "dos\n").unwrap();
        std::fs::write(folder.join("ñ.txt"), "nuevo\n").unwrap();
        let diff = working_tree_diff(&folder).unwrap();
        assert!(diff.contains("-uno\n+dos"));
        assert_eq!(count_lines(&diff), (2, 1));
        assert!(diff.contains("+++ b/ñ.txt\n@@ -0,0 +1,1 @@\n+nuevo\n"));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
