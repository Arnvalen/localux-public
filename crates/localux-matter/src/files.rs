//! Écriture de fichiers qui résiste à une coupure de courant.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

/// Remplace `path` d'un seul coup : après une coupure, on relit l'ancien contenu ou le nouveau,
/// jamais un fichier tronqué. `secret` : lisible par son seul propriétaire (Unix).
pub fn write_atomic(path: &Path, contents: &[u8], secret: bool) -> io::Result<()> {
    let mut name = path
        .file_name()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
        .to_os_string();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    // Reste d'une écriture interrompue : le recréer garantit ses droits d'accès.
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if secret {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = secret;
    let mut file = options.open(&tmp)?;
    file.write_all(contents)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    // Le renommage lui-même doit atteindre le stockage.
    #[cfg(unix)]
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_the_file_and_leaves_no_temporary() {
        let dir = std::env::temp_dir().join(format!("localux-files-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.key");
        // Reste d'une écriture interrompue, lisible par tous.
        fs::write(dir.join("a.key.tmp"), "tronq").unwrap();
        write_atomic(&path, b"un", true).unwrap();
        write_atomic(&path, b"deux", true).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"deux");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
