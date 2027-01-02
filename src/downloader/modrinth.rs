use anyhow::{Context, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::{download_file_with_progress, http_client, verify_hash};
use crate::core::config::LoaderType;

const MODRINTH_API_URL: &str = "https://api.modrinth.com/v2";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModrinthSearchResult {
    pub hits: Vec<ModrinthSearchHit>,
    pub total_hits: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModrinthSearchHit {
    pub slug: String,
    pub title: String,
    pub description: String,
    pub client_side: String,
    pub server_side: String,
    pub icon_url: Option<String>,
    pub downloads: u64,
    pub project_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModrinthVersion {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub version_number: String,
    /// "release", "beta" o "alpha".
    #[serde(default)]
    pub version_type: String,
    /// Data ISO-8601 in UTC: l'ordine alfabetico è quello cronologico.
    #[serde(default)]
    pub date_published: String,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    pub files: Vec<ModrinthFile>,
    pub dependencies: Vec<ModrinthDependency>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModrinthFile {
    pub url: String,
    pub filename: String,
    pub primary: bool,
    pub size: u64,
    /// Hash del file: Modrinth fornisce sempre `sha1` e `sha512`.
    #[serde(default)]
    pub hashes: HashMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModrinthDependency {
    pub version_id: Option<String>,
    pub project_id: Option<String>,
    pub dependency_type: String, // "required", "optional", "incompatible"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModrinthProject {
    pub slug: String,
    pub title: String,
    pub client_side: String,
    pub server_side: String,
    #[serde(default)]
    pub project_type: String,
}

/// Dove e per cosa installare: versione MC, loader Modrinth compatibili e
/// cartella di destinazione (`mods/` o `plugins/`).
#[derive(Debug, Clone)]
pub struct InstallTarget {
    pub mc_version: String,
    pub loaders: Vec<String>,
    pub project_type: String,
    pub dir: PathBuf,
}

impl InstallTarget {
    /// Target per il server nella directory data. Errore per Vanilla, che non
    /// carica né mod né plugin.
    pub fn for_server(server_dir: &Path, mc_version: &str, loader: &LoaderType) -> Result<Self> {
        let sub = loader.content_dir().with_context(|| {
            "Il server Vanilla non supporta mod né plugin: passa a Fabric/NeoForge/Forge (mod) o Paper/Purpur (plugin) con 'gsmm upgrade'."
        })?;
        Ok(Self {
            mc_version: mc_version.to_string(),
            loaders: loader
                .modrinth_loaders()
                .into_iter()
                .map(String::from)
                .collect(),
            project_type: loader.modrinth_project_type().to_string(),
            dir: server_dir.join(sub),
        })
    }
}

/// Nome file sicuro: solo il basename, deve essere un .jar.
pub(super) fn safe_filename(name: &str) -> Option<String> {
    let base = Path::new(name.trim())
        .file_name()?
        .to_string_lossy()
        .to_string();
    (base.to_lowercase().ends_with(".jar") && base != ".jar").then_some(base)
}

/// Jar presenti in una cartella, riconosciuti tramite hash su Modrinth.
#[derive(Debug, Default)]
pub struct IdentifiedJars {
    /// (file, sha512, versione Modrinth installata)
    pub known: Vec<(PathBuf, String, ModrinthVersion)>,
    pub unknown: Vec<PathBuf>,
}

pub struct ModrinthClient {
    client: Client,
    base_url: String,
}

impl ModrinthClient {
    pub fn new() -> Self {
        Self {
            client: http_client(),
            base_url: MODRINTH_API_URL.to_string(),
        }
    }

    #[cfg(test)]
    pub fn with_base_url(base_url: &str) -> Self {
        Self {
            client: Client::builder().no_proxy().build().unwrap(),
            base_url: base_url.to_string(),
        }
    }

    /// GET che distingue "non esiste" (404 → None) dagli errori di rete/API.
    async fn get_optional<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<Option<T>> {
        let res = self
            .client
            .get(format!("{}{}", self.base_url, path))
            .query(query)
            .send()
            .await
            .context("Modrinth non raggiungibile")?;
        if res.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !res.status().is_success() {
            anyhow::bail!("Modrinth ha risposto {} per {}", res.status(), path);
        }
        Ok(Some(res.json().await.with_context(|| {
            format!("Risposta di Modrinth non valida per {}", path)
        })?))
    }

    pub(super) async fn find_project(&self, id: &str) -> Result<Option<ModrinthProject>> {
        self.get_optional(&format!("/project/{}", id), &[]).await
    }

    pub(super) async fn find_version(&self, id: &str) -> Result<Option<ModrinthVersion>> {
        self.get_optional(&format!("/version/{}", id), &[]).await
    }

    /// Versioni del progetto per il target (vuoto se non ce ne sono o se il
    /// progetto è stato rimosso da Modrinth).
    pub(super) async fn versions_for(
        &self,
        project_id: &str,
        target: &InstallTarget,
    ) -> Result<Vec<ModrinthVersion>> {
        let query = [
            (
                "game_versions",
                serde_json::to_string(&[&target.mc_version])?,
            ),
            ("loaders", serde_json::to_string(&target.loaders)?),
        ];
        Ok(self
            .get_optional(&format!("/project/{}/version", project_id), &query)
            .await?
            .unwrap_or_default())
    }

    /// Scarica un file e lo mette in `dest` solo dopo averne verificato l'hash:
    /// un download corrotto non tocca il file già presente.
    pub(super) async fn download_verified(
        &self,
        file: &ModrinthFile,
        dest: &Path,
        label: &str,
    ) -> Result<()> {
        let tmp = dest.with_extension("gsmm-new");
        download_file_with_progress(&self.client, &file.url, &tmp, label).await?;
        if let Some(expected) = file.hashes.get("sha512") {
            verify_hash(&tmp, expected, "sha512")?;
        } else if let Some(expected) = file.hashes.get("sha1") {
            verify_hash(&tmp, expected, "sha1")?;
        }
        tokio::fs::rename(&tmp, dest)
            .await
            .with_context(|| format!("Impossibile salvare {}", dest.display()))
    }

    /// Recupera i metadati del progetto (usato per capire se una mod è utilizzabile lato server).
    pub async fn get_project(&self, slug_or_id: &str) -> Result<ModrinthProject> {
        let url = format!("{}/project/{}", self.base_url, slug_or_id);
        let res = self.client.get(&url).send().await?;
        if !res.status().is_success() {
            anyhow::bail!(
                "Progetto '{}' non trovato su Modrinth: {}",
                slug_or_id,
                res.status()
            );
        }
        let project: ModrinthProject = res.json().await?;
        Ok(project)
    }

    pub async fn search(
        &self,
        query: &str,
        target: &InstallTarget,
        limit: u32,
    ) -> Result<Vec<ModrinthSearchHit>> {
        let mut facets = vec![format!(r#"["project_type:{}"]"#, target.project_type)];
        if !target.loaders.is_empty() {
            // Valori nello stesso array interno = OR (paper OR spigot OR bukkit)
            let ors: Vec<String> = target
                .loaders
                .iter()
                .map(|l| format!(r#""categories:{}""#, l))
                .collect();
            facets.push(format!("[{}]", ors.join(",")));
        }
        facets.push(format!(r#"["versions:{}"]"#, target.mc_version));

        let facets_json = format!("[{}]", facets.join(","));
        let url = format!("{}/search", self.base_url);

        let res: ModrinthSearchResult = self
            .client
            .get(&url)
            .query(&[
                ("query", query),
                ("facets", &facets_json),
                ("limit", &limit.to_string()),
            ])
            .send()
            .await?
            .json()
            .await
            .context("Impossibile effettuare la ricerca su Modrinth")?;

        Ok(res.hits)
    }

    pub async fn get_version_by_id(&self, version_id: &str) -> Result<ModrinthVersion> {
        let url = format!("{}/version/{}", self.base_url, version_id);
        let res = self.client.get(&url).send().await?;
        if !res.status().is_success() {
            anyhow::bail!(
                "Versione ID '{}' non trovata su Modrinth: {}",
                version_id,
                res.status()
            );
        }
        let version: ModrinthVersion = res.json().await?;
        Ok(version)
    }

    pub async fn get_compatible_version(
        &self,
        project_slug_or_id: &str,
        target: &InstallTarget,
    ) -> Result<ModrinthVersion> {
        let url = format!("{}/project/{}/version", self.base_url, project_slug_or_id);
        let game_versions_json = serde_json::to_string(&vec![&target.mc_version])?;
        let loaders_json = serde_json::to_string(&target.loaders)?;

        let res = self
            .client
            .get(&url)
            .query(&[
                ("game_versions", &game_versions_json),
                ("loaders", &loaders_json),
            ])
            .send()
            .await
            .with_context(|| format!("Errore chiamata Modrinth per '{}'", project_slug_or_id))?;

        if !res.status().is_success() {
            anyhow::bail!(
                "'{}' non trovato su Modrinth o errore API: {}",
                project_slug_or_id,
                res.status()
            );
        }

        let versions: Vec<ModrinthVersion> = res.json().await.with_context(|| {
            format!(
                "Errore nel parsing delle versioni per '{}'",
                project_slug_or_id
            )
        })?;

        // Modrinth le restituisce dalla più recente: preferisci il primo loader
        // dell'elenco (es. "paper" prima di "bukkit").
        let pick = target
            .loaders
            .iter()
            .find_map(|l| versions.iter().find(|v| v.loaders.contains(l)).cloned())
            .or_else(|| versions.first().cloned());

        pick.with_context(|| {
            format!(
                "Nessuna versione di '{}' compatibile con Minecraft {} ({})",
                project_slug_or_id,
                target.mc_version,
                target.loaders.join("/")
            )
        })
    }

    /// Riconosce i jar della cartella con la ricerca per hash
    /// (`POST /version_files`).
    pub async fn identify_jars(&self, dir: &Path) -> Result<IdentifiedJars> {
        // Hash in un thread a parte: con molte mod sono centinaia di MB.
        let scan = dir.to_path_buf();
        let by_hash =
            tokio::task::spawn_blocking(move || -> Result<HashMap<String, Vec<PathBuf>>> {
                let mut by_hash: HashMap<String, Vec<PathBuf>> = HashMap::new();
                if scan.exists() {
                    for entry in std::fs::read_dir(&scan)?.flatten() {
                        let path = entry.path();
                        let is_jar = path
                            .extension()
                            .map(|e| e.eq_ignore_ascii_case("jar"))
                            .unwrap_or(false);
                        if path.is_file() && is_jar {
                            by_hash
                                .entry(super::sha512_file(&path)?)
                                .or_default()
                                .push(path);
                        }
                    }
                }
                Ok(by_hash)
            })
            .await??;

        let mut out = IdentifiedJars::default();
        if by_hash.is_empty() {
            return Ok(out);
        }
        let body = serde_json::json!({
            "hashes": by_hash.keys().collect::<Vec<_>>(),
            "algorithm": "sha512",
        });
        let res = self
            .client
            .post(format!("{}/version_files", self.base_url))
            .json(&body)
            .send()
            .await
            .context("Modrinth non raggiungibile")?;
        if !res.status().is_success() {
            anyhow::bail!("Modrinth version_files ha risposto {}", res.status());
        }
        let map: HashMap<String, ModrinthVersion> = res.json().await?;
        for (hash, paths) in by_hash {
            for path in paths {
                match map.get(&hash) {
                    Some(v) => out.known.push((path, hash.clone(), v.clone())),
                    None => out.unknown.push(path),
                }
            }
        }
        out.known.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    /// Progetti Modrinth già presenti nella cartella: project_id → file.
    /// I jar non presenti su Modrinth vengono ignorati.
    pub async fn installed_projects(&self, dir: &Path) -> Result<HashMap<String, Vec<PathBuf>>> {
        let mut out: HashMap<String, Vec<PathBuf>> = HashMap::new();
        for (path, _, version) in self.identify_jars(dir).await?.known {
            out.entry(version.project_id).or_default().push(path);
        }
        Ok(out)
    }

    pub async fn install_mod_with_dependencies(
        &self,
        slug_or_id: &str,
        target: &InstallTarget,
        installed_projects: &mut HashSet<String>,
    ) -> Result<Vec<String>> {
        // Niente minuscole: gli ID progetto (es. "P7dR8mSH") distinguono le
        // maiuscole, e per gli slug ci pensa già Modrinth.
        let clean_slug = slug_or_id
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .to_string();
        if installed_projects.contains(&clean_slug) {
            return Ok(Vec::new());
        }

        // Evita di installare mod marcate come inutilizzabili lato server
        if let Ok(project) = self.get_project(&clean_slug).await {
            if project.server_side == "unsupported" {
                anyhow::bail!(
                    "'{}' è marcata come non supportata lato server su Modrinth (server_side: unsupported). Installazione annullata.",
                    clean_slug
                );
            }
        }

        let version = self.get_compatible_version(&clean_slug, target).await?;
        // Lo slug va segnato solo DOPO: se è già un ID progetto (dipendenze),
        // install_version_files lo crederebbe installato e non farebbe nulla.
        let files = self
            .install_version_files(&version, target, installed_projects)
            .await?;
        installed_projects.insert(clean_slug);
        Ok(files)
    }

    pub async fn install_version_files(
        &self,
        version: &ModrinthVersion,
        target: &InstallTarget,
        installed_projects: &mut HashSet<String>,
    ) -> Result<Vec<String>> {
        if installed_projects.contains(&version.project_id)
            || installed_projects.contains(&version.id)
        {
            return Ok(Vec::new());
        }

        // Primary file or first file
        let file = version
            .files
            .iter()
            .find(|f| f.primary)
            .or_else(|| version.files.first())
            .with_context(|| {
                format!(
                    "Nessun file scaricabile trovato per la versione {}",
                    version.name
                )
            })?;
        let filename = safe_filename(&file.filename).with_context(|| {
            format!(
                "Nome file non valido da Modrinth per {}: '{}'",
                version.name, file.filename
            )
        })?;

        tokio::fs::create_dir_all(&target.dir).await?;
        // Versioni precedenti dello stesso progetto già installate: vanno
        // rimosse DOPO il download, altrimenti due copie = crash all'avvio.
        let previous: Vec<PathBuf> = self
            .installed_projects(&target.dir)
            .await
            .ok()
            .and_then(|mut m| m.remove(&version.project_id))
            .unwrap_or_default();

        let target_path = target.dir.join(&filename);
        println!("Installazione [{}]...", filename);
        self.download_verified(file, &target_path, &filename)
            .await?;

        for old in previous {
            if old != target_path {
                println!(
                    "↳ Rimossa versione precedente: {}",
                    old.file_name().unwrap_or_default().to_string_lossy()
                );
                let _ = tokio::fs::remove_file(&old).await;
            }
        }

        installed_projects.insert(version.project_id.clone());
        installed_projects.insert(version.id.clone());

        let mut downloaded_files = vec![filename];

        // Dipendenze required: un errore qui NON deve essere silenzioso.
        for dep in &version.dependencies {
            if dep.dependency_type == "incompatible" {
                println!(
                    "⚠ ATTENZIONE: '{}' è INCOMPATIBILE con un altro progetto (project_id: {:?}). Non installarli insieme o il server andrà in crash.",
                    version.name, dep.project_id
                );
            }
            if dep.dependency_type != "required" {
                continue;
            }

            let mut handled = false;
            if let Some(ref ver_id) = dep.version_id {
                if installed_projects.contains(ver_id) {
                    handled = true;
                } else {
                    let dep_ver = self.get_version_by_id(ver_id).await.with_context(|| {
                        format!(
                            "Impossibile leggere la dipendenza richiesta (version_id: {}) di '{}'",
                            ver_id, version.name
                        )
                    })?;
                    if let Ok(dep_project) = self.get_project(&dep_ver.project_id).await {
                        if dep_project.server_side == "unsupported" {
                            anyhow::bail!(
                                "La dipendenza richiesta '{}' è marcata come client-only su Modrinth: '{}' non può funzionare su un server.",
                                dep_project.title,
                                version.name
                            );
                        }
                    }
                    println!("↳ Dipendenza richiesta: {}", dep_ver.name);
                    let mut dep_files =
                        Box::pin(self.install_version_files(&dep_ver, target, installed_projects))
                            .await
                            .map_err(|e| {
                                e.context(format!(
                                    "Installazione della dipendenza richiesta di '{}' fallita",
                                    version.name
                                ))
                            })?;
                    downloaded_files.append(&mut dep_files);
                    handled = true;
                }
            }

            if !handled {
                if let Some(ref proj_id) = dep.project_id {
                    if !installed_projects.contains(proj_id) {
                        println!("↳ Dipendenza richiesta (progetto): {}", proj_id);
                        let mut dep_files = Box::pin(self.install_mod_with_dependencies(
                            proj_id,
                            target,
                            installed_projects,
                        ))
                        .await
                        .map_err(|e| {
                            e.context(format!(
                                "Installazione della dipendenza richiesta '{}' di '{}' fallita",
                                proj_id, version.name
                            ))
                        })?;
                        downloaded_files.append(&mut dep_files);
                    }
                    handled = true;
                }
            }

            if !handled {
                anyhow::bail!(
                    "La versione '{}' dichiara una dipendenza required non risolvibile (version_id: {:?}, project_id: {:?}).",
                    version.name,
                    dep.version_id,
                    dep.project_id
                );
            }
        }

        Ok(downloaded_files)
    }

    pub async fn list_installed_mods(mods_dir: &Path) -> Result<Vec<String>> {
        let mut list = Vec::new();
        if !mods_dir.exists() {
            return Ok(list);
        }
        let mut entries = tokio::fs::read_dir(mods_dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            if path.is_file() {
                if let Some(ext) = path.extension() {
                    if ext.eq_ignore_ascii_case("jar") {
                        if let Some(name) = path.file_name() {
                            list.push(name.to_string_lossy().to_string());
                        }
                    }
                }
            }
        }
        list.sort();
        Ok(list)
    }
}

/// Trova il jar da rimuovere: nome file esatto, nome + ".jar", oppure un
/// unico file il cui nome inizia con lo slug (es. "lithium" →
/// "lithium-fabric-0.15.0.jar"). Solo basename: nessun path traversal.
pub fn resolve_installed_file(dir: &Path, name: &str) -> Result<PathBuf> {
    let base = Path::new(name.trim())
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty() && n != "..")
        .with_context(|| format!("Nome non valido: '{}'", name))?;
    for candidate in [base.clone(), format!("{}.jar", base)] {
        let p = dir.join(&candidate);
        if p.is_file() {
            return Ok(p);
        }
    }
    let lower = base.to_lowercase();
    let matches: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .filter(|p| {
                    let n = p
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_lowercase();
                    n.ends_with(".jar")
                        && n.starts_with(&lower)
                        && n[lower.len()..]
                            .chars()
                            .next()
                            .map(|c| matches!(c, '-' | '_' | '+' | '.'))
                            .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default();
    match matches.len() {
        1 => Ok(matches.into_iter().next().unwrap()),
        0 => anyhow::bail!("Nessun file '{}' trovato in {}", base, dir.display()),
        _ => anyhow::bail!(
            "'{}' corrisponde a più file ({}): specifica il nome completo.",
            base,
            matches
                .iter()
                .map(|p| p
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_sanitizing() {
        assert_eq!(
            safe_filename("lithium-0.1.jar").as_deref(),
            Some("lithium-0.1.jar")
        );
        assert_eq!(
            safe_filename("../../.gsmm.jar").as_deref(),
            Some(".gsmm.jar")
        );
        assert_eq!(safe_filename("evil.sh"), None);
        assert_eq!(safe_filename(".."), None);
    }

    #[test]
    fn target_dirs_per_loader() {
        let d = Path::new("/srv/mc");
        let t = InstallTarget::for_server(d, "26.4", &LoaderType::Paper).unwrap();
        assert_eq!(t.dir, d.join("plugins"));
        assert_eq!(t.project_type, "plugin");
        assert_eq!(t.loaders[0], "paper");
        let t = InstallTarget::for_server(d, "26.4", &LoaderType::Fabric).unwrap();
        assert_eq!(t.dir, d.join("mods"));
        assert!(InstallTarget::for_server(d, "26.4", &LoaderType::Vanilla).is_err());
    }

    #[test]
    fn resolve_by_slug_prefix() {
        let dir = std::env::temp_dir().join(format!("gsmm-mods-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in [
            "lithium-fabric-0.15.jar",
            "lithiumextra-1.0.jar",
            "sodium-1.jar",
        ] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        assert_eq!(
            resolve_installed_file(&dir, "lithium").unwrap(),
            dir.join("lithium-fabric-0.15.jar")
        );
        assert_eq!(
            resolve_installed_file(&dir, "sodium-1.jar").unwrap(),
            dir.join("sodium-1.jar")
        );
        assert!(resolve_installed_file(&dir, "../sodium-1.jar").is_ok());
        assert!(resolve_installed_file(&dir, "../../etc/passwd").is_err());
        assert!(resolve_installed_file(&dir, "nope").is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
