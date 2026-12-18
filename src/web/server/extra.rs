//! API della nuova Web UI: giocatori, proprietà, backup, log salvati e
//! creazione di server. Modulo figlio di `server` per riusarne helper e stato.

use super::*;
use std::io::Read;

// ─── Helper comuni ──────────────────────────────────────────────────────────

fn bad(msg: impl Into<String>) -> ApiError {
    api_error(StatusCode::BAD_REQUEST, msg.into())
}
fn internal(e: impl std::fmt::Display) -> ApiError {
    api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// Nome file semplice (niente separatori né `..`): impedisce di uscire
/// dalla cartella a cui il nome si riferisce.
fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.contains(['/', '\\', '\0'])
        && name != "."
        && name != ".."
        && !name.starts_with('.')
}

/// Nome giocatore Minecraft valido (Java: 3-16 caratteri, lettere/cifre/_).
/// Accettiamo da 1 per i nomi offline; nessuno spazio o carattere che possa
/// iniettare un secondo comando.
fn is_valid_player(name: &str) -> bool {
    (1..=16).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn modified_rfc3339(meta: &std::fs::Metadata) -> Option<String> {
    let t = meta.modified().ok()?;
    let secs = t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
    Some(unix_to_rfc3339(secs))
}

/// Conversione UNIX → "YYYY-MM-DDTHH:MM:SSZ" senza dipendenze esterne.
fn unix_to_rfc3339(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Algoritmo civil_from_days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Esegue un comando sul server e, se possibile, ne restituisce la risposta.
/// Preferisce RCON (risposta diretta, funziona anche con server avviati da
/// un altro processo); altrimenti scrive sullo stdin del processo gestito qui
/// e attende la prima riga di log che soddisfa `expect`.
async fn run_server_command(
    dir: &Path,
    manager: &ServerManager,
    cmd: &str,
    expect: Option<fn(&str) -> bool>,
) -> Result<Option<String>, ApiError> {
    if crate::core::rcon::RconSettings::from_server_dir(dir).is_some() {
        if let Ok(out) = crate::core::rcon::exec(dir, cmd).await {
            return Ok(Some(out));
        }
    }
    if !manager.is_running().await {
        return Err(bad(
            "Il server non è in esecuzione (o è gestito altrove senza RCON attivo).",
        ));
    }
    let mut rx = manager.subscribe_logs();
    manager
        .send_command(cmd)
        .await
        .map_err(|e| bad(e.to_string()))?;
    let Some(matcher) = expect else {
        return Ok(None);
    };
    let wait = async {
        loop {
            match rx.recv().await {
                Ok(line) if matcher(&line) => return Some(line),
                Ok(_) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(_) => return None,
            }
        }
    };
    Ok(tokio::time::timeout(Duration::from_secs(3), wait)
        .await
        .ok()
        .flatten())
}

// ─── Giocatori ──────────────────────────────────────────────────────────────

#[derive(Serialize, Default)]
pub(super) struct PlayersResponse {
    running: bool,
    online: Option<Vec<String>>,
    max: Option<u32>,
    whitelist_enabled: bool,
    whitelist: Vec<String>,
    ops: Vec<String>,
    banned: Vec<String>,
}

/// Nomi da un file JSON di Minecraft (whitelist.json, ops.json, …).
fn names_from_json(dir: &Path, file: &str) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(dir.join(file)) else {
        return Vec::new();
    };
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str(&text) else {
        return Vec::new();
    };
    let mut names: Vec<String> = items
        .iter()
        .filter_map(|v| v.get("name").and_then(|n| n.as_str()).map(String::from))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

fn is_list_line(l: &str) -> bool {
    l.contains("players online")
}

/// Interpreta la risposta di `list`:
/// "There are 2 of a max of 20 players online: Alice, Bob"
/// (le versioni vecchie usano "There are 2/20 players online:").
pub(super) fn parse_list(out: &str) -> (Vec<String>, Option<u32>) {
    let out = out.trim();
    let body = out.split("]: ").last().unwrap_or(out);
    let max = regex::Regex::new(r"(?:max of |/)\s*(\d+)")
        .ok()
        .and_then(|re| re.captures(body))
        .and_then(|c| c[1].parse().ok());
    let names = body
        .split_once(':')
        .map(|(_, rest)| {
            rest.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    (names, max)
}

pub(super) async fn get_players(
    State(state): State<AppState>,
    Query(params): Query<ServerQuery>,
) -> Result<Json<PlayersResponse>, ApiError> {
    let (dir, manager) = resolve_manager(&state, params.server.as_deref()).await?;
    let props = crate::core::config::read_properties(&dir).unwrap_or_default();
    let mut resp = PlayersResponse {
        whitelist_enabled: props
            .get("white-list")
            .map(|v| v.trim() == "true")
            .unwrap_or(false),
        whitelist: names_from_json(&dir, "whitelist.json"),
        ops: names_from_json(&dir, "ops.json"),
        banned: names_from_json(&dir, "banned-players.json"),
        max: props.get("max-players").and_then(|v| v.trim().parse().ok()),
        ..Default::default()
    };
    resp.running =
        manager.is_running().await || crate::core::process::running_java_pid(&dir).is_some();
    if resp.running {
        if let Ok(Some(out)) = run_server_command(&dir, &manager, "list", Some(is_list_line)).await
        {
            let (names, max) = parse_list(&out);
            resp.online = Some(names);
            if max.is_some() {
                resp.max = max;
            }
        }
    }
    Ok(Json(resp))
}

#[derive(Deserialize)]
pub(super) struct PlayerActionPayload {
    #[serde(default)]
    server: Option<String>,
    action: String,
    #[serde(default)]
    player: String,
}

pub(super) async fn player_action(
    State(state): State<AppState>,
    Json(p): Json<PlayerActionPayload>,
) -> Result<Json<MessageResponse>, ApiError> {
    let (dir, manager) = resolve_manager(&state, p.server.as_deref()).await?;
    let name = p.player.trim();
    let needs_name = !matches!(p.action.as_str(), "whitelist_on" | "whitelist_off");
    if needs_name && !is_valid_player(name) {
        return Err(bad(
            "Nome giocatore non valido (lettere, cifre e _; max 16).",
        ));
    }
    let cmd = match p.action.as_str() {
        "op" => format!("op {name}"),
        "deop" => format!("deop {name}"),
        "kick" => format!("kick {name}"),
        "ban" => format!("ban {name}"),
        "pardon" => format!("pardon {name}"),
        "whitelist_add" => format!("whitelist add {name}"),
        "whitelist_remove" => format!("whitelist remove {name}"),
        "whitelist_on" => "whitelist on".to_string(),
        "whitelist_off" => "whitelist off".to_string(),
        other => return Err(bad(format!("Azione sconosciuta: {other}"))),
    };
    let out = run_server_command(&dir, &manager, &cmd, None).await?;
    let message = out
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("Comando inviato: /{cmd}"));
    Ok(Json(MessageResponse { message }))
}

// ─── server.properties ─────────────────────────────────────────────────────

#[derive(Serialize)]
pub(super) struct PropertiesResponse {
    properties: HashMap<String, String>,
}

pub(super) async fn get_properties(
    State(state): State<AppState>,
    Query(params): Query<ServerQuery>,
) -> Result<Json<PropertiesResponse>, ApiError> {
    let (dir, _) = resolve_manager(&state, params.server.as_deref()).await?;
    let properties = crate::core::config::read_properties(&dir)
        .map_err(|e| api_error(StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(PropertiesResponse { properties }))
}

#[derive(Deserialize)]
pub(super) struct PropertiesPayload {
    #[serde(default)]
    server: Option<String>,
    updates: HashMap<String, String>,
}

pub(super) async fn set_properties(
    State(state): State<AppState>,
    Json(p): Json<PropertiesPayload>,
) -> Result<Json<MessageResponse>, ApiError> {
    let (dir, _) = resolve_manager(&state, p.server.as_deref()).await?;
    if !dir.join("server.properties").exists() {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            "server.properties non trovato: avvia il server almeno una volta.".into(),
        ));
    }
    let key_ok = |k: &str| {
        !k.is_empty()
            && k.len() <= 100
            && k.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
    };
    let mut updates: Vec<(&str, String)> = Vec::new();
    for (k, v) in &p.updates {
        if !key_ok(k) {
            return Err(bad(format!("Chiave non valida: {k}")));
        }
        if v.contains(['\n', '\r']) {
            return Err(bad(format!("Valore non valido per {k}: niente a capo.")));
        }
        // La porta è gestita da .gsmm.json e risincronizzata a ogni avvio
        if k == "server-port" || k == "query.port" {
            return Err(bad(
                "La porta si cambia dalle impostazioni GSMM, non da qui.",
            ));
        }
        updates.push((k.as_str(), v.clone()));
    }
    let changed = crate::core::config::set_properties(&dir, &updates)
        .await
        .map_err(internal)?;
    Ok(Json(MessageResponse {
        message: if changed {
            "Proprietà salvate. Riavvia il server per applicarle.".into()
        } else {
            "Nessuna modifica.".into()
        },
    }))
}

// ─── Backup ─────────────────────────────────────────────────────────────────

#[derive(Serialize)]
pub(super) struct BackupEntry {
    name: String,
    size_mb: f64,
    created: Option<String>,
}

pub(super) async fn list_backups(
    State(state): State<AppState>,
    Query(params): Query<ServerQuery>,
) -> Result<Json<Vec<BackupEntry>>, ApiError> {
    let (dir, _) = resolve_manager(&state, params.server.as_deref()).await?;
    let backups_dir = dir.join(crate::core::backup::BACKUPS_DIR_NAME);
    let list = crate::core::backup::list_backups(&dir)
        .await
        .map_err(internal)?;
    let mut out: Vec<BackupEntry> = list
        .into_iter()
        .map(|(name, size_mb)| {
            let created = std::fs::metadata(backups_dir.join(&name))
                .ok()
                .and_then(|m| modified_rfc3339(&m));
            BackupEntry {
                name,
                size_mb,
                created,
            }
        })
        .collect();
    out.sort_by(|a, b| b.created.cmp(&a.created).then(b.name.cmp(&a.name)));
    Ok(Json(out))
}

#[derive(Deserialize)]
pub(super) struct BackupPayload {
    #[serde(default)]
    server: Option<String>,
    name: String,
}

fn backup_path(dir: &Path, name: &str) -> Result<PathBuf, ApiError> {
    if !is_plain_file_name(name) {
        return Err(bad("Nome backup non valido."));
    }
    let path = dir.join(crate::core::backup::BACKUPS_DIR_NAME).join(name);
    if !crate::core::backup::is_gsmm_backup(&path) || !path.is_file() {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            format!("Backup '{name}' non trovato."),
        ));
    }
    Ok(path)
}

