//! Aggiornamento di mod e plugin installati.
//!
//! Tre fasi separate, così un errore di rete non lascia mai la cartella a metà:
//! 1. [`plan_updates`]: riconosce i jar per hash e sceglie le nuove versioni;
//! 2. [`StagedUpdate::download`]: scarica e verifica tutto in una cartella temporanea;
//! 3. [`StagedUpdate::commit`]: scambia i file, rimettendo tutto a posto se fallisce.
//!
//! I vecchi jar non vengono cancellati ma spostati in `backups/mods_<data>/`.

use anyhow::{Context, Result};
use futures_util::{StreamExt, TryStreamExt};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::modrinth::{
    safe_filename, InstallTarget, ModrinthClient, ModrinthFile, ModrinthVersion,
};

/// Quante cartelle `backups/mods_*` conservare.
const KEEP_OLD_MODS: usize = 5;
/// Richieste contemporanee a Modrinth (limite API: 300 al minuto).
const PARALLEL_REQUESTS: usize = 6;

/// Un file sostituito da una versione più recente.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdatedFile {
    pub old_file: String,
    pub new_file: String,
    pub old_version: String,
    pub new_version: String,
}

/// Riepilogo leggibile di un piano (mostrato da CLI e Web UI).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UpdateSummary {
    pub updated: Vec<UpdatedFile>,
    /// Nuove dipendenze richieste dalle versioni aggiornate.
    pub added: Vec<String>,
    pub up_to_date: Vec<String>,
    /// Nessuna versione per la versione di Minecraft/loader richiesti.
    pub incompatible: Vec<String>,
    /// Jar non riconosciuti da Modrinth: vanno controllati a mano.
    pub unknown: Vec<String>,
    /// Aggiornamenti possibili ma saltati, con il motivo.
    pub skipped: Vec<String>,
    /// Dove sono finiti i file sostituiti (solo ad aggiornamento fatto).
    #[serde(default)]
    pub old_files_dir: Option<String>,
}

impl UpdateSummary {
    pub fn has_changes(&self) -> bool {
        !self.updated.is_empty() || !self.added.is_empty()
    }
}

#[derive(Debug, Clone)]
struct Download {
    filename: String,
    file: ModrinthFile,
}

/// Piano di aggiornamento: cosa togliere e cosa scaricare.
#[derive(Debug, Clone, Default)]
pub struct UpdatePlan {
    pub summary: UpdateSummary,
    remove: Vec<PathBuf>,
    downloads: Vec<Download>,
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string()
}

/// Stabilità del canale: 0 = release, 1 = beta, 2 = alpha.
fn channel_rank(v: &ModrinthVersion) -> u8 {
    match v.version_type.as_str() {
        "alpha" => 2,
        "beta" => 1,
        _ => 0,
    }
}

fn supports(v: &ModrinthVersion, target: &InstallTarget) -> bool {
    v.game_versions.contains(&target.mc_version)
        && v.loaders.iter().any(|l| target.loaders.contains(l))
}

const LOADER_NAMES: [&str; 9] = [
    "neoforge", "fabric", "forge", "quilt", "purpur", "paper", "spigot", "bukkit", "folia",
];

/// Numero di versione senza il nome del loader: "1.2-paper" e "1.2-spigot"
/// sono la stessa uscita pubblicata due volte.
fn release_key(v: &ModrinthVersion) -> String {
    let mut key = v.version_number.to_lowercase();
    for l in LOADER_NAMES {
        key = key.replace(l, "");
    }
    alnum(&key)
}

/// Più recente tra le candidate. Se la stessa uscita è pubblicata per più
/// loader vince il primo dell'elenco (es. "paper" prima di "bukkit").
fn newest<'a>(
    candidates: &[&'a ModrinthVersion],
    target: &InstallTarget,
) -> Option<&'a ModrinthVersion> {
    let latest = candidates
        .iter()
        .max_by(|a, b| a.date_published.cmp(&b.date_published))?;
    let key = release_key(latest);
    let twins: Vec<_> = candidates
        .iter()
        .filter(|v| release_key(v) == key)
        .collect();
    target.loaders.iter().find_map(|l| {
        twins
            .iter()
            .filter(|v| v.loaders.contains(l))
            .max_by(|a, b| a.date_published.cmp(&b.date_published))
            .map(|v| **v)
    })
}

/// Migliore versione per il target, dalla più stabile: release, beta, alpha.
fn best_version<'a>(
    versions: &'a [ModrinthVersion],
    target: &InstallTarget,
) -> Option<&'a ModrinthVersion> {
    (0..=2).find_map(|rank| {
        let c: Vec<_> = versions
            .iter()
            .filter(|v| supports(v, target) && channel_rank(v) == rank)
            .collect();
        newest(&c, target)
    })
}

