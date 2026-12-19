use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Entry nel registro globale di GSMM
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerEntry {
    /// Nome identificativo del server (es. "survival", "creative")
    pub name: String,
    /// Percorso assoluto alla cartella del server
    pub path: PathBuf,
}

/// Registro globale di tutti i server gestiti da GSMM.
/// Salvato in ~/.config/gsmm/registry.json
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Registry {
    pub servers: Vec<ServerEntry>,
}

fn registry_path() -> Result<PathBuf> {
    // I test chiamano register()/unregister(), che salvano: senza questo
    // `cargo test` svuotava il registro VERO dell'utente.
    #[cfg(test)]
    {
        Ok(std::env::temp_dir()
            .join(format!("gsmm-test-registry-{}", std::process::id()))
            .join("registry.json"))
    }
    #[cfg(not(test))]
    {
        registry_path_real()
    }
}

#[cfg(not(test))]
fn registry_path_real() -> Result<PathBuf> {
    let config_dir = dirs::config_dir().ok_or_else(|| {
        anyhow::anyhow!("Impossibile trovare la directory di configurazione utente")
    })?;
    Ok(config_dir.join("gsmm").join("registry.json"))
}

impl Registry {
    /// Carica il registro dal disco. Se non esiste, restituisce un registro vuoto.
    pub fn load() -> Result<Self> {
        Self::load_from_path(&registry_path()?)
    }

    /// Carica il registro da un percorso esplicito (usato anche nei test).
    pub fn load_from_path(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("Impossibile leggere il registro da '{}'", path.display()))?;
        let reg: Registry = serde_json::from_str(&content)
            .with_context(|| "Errore nel parsing del registro GSMM")?;
        Ok(reg)
    }

    /// Salva il registro su disco (scrittura atomica: tmp + rename).
    pub fn save(&self) -> Result<()> {
        self.save_to_path(&registry_path()?)
    }

    /// Salva il registro su un percorso esplicito (usato anche nei test).
    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = serde_json::to_string_pretty(self)?;
        let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
        std::fs::write(&tmp, content)
            .with_context(|| format!("Impossibile salvare il registro in '{}'", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| {
            format!(
                "Impossibile finalizzare il registro in '{}'",
                path.display()
            )
        })?;
        Ok(())
    }

    /// Aggiunge o aggiorna un server nel registro.
    pub fn register(&mut self, name: &str, path: &Path) -> Result<()> {
        let abs_path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());

        // Rimuovi eventuali voci duplicate per nome o percorso
        self.servers
            .retain(|s| s.name != name && s.path != abs_path);

        self.servers.push(ServerEntry {
            name: name.to_string(),
            path: abs_path,
        });
        self.save()
    }

    /// Rimuove un server dal registro per nome.
    pub fn unregister(&mut self, name: &str) -> Result<bool> {
        let before = self.servers.len();
        self.servers.retain(|s| s.name != name);
        let removed = self.servers.len() < before;
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    /// Cerca un server per nome.
    pub fn find_by_name(&self, name: &str) -> Option<&ServerEntry> {
        self.servers.iter().find(|s| s.name == name)
    }

    /// Cerca un server per percorso (confronta il percorso canonico).
    #[allow(dead_code)]
    pub fn find_by_path(&self, path: &Path) -> Option<&ServerEntry> {
        let abs = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.servers.iter().find(|s| s.path == abs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_registry() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gsmm-test-reg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("registry.json")
    }

    #[test]
    fn register_unregister_roundtrip() {
        let path = temp_registry();
        let mut reg = Registry::default();

        let server_dir =
            std::env::temp_dir().join(format!("gsmm-test-srv-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&server_dir).unwrap();

        reg.register("survival", &server_dir).unwrap();
        reg.save_to_path(&path).unwrap();

        let loaded = Registry::load_from_path(&path).unwrap();
        assert_eq!(loaded.servers.len(), 1);
        assert_eq!(loaded.servers[0].name, "survival");
        assert!(loaded.find_by_name("survival").is_some());
        assert!(loaded.find_by_name("creative").is_none());

        let mut loaded_mut = loaded;
        assert!(loaded_mut.unregister("survival").unwrap());
        assert!(!loaded_mut.unregister("survival").unwrap());
        loaded_mut.save_to_path(&path).unwrap();

        let final_reg = Registry::load_from_path(&path).unwrap();
        assert!(final_reg.servers.is_empty());

        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn register_replaces_same_name() {
        let mut reg = Registry::default();
        let dir = std::env::temp_dir().join(format!("gsmm-test-srv-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        reg.register("test", &dir).unwrap();
        reg.register("test", &dir).unwrap();
        assert_eq!(reg.servers.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_missing_file_returns_empty() {
        let path = temp_registry();
        let reg = Registry::load_from_path(&path).unwrap();
        assert!(reg.servers.is_empty());
    }
}