pub(super) async fn restore_backup(
    State(state): State<AppState>,
    Json(p): Json<BackupPayload>,
) -> Result<Json<MessageResponse>, ApiError> {
    let (dir, manager) = resolve_manager(&state, p.server.as_deref()).await?;
    let path = backup_path(&dir, &p.name)?;
    if manager.is_running().await {
        return Err(bad("Ferma il server prima di ripristinare un backup."));
    }
    crate::core::backup::restore_world_backup(&dir, &path, true)
        .await
        .map_err(|e| bad(e.to_string()))?;
    Ok(Json(MessageResponse {
        message: format!("Backup '{}' ripristinato.", p.name),
    }))
}

pub(super) async fn delete_backup(
    State(state): State<AppState>,
    Json(p): Json<BackupPayload>,
) -> Result<Json<MessageResponse>, ApiError> {
    let (dir, _) = resolve_manager(&state, p.server.as_deref()).await?;
    let path = backup_path(&dir, &p.name)?;
    tokio::fs::remove_file(&path).await.map_err(internal)?;
    Ok(Json(MessageResponse {
        message: format!("Backup '{}' eliminato.", p.name),
    }))
}

// ─── Log salvati (cartella logs/ di Minecraft) ─────────────────────────────

/// Limite di righe restituite per un singolo file (i log enormi vengono
/// troncati mostrando la parte finale, la più utile).
const LOG_MAX_LINES: usize = 20_000;
/// Limite di byte decompressi letti per file (protegge da file gz enormi).
const LOG_MAX_BYTES: u64 = 32 * 1024 * 1024;