#[derive(Debug, PartialEq)]
enum Choice<'a> {
    Update(&'a ModrinthVersion),
    UpToDate,
    Incompatible,
}

/// Se la versione installata funziona già sul target si passa solo a una più
/// recente e almeno altrettanto stabile; altrimenti serve la migliore disponibile.
fn choose<'a>(
    current: &ModrinthVersion,
    versions: &'a [ModrinthVersion],
    target: &InstallTarget,
) -> Choice<'a> {
    if !supports(current, target) {
        return best_version(versions, target).map_or(Choice::Incompatible, Choice::Update);
    }
    let c: Vec<_> = versions
        .iter()
        .filter(|v| supports(v, target) && channel_rank(v) <= channel_rank(current))
        .collect();
    match newest(&c, target) {
        Some(v) if v.id != current.id && v.date_published > current.date_published => {
            Choice::Update(v)
        }
        _ => Choice::UpToDate,
    }
}

fn primary_file(v: &ModrinthVersion) -> Option<&ModrinthFile> {
    v.files.iter().find(|f| f.primary).or(v.files.first())
}

/// Parte del nome prima del numero di versione ("EssentialsXChat-2.20.jar" →
/// "essentialsxchat"), per abbinare i file secondari tra due versioni.
fn name_stem(name: &str) -> String {
    let lower = name.to_lowercase();
    let lower = lower.trim_end_matches(".jar");
    let mut out = String::new();
    for part in lower.split(['-', '_', '+', ' ']) {
        let digits = part
            .strip_prefix("mc")
            .or(part.strip_prefix('v'))
            .unwrap_or(part);
        if digits.starts_with(|c: char| c.is_ascii_digit()) {
            break;
        }
        out.push_str(part);
    }
    out
}

/// Il file di `new` che corrisponde a quello installato. Un progetto può
/// pubblicare più jar per versione (moduli): vanno sostituiti uno a uno.
fn matching_file<'a>(
    current: &ModrinthVersion,
    hash: &str,
    new: &'a ModrinthVersion,
) -> Option<&'a ModrinthFile> {
    let installed = current
        .files
        .iter()
        .find(|f| f.hashes.get("sha512").is_some_and(|h| h == hash));
    match (installed, primary_file(current)) {
        (Some(i), Some(p)) if i.filename != p.filename => {
            let stem = name_stem(&i.filename);
            new.files
                .iter()
                .find(|f| safe_filename(&f.filename).is_some() && name_stem(&f.filename) == stem)
        }
        _ => primary_file(new),
    }
}

fn to_download(file: &ModrinthFile, version: &ModrinthVersion) -> Result<Download> {
    let filename = safe_filename(&file.filename).with_context(|| {
        format!(
            "Nome file non valido da Modrinth per {}: '{}'",
            version.name, file.filename
        )
    })?;
    Ok(Download {
        filename,
        file: file.clone(),
    })
}

fn alnum(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// true se il jar sembra essere proprio il progetto `slug`: il nome prima della
/// versione deve coincidere, a parte il loader ("create-fabric-6.jar" sì,
/// "createaddition-1.jar" no).
fn is_jar_of(file: &str, slug: &str) -> bool {
    let (stem, slug) = (alnum(&name_stem(file)), alnum(slug));
    !slug.is_empty()
        && stem
            .strip_prefix(&slug)
            .is_some_and(|rest| rest.is_empty() || LOADER_NAMES.contains(&rest))
}

/// Dipendenze richieste da `root` e non ancora presenti, risolte ricorsivamente.
/// `Ok(Err(motivo))` = non soddisfacibile; `Err` = errore di rete.
async fn missing_dependencies(
    client: &ModrinthClient,
    root: &ModrinthVersion,
    target: &InstallTarget,
    present: &HashSet<String>,
    unknown: &[String],
    notes: &mut Vec<String>,
) -> Result<std::result::Result<Vec<ModrinthVersion>, String>> {
    let mut found: Vec<ModrinthVersion> = Vec::new();
    let mut seen: HashSet<String> = HashSet::from([root.project_id.clone()]);
    let mut queue = root.dependencies.clone();
    while let Some(dep) = queue.pop() {
        if dep.dependency_type != "required" {
            continue;
        }
        let pinned = match (&dep.version_id, &dep.project_id) {
            (_, Some(p)) if present.contains(p) || seen.contains(p) => continue,
            (Some(id), _) => client.find_version(id).await?,
            // Dipendenza esterna a Modrinth (solo nome file): non verificabile.
            (None, None) => continue,
            (None, Some(_)) => None,
        };
        let Some(project_id) = dep
            .project_id
            .clone()
            .or_else(|| pinned.as_ref().map(|v| v.project_id.clone()))
        else {
            return Ok(Err("una dipendenza richiesta non esiste più".into()));
        };
        if present.contains(&project_id) || !seen.insert(project_id.clone()) {
            continue;
        }
        let Some(project) = client.find_project(&project_id).await? else {
            return Ok(Err("una dipendenza richiesta non esiste più".into()));
        };
        // Già presente ma scaricata altrove (es. CurseForge): non duplicarla.
        if let Some(file) = unknown.iter().find(|u| is_jar_of(u, &project.slug)) {
            notes.push(format!(
                "{}: dipendenza richiesta, considerata già presente ({})",
                project.title, file
            ));
            continue;
        }
        if project.server_side == "unsupported" {
            return Ok(Err(format!(
                "richiede '{}', che funziona solo sul client",
                project.title
            )));
        }
        let version = match pinned.filter(|v| supports(v, target)) {
            Some(v) => v,
            None => {
                let all = client.versions_for(&project_id, target).await?;
                match best_version(&all, target) {
                    Some(v) => v.clone(),
                    None => {
                        return Ok(Err(format!(
                            "richiede '{}', senza una versione per Minecraft {}",
                            project.title, target.mc_version
                        )))
                    }
                }
            }
        };
        queue.extend(version.dependencies.clone());
        found.push(version);
    }
    Ok(Ok(found))
}

/// Confronta i jar installati con Modrinth e prepara il piano per `target`.
/// Non modifica nulla su disco. Un errore di rete è un errore, non una mod
/// "incompatibile".
pub async fn plan_updates(client: &ModrinthClient, target: &InstallTarget) -> Result<UpdatePlan> {
    let installed = client.identify_jars(&target.dir).await?;
    let mut plan = UpdatePlan::default();
    plan.summary.unknown = installed.unknown.iter().map(|p| file_name(p)).collect();
    plan.summary.unknown.sort();

    // progetto → file installati, in ordine stabile
    let mut projects: BTreeMap<String, Vec<(PathBuf, String, ModrinthVersion)>> = BTreeMap::new();
    for (path, hash, version) in installed.known {
        projects
            .entry(version.project_id.clone())
            .or_default()
            .push((path, hash, version));
    }

    let requests: Vec<_> = projects
        .keys()
        .cloned()
        .map(|id| async move {
            let versions = client.versions_for(&id, target).await?;
            Ok::<_, anyhow::Error>((id, versions))
        })
        .collect();
    let versions: HashMap<String, Vec<ModrinthVersion>> = futures_util::stream::iter(requests)
        .buffer_unordered(PARALLEL_REQUESTS)
        .try_collect()
        .await?;

    let mut present: HashSet<String> = projects.keys().cloned().collect();
    let mut added: Vec<Download> = Vec::new();

    for (id, files) in &projects {
        let names = || files.iter().map(|(p, _, _)| file_name(p));
        // Con due copie della stessa mod fa fede la più recente.
        let Some((_, _, current)) = files
            .iter()
            .max_by(|a, b| a.2.date_published.cmp(&b.2.date_published))
        else {
            continue;
        };
        let new = match choose(current, &versions[id], target) {
            Choice::Update(v) => v,
            Choice::UpToDate => {
                plan.summary.up_to_date.extend(names());
                continue;
            }
            Choice::Incompatible => {
                plan.summary.incompatible.extend(names());
                continue;
            }
        };

        let mut notes = Vec::new();
        let unknown = &plan.summary.unknown;
        let deps =
            match missing_dependencies(client, new, target, &present, unknown, &mut notes).await? {
                Ok(d) => {
                    plan.summary.skipped.extend(notes);
                    d
                }
                Err(reason) => {
                    for n in names() {
                        plan.summary.skipped.push(format!("{}: {}", n, reason));
                    }
                    if !supports(current, target) {
                        plan.summary.incompatible.extend(names());
                    }
                    continue;
                }
            };

        for (path, hash, version) in files {
            let Some(file) = matching_file(version, hash, new) else {
                plan.summary.skipped.push(format!(
                    "{}: la versione {} non contiene più questo file",
                    file_name(path),
                    new.version_number
                ));
                if !supports(version, target) {
                    plan.summary.incompatible.push(file_name(path));
                }
                continue;
            };
            let dl = to_download(file, new)?;
            plan.summary.updated.push(UpdatedFile {
                old_file: file_name(path),
                new_file: dl.filename.clone(),
                old_version: version.version_number.clone(),
                new_version: new.version_number.clone(),
            });
            plan.remove.push(path.clone());
            // Due copie della stessa mod diventano un solo file nuovo
            if !plan.downloads.iter().any(|d| d.file.url == dl.file.url) {
                plan.downloads.push(dl);
            }
        }
        for v in deps {
            let file = primary_file(&v)
                .with_context(|| format!("Nessun file scaricabile per {}", v.name))?;
            added.push(to_download(file, &v)?);
            present.insert(v.project_id.clone());
        }
    }

    plan.summary.added = added.iter().map(|d| d.filename.clone()).collect();
    plan.downloads.extend(added);
    plan.summary.up_to_date.sort();
    plan.summary.incompatible.sort();
    plan.summary
        .updated
        .sort_by(|a, b| a.old_file.cmp(&b.old_file));
    Ok(plan)
}

/// Sposta un file; se `mods/` è un link verso un altro disco, copia e cancella.
fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    if let Err(e) = std::fs::copy(from, to) {
        let _ = std::fs::remove_file(to);
        return Err(e);
    }
    if let Err(e) = std::fs::remove_file(from) {
        let _ = std::fs::remove_file(to);
        return Err(e);
    }
    Ok(())
}