fn is_log_name(name: &str) -> bool {
    is_plain_file_name(name) && (name.ends_with(".log") || name.ends_with(".log.gz"))
}

#[derive(Serialize)]
pub(super) struct LogEntry {
    name: String,
    size_kb: f64,
    modified: Option<String>,
    /// Ora del primo messaggio (avvio), "HH:MM:SS"
    start: Option<String>,
    /// Ora dell'ultimo messaggio (spegnimento o ultimo evento), "HH:MM:SS"
    end: Option<String>,
}

/// Orario "HH:MM:SS" all'inizio di una riga di log ("[10:21:03] ..." o "[10:21:03 INFO]: ...").
fn line_time(line: &str) -> Option<&str> {
    let t = line.strip_prefix('[')?.get(..8)?;
    let b = t.as_bytes();
    (b[2] == b':' && b[5] == b':' && t.bytes().filter(u8::is_ascii_digit).count() == 6).then_some(t)
}

/// Prima e ultima ora presenti nel log, leggendolo riga per riga.
fn log_time_span(path: &Path) -> (Option<String>, Option<String>) {
    use std::io::BufRead;
    let Ok(file) = std::fs::File::open(path) else {
        return (None, None);
    };
    let reader: Box<dyn BufRead> = if path.extension().is_some_and(|e| e == "gz") {
        Box::new(std::io::BufReader::new(
            flate2::read::GzDecoder::new(file).take(LOG_MAX_BYTES),
        ))
    } else {
        Box::new(std::io::BufReader::new(file.take(LOG_MAX_BYTES)))
    };
    let (mut first, mut last) = (None, None);
    for line in reader.split(b'\n').map_while(Result::ok) {
        let line = String::from_utf8_lossy(&line);
        if let Some(t) = line_time(&line) {
            if first.is_none() {
                first = Some(t.to_string());
            }
            last = Some(t.to_string());
        }
    }
    (first, last)
}