/// Stesso file su disco? Su Windows e macOS "Mod.jar" e "mod.jar" lo sono.
fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

/// Scambio avvenuto, ancora annullabile finché lo [`StagedUpdate`] esiste.
#[derive(Debug, Default)]
pub struct Committed {
    /// Cartella con i file sostituiti (se ce ne sono).
    pub old_dir: Option<PathBuf>,
    moves: Vec<(PathBuf, PathBuf)>,
}

impl Committed {
    /// Rimette i vecchi file al loro posto; restituisce quelli non ripristinati.
    pub fn rollback(self) -> Vec<String> {
        let lost = undo_moves(&self.moves);
        if let Some(d) = self.old_dir {
            let _ = std::fs::remove_dir(d); // solo se vuota
        }
        lost
    }
}

fn undo_moves(moves: &[(PathBuf, PathBuf)]) -> Vec<String> {
    moves
        .iter()
        .rev()
        .filter(|(from, to)| move_file(to, from).is_err())
        .map(|(_, to)| to.display().to_string())
        .collect()
}

/// File già scaricati e verificati, pronti per lo scambio. La cartella
/// temporanea viene eliminata anche se l'aggiornamento si interrompe.
pub struct StagedUpdate {
    plan: UpdatePlan,
    target_dir: PathBuf,
    staging: PathBuf,
}

impl Drop for StagedUpdate {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.staging);
    }
}

impl StagedUpdate {
    pub async fn download(
        client: &ModrinthClient,
        server_dir: &Path,
        target: &InstallTarget,
        plan: UpdatePlan,
    ) -> Result<Self> {
        let staged = Self {
            plan,
            target_dir: target.dir.clone(),
            staging: server_dir.join(format!(".gsmm-mods-{}", uuid::Uuid::new_v4())),
        };
        staged.check_names()?;
        if !staged.plan.downloads.is_empty() {
            tokio::fs::create_dir_all(&staged.staging).await?;
        }
        for d in &staged.plan.downloads {
            client
                .download_verified(&d.file, &staged.staging.join(&d.filename), &d.filename)
                .await?;
        }
        Ok(staged)
    }

    /// I nuovi nomi non devono sovrascrivere file che non stiamo sostituendo.
    fn check_names(&self) -> Result<()> {
        let mut seen = HashSet::new();
        for d in &self.plan.downloads {
            let dest = self.target_dir.join(&d.filename);
            if !seen.insert(d.filename.to_lowercase())
                || (dest.exists() && !self.plan.remove.iter().any(|r| same_file(r, &dest)))
            {
                anyhow::bail!(
                    "Esiste già un altro file chiamato '{}': spostalo o rimuovilo e riprova.",
                    d.filename
                );
            }
        }
        Ok(())
    }