fn list_log_files(dir: &Path) -> Vec<(String, std::fs::Metadata)> {
    let Ok(rd) = std::fs::read_dir(dir.join("logs")) else {
        return Vec::new();
    };
    let mut files: Vec<(String, std::fs::Metadata)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let meta = e.metadata().ok()?;
            (meta.is_file() && is_log_name(&name)).then_some((name, meta))
        })
        .collect();
    // Più recenti prima (latest.log è sempre il più recente)
    files.sort_by(|a, b| {
        let latest = (b.0 == "latest.log").cmp(&(a.0 == "latest.log"));
        let ta = a.1.modified().ok();
        let tb = b.1.modified().ok();
        latest.then(tb.cmp(&ta)).then(b.0.cmp(&a.0))
    });
    files
}

/// Legge un file di log (anche .gz) come righe di testo.
fn read_log_lines(path: &Path) -> std::io::Result<Vec<String>> {
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    if path.extension().is_some_and(|e| e == "gz") {
        flate2::read::GzDecoder::new(file)
            .take(LOG_MAX_BYTES)
            .read_to_end(&mut buf)?;
    } else {
        file.take(LOG_MAX_BYTES).read_to_end(&mut buf)?;
    }
    Ok(String::from_utf8_lossy(&buf)
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect())
}