    /// Scambia i file. Se qualcosa va storto i vecchi jar tornano al loro posto.
    pub fn commit(&self, server_dir: &Path) -> Result<Committed> {
        // Ricontrollo: il server potrebbe essere partito durante i download.
        if let Some(pid) = crate::core::process::running_java_pid(server_dir) {
            anyhow::bail!(
                "Il server è stato avviato nel frattempo (PID {}): mod non aggiornate. Arrestalo e riprova.",
                pid
            );
        }
        if self.plan.downloads.is_empty() && self.plan.remove.is_empty() {
            return Ok(Committed::default());
        }
        self.check_names()?;

        let backups = server_dir.join(crate::core::backup::BACKUPS_DIR_NAME);
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let old_dir = (secs..)
            .map(|s| backups.join(format!("mods_{}", s)))
            .find(|p| !p.exists())
            .context("Nessun nome libero per la copia delle vecchie mod")?;
        std::fs::create_dir_all(&old_dir)
            .with_context(|| format!("Impossibile creare {}", old_dir.display()))?;

        let mut moves: Vec<(PathBuf, PathBuf)> = Vec::new();
        for old in &self.plan.remove {
            moves.push((old.clone(), old_dir.join(file_name(old))));
        }
        for d in &self.plan.downloads {
            moves.push((
                self.staging.join(&d.filename),
                self.target_dir.join(&d.filename),
            ));
        }
        for (i, (from, to)) in moves.iter().enumerate() {
            if let Err(e) = move_file(from, to) {
                let lost = undo_moves(&moves[..i]);
                if !lost.is_empty() {
                    anyhow::bail!(
                        "Aggiornamento fallito su '{}' ({}) e questi file non sono tornati al loro posto: {}",
                        file_name(from),
                        e,
                        lost.join(", ")
                    );
                }
                let _ = std::fs::remove_dir(&old_dir);
                anyhow::bail!(
                    "Impossibile spostare '{}': {}. Nessuna mod è stata modificata.",
                    file_name(from),
                    e
                );
            }
        }
        prune_old_mods(&backups);
        let old_dir = if self.plan.remove.is_empty() {
            let _ = std::fs::remove_dir(&old_dir);
            None
        } else {
            Some(old_dir)
        };
        Ok(Committed { old_dir, moves })
    }
}