pub(super) async fn list_logs(
    State(state): State<AppState>,
    Query(params): Query<ServerQuery>,
) -> Result<Json<Vec<LogEntry>>, ApiError> {
    let (dir, _) = resolve_manager(&state, params.server.as_deref()).await?;
    let out = tokio::task::spawn_blocking(move || {
        list_log_files(&dir)
            .into_iter()
            .map(|(name, meta)| {
                let (start, end) = log_time_span(&dir.join("logs").join(&name));
                LogEntry {
                    size_kb: meta.len() as f64 / 1024.0,
                    modified: modified_rfc3339(&meta),
                    start,
                    end,
                    name,
                }
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(internal)?;
    Ok(Json(out))
}

#[derive(Deserialize)]
pub(super) struct LogQuery {
    #[serde(default)]
    server: Option<String>,
    name: String,
}

#[derive(Serialize)]
pub(super) struct LogContent {
    name: String,
    lines: Vec<String>,
    truncated: bool,
}

pub(super) async fn read_log(
    State(state): State<AppState>,
    Query(q): Query<LogQuery>,
) -> Result<Json<LogContent>, ApiError> {
    let (dir, _) = resolve_manager(&state, q.server.as_deref()).await?;
    if !is_log_name(&q.name) {
        return Err(bad("Nome file di log non valido."));
    }
    let path = dir.join("logs").join(&q.name);
    if !path.is_file() {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            format!("Log '{}' non trovato.", q.name),
        ));
    }
    let mut lines = tokio::task::spawn_blocking(move || read_log_lines(&path))
        .await
        .map_err(internal)?
        .map_err(internal)?;
    let truncated = lines.len() > LOG_MAX_LINES;
    if truncated {
        lines.drain(..lines.len() - LOG_MAX_LINES);
    }
    Ok(Json(LogContent {
        name: q.name,
        lines,
        truncated,
    }))
}

#[derive(Deserialize)]
pub(super) struct LogSearchQuery {
    #[serde(default)]
    server: Option<String>,
    q: String,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Serialize)]
pub(super) struct LogHit {
    file: String,
    line_no: usize,
    text: String,
}

#[derive(Serialize)]
pub(super) struct LogSearchResult {
    hits: Vec<LogHit>,
    files_scanned: usize,
    truncated: bool,
}

/// Cerca un testo (senza distinzione maiuscole) in tutti i log, dal più recente.
pub(super) async fn search_logs(
    State(state): State<AppState>,
    Query(q): Query<LogSearchQuery>,
) -> Result<Json<LogSearchResult>, ApiError> {
    let (dir, _) = resolve_manager(&state, q.server.as_deref()).await?;
    let needle = q.q.trim().to_lowercase();
    if needle.len() < 2 {
        return Err(bad("Scrivi almeno 2 caratteri da cercare."));
    }
    let limit = q.limit.unwrap_or(500).clamp(1, 2000);
    let res = tokio::task::spawn_blocking(move || {
        let mut hits = Vec::new();
        let mut files_scanned = 0;
        for (name, _) in list_log_files(&dir) {
            let Ok(lines) = read_log_lines(&dir.join("logs").join(&name)) else {
                continue;
            };
            files_scanned += 1;
            for (i, line) in lines.iter().enumerate() {
                if line.to_lowercase().contains(&needle) {
                    hits.push(LogHit {
                        file: name.clone(),
                        line_no: i + 1,
                        text: line.clone(),
                    });
                    if hits.len() >= limit {
                        return LogSearchResult {
                            hits,
                            files_scanned,
                            truncated: true,
                        };
                    }
                }
            }
        }
        LogSearchResult {
            hits,
            files_scanned,
            truncated: false,
        }
    })
    .await
    .map_err(internal)?;
    Ok(Json(res))
}

// ─── Creazione di un nuovo server ──────────────────────────────────────────

#[derive(Deserialize)]
pub(super) struct CreatePayload {
    name: String,
    path: String,
    #[serde(default)]
    version: Option<String>,
    loader: String,
    #[serde(default)]
    ram_mb: Option<u32>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    accept_eula: bool,
}

pub(super) async fn create_server(
    Json(p): Json<CreatePayload>,
) -> Result<Json<MessageResponse>, ApiError> {
    let name = p.name.trim();
    if name.is_empty()
        || name.len() > 64
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' '))
    {
        return Err(bad(
            "Nome non valido: usa lettere, cifre, spazi, - e _ (max 64).",
        ));
    }
    if !p.accept_eula {
        return Err(bad(
            "Devi accettare l'EULA di Minecraft per creare un server.",
        ));
    }
    let path = PathBuf::from(p.path.trim());
    if !path.is_absolute() {
        return Err(bad(
            "Indica il percorso completo della cartella (es. /home/utente/server).",
        ));
    }
    if path.join(crate::core::config::CONFIG_FILE_NAME).exists() {
        return Err(bad(
            "In questa cartella c'è già un server GSMM: usa \"Aggiungi server esistente\".",
        ));
    }
    if path.is_dir()
        && std::fs::read_dir(&path)
            .map(|mut d| d.next().is_some())
            .unwrap_or(false)
    {
        return Err(bad(
            "La cartella esiste e non è vuota: scegline una nuova o vuota.",
        ));
    }
    if Registry::load()
        .ok()
        .is_some_and(|r| r.find_by_name(name).is_some())
    {
        return Err(bad(format!("Esiste già un server chiamato '{name}'.")));
    }
    let port = p.port.unwrap_or(25565);
    if port < 1024 {
        return Err(bad("Usa una porta da 1024 in su (di solito 25565)."));
    }
    let version = p
        .version
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    crate::cli::commands::init_server_core(
        &path,
        name,
        version,
        &p.loader,
        p.ram_mb.unwrap_or(4096),
        port,
        None,
    )
    .await
    .map_err(internal)?;
    Ok(Json(MessageResponse {
        message: format!("Server '{name}' creato."),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modern_list() {
        let (n, m) = parse_list("There are 2 of a max of 20 players online: Alice, Bob_2");
        assert_eq!(n, vec!["Alice", "Bob_2"]);
        assert_eq!(m, Some(20));
    }

    #[test]
    fn parses_list_from_log_line_and_empty() {
        let (n, m) = parse_list("[10:00:00 INFO]: There are 0 of a max of 10 players online: ");
        assert!(n.is_empty());
        assert_eq!(m, Some(10));
        let (_, m) = parse_list("There are 1/8 players online:\nSteve");
        assert_eq!(m, Some(8));
    }

    #[test]
    fn rejects_unsafe_names() {
        assert!(!is_log_name("../server.properties"));
        assert!(!is_log_name("..\\x.log"));
        assert!(!is_log_name(".hidden.log"));
        assert!(is_log_name("2026-12-18-1.log.gz"));
        assert!(is_log_name("latest.log"));
        assert!(!is_valid_player("a b"));
        assert!(!is_valid_player("x;stop"));
        assert!(is_valid_player("Steve_99"));
    }

    #[test]
    fn reads_line_times() {
        assert_eq!(
            line_time("[10:21:03] [Server thread/INFO]: x"),
            Some("10:21:03")
        );
        assert_eq!(line_time("[10:21:03 INFO]: x"), Some("10:21:03"));
        assert_eq!(line_time("\tat foo.Bar"), None);
        assert_eq!(line_time("[Server] hi"), None);
    }

    #[test]
    fn rfc3339_conversion() {
        assert_eq!(unix_to_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(unix_to_rfc3339(1_766_053_800), "2025-12-18T10:30:00Z");
    }
}