/// Conserva solo le ultime copie `backups/mods_<numero>/`.
fn prune_old_mods(backups: &Path) {
    let mut dirs: Vec<(u64, PathBuf)> = std::fs::read_dir(backups)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    Some((n.strip_prefix("mods_")?.parse().ok()?, e.path()))
                })
                .collect()
        })
        .unwrap_or_default();
    dirs.sort();
    let excess = dirs.len().saturating_sub(KEEP_OLD_MODS);
    for (_, d) in dirs.into_iter().take(excess) {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::LoaderType;
    use axum::{extract::Path as UrlPath, routing::get, routing::post, Json, Router};
    use serde_json::{json, Value};
    use std::sync::Arc;

    fn hash(data: &[u8]) -> String {
        use sha2::{Digest, Sha512};
        Sha512::digest(data)
            .iter()
            .map(|b| format!("{:02x}", b))
            .collect()
    }

    /// Versione finta: il contenuto di ogni file è il suo stesso nome.
    fn ver(base: &str, project: &str, n: u32, mc: &str, files: &[&str], deps: Value) -> Value {
        json!({
            "id": format!("{project}-v{n}"), "project_id": project,
            "name": format!("{project} {n}"), "version_number": n.to_string(),
            "version_type": "release", "date_published": format!("2026-01-{n:02}T00:00:00Z"),
            "game_versions": [mc], "loaders": ["fabric"], "dependencies": deps,
            "files": files.iter().enumerate().map(|(i, f)| json!({
                "url": format!("{base}/cdn/{f}"), "filename": f, "primary": i == 0,
                "size": f.len(), "hashes": {"sha512": hash(f.as_bytes())}
            })).collect::<Vec<_>>()
        })
    }

    /// Modrinth finto: tutte le risposte derivano dall'elenco di versioni.
    async fn mock(build: impl Fn(&str) -> Vec<Value>) -> ModrinthClient {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let all = Arc::new(build(&base));
        let (a, b, c) = (all.clone(), all.clone(), all.clone());
        let app = Router::new()
            .route(
                "/version_files",
                post(move |Json(body): Json<Value>| async move {
                    let mut out = serde_json::Map::new();
                    for h in body["hashes"].as_array().unwrap() {
                        for v in a.iter() {
                            for f in v["files"].as_array().unwrap() {
                                if f["hashes"]["sha512"] == *h {
                                    out.insert(h.as_str().unwrap().into(), v.clone());
                                }
                            }
                        }
                    }
                    Json(Value::Object(out))
                }),
            )
            .route(
                "/project/:id/version",
                get(move |UrlPath(id): UrlPath<String>| async move {
                    let l: Vec<Value> = b
                        .iter()
                        .filter(|v| v["project_id"] == *id)
                        .cloned()
                        .collect();
                    Json(l)
                }),
            )
            .route(
                "/project/:id",
                get(|UrlPath(id): UrlPath<String>| async move {
                    Json(json!({"slug": id, "title": id, "client_side": "optional",
                                "server_side": "required", "project_type": "mod"}))
                }),
            )
            .route(
                "/version/:id",
                get(move |UrlPath(id): UrlPath<String>| async move {
                    Json(c.iter().find(|v| v["id"] == *id).cloned())
                }),
            )
            .route(
                "/cdn/:f",
                get(|UrlPath(f): UrlPath<String>| async move {
                    if f.starts_with("corrotto") {
                        "altro".to_string()
                    } else {
                        f
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        ModrinthClient::with_base_url(&base)
    }

    struct Server(PathBuf);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    impl Server {
        fn new(jars: &[&str]) -> Self {
            let d = std::env::temp_dir().join(format!("gsmm-upd-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(d.join("mods")).unwrap();
            for j in jars {
                std::fs::write(d.join("mods").join(j), j).unwrap();
            }
            Self(d)
        }
        fn target(&self, mc: &str) -> InstallTarget {
            InstallTarget::for_server(&self.0, mc, &LoaderType::Fabric).unwrap()
        }
        fn mods(&self) -> Vec<String> {
            let mut l: Vec<String> = std::fs::read_dir(self.0.join("mods"))
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect();
            l.sort();
            l
        }
        fn leftovers(&self) -> bool {
            std::fs::read_dir(&self.0)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(".gsmm-mods-"))
        }
    }

    async fn run(client: &ModrinthClient, s: &Server, mc: &str) -> Result<UpdateSummary> {
        let target = s.target(mc);
        let plan = plan_updates(client, &target).await?;
        let summary = plan.summary.clone();
        StagedUpdate::download(client, &s.0, &target, plan)
            .await?
            .commit(&s.0)?;
        Ok(summary)
    }

    #[tokio::test]
    async fn updates_adds_dependencies_and_keeps_old_files() {
        let client = mock(|b| {
            vec![
                ver(b, "aaa", 1, "26.4", &["aaa-1.jar"], json!([])),
                ver(
                    b,
                    "aaa",
                    2,
                    "26.4.1",
                    &["aaa-2.jar"],
                    json!([{"project_id": "lib", "version_id": null, "dependency_type": "required"}]),
                ),
                ver(b, "lib", 3, "26.4.1", &["lib-3.jar"], json!([])),
                ver(b, "old", 1, "26.4", &["old-1.jar"], json!([])),
            ]
        })
        .await;
        let s = Server::new(&["aaa-1.jar", "old-1.jar", "mia.jar"]);
        let sum = run(&client, &s, "26.4.1").await.unwrap();
        assert_eq!(sum.updated.len(), 1);
        assert_eq!(sum.updated[0].new_version, "2");
        assert_eq!(sum.added, ["lib-3.jar"]);
        assert_eq!(sum.incompatible, ["old-1.jar"]);
        assert_eq!(sum.unknown, ["mia.jar"]);
        assert_eq!(s.mods(), ["aaa-2.jar", "lib-3.jar", "mia.jar", "old-1.jar"]);
        let old = std::fs::read_dir(s.0.join("backups"))
            .unwrap()
            .flatten()
            .next()
            .unwrap()
            .path();
        assert!(old.join("aaa-1.jar").is_file());
        assert!(!s.leftovers());

        // Seconda volta: niente da fare
        let again = run(&client, &s, "26.4.1").await.unwrap();
        assert!(!again.has_changes());
        assert_eq!(again.up_to_date, ["aaa-2.jar", "lib-3.jar"]);
    }

    #[tokio::test]
    async fn corrupt_download_changes_nothing() {
        let client = mock(|b| {
            vec![
                ver(b, "aaa", 1, "26.4", &["aaa-1.jar"], json!([])),
                ver(b, "aaa", 2, "26.4", &["aaa-2.jar"], json!([])),
                ver(b, "bbb", 1, "26.4", &["bbb-1.jar"], json!([])),
                ver(b, "bbb", 2, "26.4", &["corrotto-2.jar"], json!([])),
            ]
        })
        .await;
        let s = Server::new(&["aaa-1.jar", "bbb-1.jar"]);
        assert!(run(&client, &s, "26.4").await.is_err());
        assert_eq!(s.mods(), ["aaa-1.jar", "bbb-1.jar"]);
        assert!(!s.leftovers());
    }

    #[tokio::test]
    async fn install_keeps_id_case_and_existing_file() {
        let client = mock(|b| {
            vec![
                ver(
                    b,
                    "AbC",
                    1,
                    "26.4",
                    &["abc-1.jar"],
                    json!([{"project_id": "P7dR", "version_id": null, "dependency_type": "required"}]),
                ),
                ver(b, "P7dR", 1, "26.4", &["lib-1.jar"], json!([])),
                ver(b, "bad", 1, "26.4", &["corrotto.jar"], json!([])),
            ]
        })
        .await;
        let s = Server::new(&[]);
        let t = s.target("26.4");
        client
            .install_mod_with_dependencies("AbC", &t, &mut HashSet::new())
            .await
            .unwrap();
        assert_eq!(s.mods(), ["abc-1.jar", "lib-1.jar"]);

        // Un download corrotto non cancella il file funzionante con lo stesso nome
        std::fs::write(s.0.join("mods/corrotto.jar"), b"funziona").unwrap();
        assert!(client
            .install_mod_with_dependencies("bad", &t, &mut HashSet::new())
            .await
            .is_err());
        assert_eq!(
            std::fs::read(s.0.join("mods/corrotto.jar")).unwrap(),
            b"funziona"
        );
        assert_eq!(s.mods().len(), 3);
    }

    #[tokio::test]
    async fn failed_swap_rolls_back() {
        let client = mock(|b| {
            vec![
                ver(b, "aaa", 1, "26.4", &["aaa-1.jar"], json!([])),
                ver(b, "aaa", 2, "26.4", &["aaa-2.jar"], json!([])),
                ver(b, "bbb", 1, "26.4", &["bbb-1.jar"], json!([])),
                ver(b, "bbb", 2, "26.4", &["bbb-2.jar"], json!([])),
            ]
        })
        .await;
        let s = Server::new(&["aaa-1.jar", "bbb-1.jar"]);
        let target = s.target("26.4");
        let plan = plan_updates(&client, &target).await.unwrap();
        let staged = StagedUpdate::download(&client, &s.0, &target, plan)
            .await
            .unwrap();
        // L'ultimo file scaricato sparisce: lo scambio fallisce a metà
        std::fs::remove_file(staged.staging.join("bbb-2.jar")).unwrap();
        assert!(staged.commit(&s.0).is_err());
        assert_eq!(s.mods(), ["aaa-1.jar", "bbb-1.jar"]);
    }

    #[tokio::test]
    async fn multi_file_projects_and_duplicates() {
        let client = mock(|b| {
            vec![
                ver(
                    b,
                    "ess",
                    1,
                    "26.4",
                    &["Ess-1.0.jar", "EssChat-1.0.jar"],
                    json!([]),
                ),
                ver(
                    b,
                    "ess",
                    2,
                    "26.4",
                    &["Ess-2.0.jar", "EssChat-2.0.jar"],
                    json!([]),
                ),
                ver(b, "dup", 1, "26.4", &["dup-1.jar"], json!([])),
                ver(b, "dup", 2, "26.4", &["dup-2.jar"], json!([])),
                ver(b, "dup", 3, "26.4", &["dup-3.jar"], json!([])),
            ]
        })
        .await;
        let s = Server::new(&["Ess-1.0.jar", "EssChat-1.0.jar", "dup-1.jar", "dup-2.jar"]);
        run(&client, &s, "26.4").await.unwrap();
        assert_eq!(s.mods(), ["Ess-2.0.jar", "EssChat-2.0.jar", "dup-3.jar"]);
    }

    #[tokio::test]
    async fn never_overwrites_unrelated_file() {
        let client = mock(|b| {
            vec![
                ver(b, "aaa", 1, "26.4", &["aaa-1.jar"], json!([])),
                ver(b, "aaa", 2, "26.4", &["mia.jar"], json!([])),
            ]
        })
        .await;
        let s = Server::new(&["aaa-1.jar"]);
        std::fs::write(s.0.join("mods/mia.jar"), b"roba mia").unwrap();
        assert!(run(&client, &s, "26.4").await.is_err());
        assert_eq!(
            std::fs::read(s.0.join("mods/mia.jar")).unwrap(),
            b"roba mia"
        );
        assert_eq!(s.mods(), ["aaa-1.jar", "mia.jar"]);
    }

    #[tokio::test]
    async fn network_error_is_not_incompatible() {
        let client = ModrinthClient::with_base_url("http://127.0.0.1:1");
        let s = Server::new(&["aaa-1.jar"]);
        assert!(plan_updates(&client, &s.target("26.4")).await.is_err());
        // Cartella vuota: nessuna richiesta, nessun errore
        let empty = Server::new(&[]);
        assert!(plan_updates(&client, &empty.target("26.4")).await.is_ok());
    }

    #[test]
    fn prefers_stable_channels() {
        let t = InstallTarget::for_server(Path::new("/x"), "26.4", &LoaderType::Fabric).unwrap();
        let mk = |n: u32, mc: &str, kind: &str| -> ModrinthVersion {
            let mut v = ver("", "p", n, mc, &["p.jar"], json!([]));
            v["version_type"] = json!(kind);
            serde_json::from_value(v).unwrap()
        };
        let all = [mk(2, "26.4", "release"), mk(3, "26.4", "beta")];
        // Release installata: una beta più recente non è un aggiornamento
        assert_eq!(
            choose(&mk(2, "26.4", "release"), &all, &t),
            Choice::UpToDate
        );
        assert_eq!(
            choose(&mk(1, "26.4", "beta"), &all, &t),
            Choice::Update(&all[1])
        );
        // Cambio di versione: prima la release, la beta solo se non c'è altro
        assert_eq!(
            choose(&mk(1, "26.3", "release"), &all, &t),
            Choice::Update(&all[0])
        );
        assert_eq!(
            choose(&mk(1, "26.3", "release"), &all[1..], &t),
            Choice::Update(&all[1])
        );
        assert_eq!(
            choose(&mk(1, "26.3", "release"), &[], &t),
            Choice::Incompatible
        );
    }

    #[tokio::test]
    async fn committed_update_can_be_undone() {
        let client = mock(|b| {
            vec![
                ver(b, "aaa", 1, "26.4", &["aaa-1.jar"], json!([])),
                ver(b, "aaa", 2, "26.4", &["aaa-2.jar"], json!([])),
            ]
        })
        .await;
        let s = Server::new(&["aaa-1.jar"]);
        let target = s.target("26.4");
        let plan = plan_updates(&client, &target).await.unwrap();
        let staged = StagedUpdate::download(&client, &s.0, &target, plan)
            .await
            .unwrap();
        let done = staged.commit(&s.0).unwrap();
        assert_eq!(s.mods(), ["aaa-2.jar"]);
        assert!(done.rollback().is_empty());
        assert_eq!(s.mods(), ["aaa-1.jar"]);
        assert_eq!(std::fs::read_dir(s.0.join("backups")).unwrap().count(), 0);
    }

    #[test]
    fn newest_release_wins_over_preferred_loader() {
        let t = InstallTarget::for_server(Path::new("/x"), "26.4", &LoaderType::Paper).unwrap();
        let mk = |n: u32, mc: &str, loader: &str, number: &str| -> ModrinthVersion {
            let mut v = ver("", "p", n, mc, &["p.jar"], json!([]));
            v["id"] = json!(format!("{loader}-{n}"));
            v["loaders"] = json!([loader]);
            v["version_number"] = json!(number);
            serde_json::from_value(v).unwrap()
        };
        let all = [
            mk(1, "26.4", "paper", "1"),
            mk(3, "26.4", "spigot", "3"),
            mk(4, "26.4", "spigot", "4"),
        ];
        assert_eq!(choose(&all[1], &all, &t), Choice::Update(&all[2]));
        assert_eq!(
            choose(&mk(5, "26.3", "spigot", "5"), &all, &t),
            Choice::Update(&all[2])
        );
        // Stessa uscita per due loader: resta quella di Paper
        let twins = [
            mk(6, "26.4", "paper", "6-paper"),
            mk(7, "26.4", "spigot", "6-spigot"),
        ];
        assert_eq!(choose(&twins[0], &twins, &t), Choice::UpToDate);
        assert_eq!(choose(&all[1], &twins, &t), Choice::Update(&twins[0]));
    }

    #[test]
    fn unknown_jar_must_match_whole_name() {
        assert!(is_jar_of("create-fabric-6.0.jar", "create"));
        assert!(is_jar_of("create-mc1.21-6.0.jar", "create"));
        assert!(is_jar_of("fabric-api-0.170.0+26.4.jar", "fabric-api"));
        assert!(!is_jar_of("createaddition-1.jar", "create"));
        assert!(!is_jar_of("mia.jar", "create"));
    }

    #[test]
    fn prune_touches_only_our_folders() {
        let s = Server::new(&[]);
        let b = s.0.join("backups");
        for n in [
            "mods_1", "mods_2", "mods_3", "mods_4", "mods_5", "mods_10", "mods_mie",
        ] {
            std::fs::create_dir_all(b.join(n)).unwrap();
        }
        prune_old_mods(&b);
        assert!(!b.join("mods_1").exists());
        assert!(b.join("mods_2").exists() && b.join("mods_10").exists());
        assert!(b.join("mods_mie").exists());
    }
}
