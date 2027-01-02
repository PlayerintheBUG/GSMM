use anyhow::Result;
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::{header, HeaderValue, Request, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use colored::*;
use futures_util::{SinkExt, StreamExt};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, RwLock};
use uuid::Uuid;

use crate::core::config::ServerConfig;
use crate::core::metrics::MetricsSample;
use crate::core::process::ServerManager;
use crate::downloader::modrinth::{resolve_installed_file, InstallTarget, ModrinthClient};
use crate::downloader::modupdate::UpdateSummary;
use crate::network::port_check::{generate_diagnostics_report, ServerCheckReport};
use crate::registry::Registry;

mod extra;

#[derive(RustEmbed)]
#[folder = "src/web/static/"]
struct Assets;

// ─── Stato condiviso ─────────────────────────────────────────────────────────

/// Durata di inattività dopo cui la sessione Web si considera scaduta.
const SESSION_TTL: Duration = Duration::from_secs(60 * 60);

#[derive(Clone)]
struct SessionState {
    ip: String,
    last_seen: Instant,
}

/// Stato globale della Web UI.
#[derive(Clone)]
pub struct AppState {
    /// Directory del server "locale" (usata quando gsmm web viene avviato dentro una cartella server)
    pub default_server_dir: Option<PathBuf>,
    /// Token di accesso generato all'avvio, richiesto per tutte le API e WebSocket
    pub token: Arc<String>,
    /// Sessione attiva: IP del dispositivo collegato + timestamp ultima attività
    session: Arc<Mutex<Option<SessionState>>>,
    /// Manager dei server, chiave = percorso canonico della directory
    managers: Managers,
    /// Segnale di arresto della Web UI: chiude i WebSocket aperti, che
    /// altrimenti terrebbero vivo il processo dopo Ctrl+C.
    shutdown: Arc<tokio::sync::watch::Sender<bool>>,
}

type ApiError = (StatusCode, Json<ErrorResponse>);

fn api_error(status: StatusCode, msg: String) -> ApiError {
    (status, Json(ErrorResponse { error: msg }))
}

fn canonical_path(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

// ─── Payload / Response types ────────────────────────────────────────────────

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    #[serde(default)]
    server: Option<String>,
}

#[derive(Deserialize)]
struct ServerQuery {
    server: Option<String>,
}

#[derive(Deserialize)]
struct CommandPayload {
    command: String,
    #[serde(default)]
    server: Option<String>,
}

#[derive(Deserialize)]
struct ModPayload {
    slug: String,
    #[serde(default)]
    server: Option<String>,
}

#[derive(Deserialize)]
struct ModRemovePayload {
    filename: String,
    #[serde(default)]
    server: Option<String>,
}

#[derive(Serialize)]
struct StatusResponse {
    running: bool,
}

#[derive(Serialize)]
struct ErrorResponse {
    error: String,
}

#[derive(Serialize)]
struct MessageResponse {
    message: String,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
struct UpgradeRequest {
    version: String,
    loader: Option<String>,
    backup: bool,
    #[serde(default)]
    allow_downgrade: bool,
    #[serde(default)]
    ignore_incompatible: bool,
    #[serde(default = "default_true")]
    update_mods: bool,
    #[serde(default)]
    server: Option<String>,
}

#[derive(Deserialize)]
struct RamRequest {
    ram_mb: u32,
    #[serde(default)]
    server: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct LoginPayload {
    token: String,
}

#[derive(Serialize, Deserialize)]
struct LoginResponse {
    ok: bool,
    message: String,
}

#[derive(Deserialize)]
struct StartPayload {
    #[serde(default)]
    server: Option<String>,
    /// RAM temporanea per questo avvio (MB)
    #[serde(default)]
    ram: Option<u32>,
}

#[derive(Deserialize)]
struct WsAuthPayload {
    token: String,
}

#[derive(Serialize)]
struct ServerListEntry {
    name: String,
    path: String,
    running: bool,
    /// true se il server gira ma è gestito da un altro processo GSMM
    /// (daemon/servizio): console e metriche non sono disponibili da qui.
    external: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    mc_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    loader: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_mb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu_percent: Option<f32>,
}

// ─── Helper ───────────────────────────────────────────────────────────────────

/// Restituisce la directory del server specificato (per nome nel registro o default).
async fn resolve_server_dir(
    state: &AppState,
    server_name: Option<&str>,
) -> Result<PathBuf, ApiError> {
    if let Some(name) = server_name {
        let reg = Registry::load()
            .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let entry = reg.find_by_name(name).ok_or_else(|| {
            api_error(
                StatusCode::NOT_FOUND,
                format!("Server '{}' non trovato nel registro.", name),
            )
        })?;
        Ok(entry.path.clone())
    } else {
        state.default_server_dir.clone().ok_or_else(|| {
            api_error(
                StatusCode::BAD_REQUEST,
                "Nessun server specificato e nessuna directory server di default.".to_string(),
            )
        })
    }
}

/// Restituisce la directory canonica e il manager associato (creandolo se necessario).
/// I manager sono chiave per percorso canonico: lo stesso server è SEMPRE gestito
/// dallo stesso ServerManager, sia come "default" sia via registro.
async fn resolve_manager(
    state: &AppState,
    server_name: Option<&str>,
) -> Result<(PathBuf, Arc<ServerManager>), ApiError> {
    let dir = resolve_server_dir(state, server_name).await?;
    let canon = canonical_path(&dir);
    let mut map = state.managers.write().await;
    let mgr = map
        .entry(canon.clone())
        .or_insert_with(|| Arc::new(ServerManager::new()))
        .clone();
    Ok((canon, mgr))
}

/// Verifica (e aggiorna) la sessione: solo il dispositivo collegato può usare le API.
/// Se non c'è nessuna sessione, la richiesta con token valido la rivendica (auto-login).
/// La sessione scade dopo SESSION_TTL di inattività HTTP.
async fn check_and_refresh_session(state: &AppState, client_ip: &str) -> Result<(), String> {
    let mut session = state.session.lock().await;
    match session.as_mut() {
        Some(s) if s.ip == client_ip => {
            s.last_seen = Instant::now();
            Ok(())
        }
        Some(s) => {
            let expired = s.last_seen.elapsed() > SESSION_TTL;
            if expired {
                // Sessione scaduta: il nuovo dispositivo prende il posto
                *session = Some(SessionState {
                    ip: client_ip.to_string(),
                    last_seen: Instant::now(),
                });
                Ok(())
            } else {
                Err(format!(
                    "Un altro dispositivo ({}) ha una sessione attiva.",
                    s.ip
                ))
            }
        }
        None => {
            // Prima richiesta con token valido: rivendica la sessione
            *session = Some(SessionState {
                ip: client_ip.to_string(),
                last_seen: Instant::now(),
            });
            Ok(())
        }
    }
}

/// Confronto a tempo costante: non rivela quanti caratteri iniziali del token
/// sono corretti tramite il tempo di risposta.
fn token_eq(provided: &str, expected: &str) -> bool {
    let (a, b) = (provided.as_bytes(), expected.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ─── Middleware autenticazione ────────────────────────────────────────────────

/// Middleware di autenticazione.
/// Pubblici: tutto ciò che NON è sotto /api/ (SPA + asset) e /api/login.
/// Protetti: /api/* e /ws (quest'ultimo valida il token nel primo messaggio WS).
async fn auth_middleware(
    State(state): State<AppState>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let path = req.uri().path();

    let is_public = path == "/api/login" || (!path.starts_with("/api/") && path != "/ws");
    if is_public {
        return next.run(req).await;
    }

    // /ws esegue l'autenticazione nel primo messaggio del socket
    if path == "/ws" {
        return next.run(req).await;
    }

    let provided = req
        .headers()
        .get("X-GSMM-Token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if !token_eq(provided, state.token.as_str()) {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "Token non valido o mancante.".to_string(),
        )
        .into_response();
    }

    // Lock di sessione: solo il dispositivo collegato può operare
    if let Some(info) = req
        .extensions()
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
    {
        let client_ip = info.0.ip().to_string();
        if let Err(msg) = check_and_refresh_session(&state, &client_ip).await {
            return api_error(StatusCode::CONFLICT, format!("Sessione bloccata: {}", msg))
                .into_response();
        }
    }

    next.run(req).await
}

// ─── Avvio server web ─────────────────────────────────────────────────────────

fn build_router(state: AppState) -> Router {
    Router::new()
        // Auth
        .route("/api/login", post(login_handler))
        .route("/api/logout", post(logout_handler))
        // Servers
        .route("/api/servers", get(list_servers))
        .route("/api/servers/register", post(register_server))
        .route("/api/servers/unregister", post(unregister_server))
        // Per-server operations (server specificato in query param o body)
        .route("/ws", get(ws_handler))
        .route("/api/config", get(get_config))
        .route("/api/status", get(get_status))
        .route("/api/stats", get(get_stats))
        .route("/api/stats/history", get(get_stats_history))
        .route("/api/start", post(start_server))
        .route("/api/stop", post(stop_server))
        .route("/api/command", post(send_command))
        .route("/api/mods/search", get(search_mods))
        .route("/api/mods/install", post(install_mod))
        .route("/api/mods/list", get(list_mods))
        .route("/api/mods/remove", post(remove_mod))
        .route(
            "/api/mods/updates",
            get(check_mod_updates).post(update_mods),
        )
        .route("/api/diagnostics", get(get_diagnostics))
        .route("/api/server/upgrade", post(upgrade_server))
        .route("/api/server/backup", post(trigger_backup))
        .route("/api/server/ram", post(update_ram))
        // Nuova Web UI: giocatori, proprietà, backup, log, creazione server
        .route("/api/servers/create", post(extra::create_server))
        .route("/api/players", get(extra::get_players))
        .route("/api/players/action", post(extra::player_action))
        .route(
            "/api/properties",
            get(extra::get_properties).post(extra::set_properties),
        )
        .route("/api/backups", get(extra::list_backups))
        .route("/api/backups/restore", post(extra::restore_backup))
        .route("/api/backups/delete", post(extra::delete_backup))
        .route("/api/logs", get(extra::list_logs))
        .route("/api/logs/read", get(extra::read_log))
        .route("/api/logs/search", get(extra::search_logs))
        .fallback(get(static_handler))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ))
        .with_state(state)
}

/// Mappa condivisa dei manager: chiave = percorso canonico della cartella server.
/// La usano sia la Web UI sia la TUI (`gsmm app`), così entrambe vedono e
/// controllano gli STESSI processi Minecraft.
pub type Managers = Arc<RwLock<HashMap<PathBuf, Arc<ServerManager>>>>;

pub fn new_managers() -> Managers {
    Arc::new(RwLock::new(HashMap::new()))
}

/// Restituisce (creandolo se serve) il manager del server in `dir`.
pub async fn manager_for(managers: &Managers, dir: &Path) -> Arc<ServerManager> {
    let canon = canonical_path(dir);
    let mut map = managers.write().await;
    map.entry(canon)
        .or_insert_with(|| Arc::new(ServerManager::new()))
        .clone()
}

/// Web UI avviata in background (usata da `gsmm web` e da `gsmm app`).
pub struct WebHandle {
    pub addr: SocketAddr,
    pub token: String,
    shutdown_tx: Arc<tokio::sync::watch::Sender<bool>>,
    task: tokio::task::JoinHandle<()>,
}

impl WebHandle {
    /// URL locale della dashboard.
    pub fn url(&self) -> String {
        let host = if self.addr.ip().is_unspecified() || self.addr.ip().is_loopback() {
            "localhost".to_string()
        } else {
            self.addr.ip().to_string()
        };
        format!("http://{}:{}", host, self.addr.port())
    }

    /// URL che fa il login automatico (il token sta nel frammento `#`,
    /// che il browser NON invia al server né salva nei log).
    pub fn login_url(&self) -> String {
        format!("{}/#token={}", self.url(), self.token)
    }

    /// Chiude i WebSocket aperti e ferma il server HTTP (non tocca i server Minecraft).
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(3), self.task).await;
    }
}

fn resolve_addr(host: &str, port: u16) -> Result<SocketAddr> {
    // Accetta sia IP ('0.0.0.0') sia hostname ('localhost'): SocketAddr::parse
    // non gestisce gli hostname e rendeva `gsmm web --host localhost` unusable.
    use std::net::ToSocketAddrs;
    let mut addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| anyhow::anyhow!("Host/porta non validi '{}:{}': {}", host, port, e))?
        .collect();
    // Preferisci IPv4 se l'hostname risolve a più indirizzi
    addrs.sort_by_key(|a| !a.is_ipv4());
    addrs
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("Nessun indirizzo risolvibile per '{}:{}'", host, port))
}

/// Avvia la Web UI in background. Se `port_fallback` è vero e la porta è
/// occupata, prova le 10 successive (comodo per `gsmm app`).
pub async fn spawn_web_server(
    server_dir: Option<&Path>,
    managers: Managers,
    port: u16,
    host: &str,
    port_fallback: bool,
) -> Result<WebHandle> {
    let token = Uuid::new_v4().to_string();
    let shutdown_tx = Arc::new(tokio::sync::watch::channel(false).0);

    let state = AppState {
        default_server_dir: server_dir.map(canonical_path),
        token: Arc::new(token.clone()),
        session: Arc::new(Mutex::new(None)),
        managers,
        shutdown: shutdown_tx.clone(),
    };
    let app = build_router(state);

    let tries = if port_fallback { 11 } else { 1 };
    let mut last_err = None;
    let mut bound = None;
    for i in 0..tries {
        let Some(p) = port.checked_add(i) else { break };
        let addr = resolve_addr(host, p)?;
        match tokio::net::TcpListener::bind(addr).await {
            Ok(l) => {
                bound = Some(l);
                break;
            }
            Err(e) => last_err = Some(e),
        }
    }
    let listener = match bound {
        Some(l) => l,
        None => {
            return Err(anyhow::anyhow!(
                "Impossibile aprire la porta {} su {}: {}",
                port,
                host,
                last_err.map(|e| e.to_string()).unwrap_or_default()
            ))
        }
    };
    let addr = listener.local_addr()?;

    let mut rx = shutdown_tx.subscribe();
    let task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let _ = rx.wait_for(|v| *v).await;
        })
        .await;
    });

    Ok(WebHandle {
        addr,
        token,
        shutdown_tx,
        task,
    })
}

pub async fn start_web_server(
    server_dir: Option<&Path>,
    port: u16,
    host: &str,
    open_browser: bool,
) -> Result<()> {
    let managers = new_managers();
    let web = spawn_web_server(server_dir, managers.clone(), port, host, false).await?;
    let addr = web.addr;
    let token = web.token.clone();

    println!(
        "{}",
        "═══════════════════════════════════════════════════════════".cyan()
    );
    println!(
        "{}",
        "       🌐 GSMM WEB INTERFACE AVVIATA CON SUCCESSO         "
            .green()
            .bold()
    );
    println!(
        "{}",
        "═══════════════════════════════════════════════════════════".cyan()
    );
    println!("• Indirizzo:  {}", format!("http://{}", addr).cyan().bold());
    println!("• Porta:      {}", port);
    println!();
    println!(
        "{}",
        "🔑 TOKEN DI ACCESSO (copialo nella pagina di login):"
            .yellow()
            .bold()
    );
    println!("  {}", token.white().bold());
    println!();
    println!(
        "{}",
        "  ⚠️  Il token cambia ad ogni avvio della Web UI.".yellow()
    );
    println!(
        "{}",
        "  ⚠️  Solo 1 dispositivo per volta può connettersi.".yellow()
    );
    if !host_is_local(host) {
        println!("{}", format!("  ⚠️  In ascolto su {} (non solo localhost): chi è nella tua rete può raggiungere la Web UI.", host).yellow().bold());
        println!(
            "{}",
            "     Usa 'gsmm web --host 127.0.0.1' per limitarlo alla macchina locale.".yellow()
        );
    }
    println!(
        "{}",
        "═══════════════════════════════════════════════════════════\n".cyan()
    );

    if open_browser && host_is_local(host) {
        // Login automatico: chi ha lanciato il comando è già sulla macchina
        let _ = open::that(web.login_url());
    }

    wait_shutdown_signal().await;
    println!(
        "{}",
        "Arresto della Web UI: salvataggio e arresto dei server avviati da qui...".yellow()
    );
    web.shutdown().await;
    stop_all_servers(&managers).await;
    println!("{}", "✓ Server arrestati.".green());
    Ok(())
}

/// Arresto graceful (con salvataggio) di tutti i server avviati da questo processo.
pub async fn stop_all_servers(managers: &Managers) {
    let list: Vec<Arc<ServerManager>> = managers.read().await.values().cloned().collect();
    let stops = list.into_iter().map(|m| async move {
        if m.is_running().await {
            let _ = m.stop().await;
        }
    });
    futures_util::future::join_all(stops).await;
}

pub async fn wait_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {},
                    _ = term.recv() => {},
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn host_is_local(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

// ─── Handler statici ──────────────────────────────────────────────────────────

async fn static_handler(uri: axum::http::Uri) -> impl IntoResponse {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };

    match Assets::get(path) {
        Some(content) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            (
                [(
                    header::CONTENT_TYPE,
                    HeaderValue::from_str(mime.as_ref()).unwrap(),
                )],
                content.data,
            )
                .into_response()
        }
        None => {
            if let Some(index) = Assets::get("index.html") {
                (
                    [(header::CONTENT_TYPE, HeaderValue::from_static("text/html"))],
                    index.data,
                )
                    .into_response()
            } else {
                (StatusCode::NOT_FOUND, "404 Not Found").into_response()
            }
        }
    }
}

// ─── Login / Logout ───────────────────────────────────────────────────────────

/// POST /api/login — verifica il token e registra la sessione del dispositivo.
async fn login_handler(
    State(state): State<AppState>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    Json(payload): Json<LoginPayload>,
) -> Json<LoginResponse> {
    if !token_eq(&payload.token, &state.token) {
        return Json(LoginResponse {
            ok: false,
            message: "Token non valido.".to_string(),
        });
    }

    let client_ip = addr.ip().to_string();
    let mut session = state.session.lock().await;

    match session.as_ref() {
        None => {
            *session = Some(SessionState {
                ip: client_ip.clone(),
                last_seen: Instant::now(),
            });
            Json(LoginResponse {
                ok: true,
                message: format!("Accesso autorizzato. Sessione attiva per {}.", client_ip),
            })
        }
        Some(s) if s.ip == client_ip => Json(LoginResponse {
            ok: true,
            message: "Sessione già attiva per questo dispositivo.".to_string(),
        }),
        Some(s) => {
            if s.last_seen.elapsed() > SESSION_TTL {
                *session = Some(SessionState {
                    ip: client_ip.clone(),
                    last_seen: Instant::now(),
                });
                Json(LoginResponse {
                    ok: true,
                    message: "Sessione precedente scaduta: accesso autorizzato.".to_string(),
                })
            } else {
                Json(LoginResponse {
                    ok: false,
                    message: format!(
                        "Un altro dispositivo ({}) è già connesso alla Web UI.",
                        s.ip
                    ),
                })
            }
        }
    }
}

/// POST /api/logout — rilascia la sessione del dispositivo chiamante.
async fn logout_handler(
    State(state): State<AppState>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
) -> Json<LoginResponse> {
    let client_ip = addr.ip().to_string();
    let mut session = state.session.lock().await;
    match session.as_ref() {
        Some(s) if s.ip == client_ip => {
            *session = None;
            Json(LoginResponse {
                ok: true,
                message: "Sessione rilasciata.".to_string(),
            })
        }
        Some(s) => Json(LoginResponse {
            ok: false,
            message: format!("La sessione appartiene a un altro dispositivo ({}).", s.ip),
        }),
        None => Json(LoginResponse {
            ok: true,
            message: "Nessuna sessione attiva.".to_string(),
        }),
    }
}

// ─── WebSocket ────────────────────────────────────────────────────────────────

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<SocketAddr>,
    Query(params): Query<ServerQuery>,
) -> Response {
    let server_name = params.server.clone();
    let client_ip = addr.ip().to_string();
    ws.on_upgrade(move |socket| handle_socket(socket, state, server_name, client_ip))
}

/// Il client deve inviare {"token": "..."} come primo messaggio: niente token in query string.
async fn handle_socket(
    socket: WebSocket,
    state: AppState,
    server_name: Option<String>,
    client_ip: String,
) {
    let mut socket = socket;

    // 1) Autenticazione sul primo messaggio (token + sessione singolo dispositivo)
    let first = tokio::time::timeout(Duration::from_secs(10), socket.recv()).await;
    let token_ok = match first {
        Ok(Some(Ok(Message::Text(text)))) => serde_json::from_str::<WsAuthPayload>(&text)
            .map(|p| token_eq(&p.token, &state.token))
            .unwrap_or(false),
        _ => false,
    };

    if !token_ok {
        let _ = socket
            .send(Message::Text(
                "{\"error\":\"Token non valido o mancante.\"}".to_string(),
            ))
            .await;
        let _ = socket.close().await;
        return;
    }

    if check_and_refresh_session(&state, &client_ip).await.is_err() {
        let _ = socket
            .send(Message::Text(
                "{\"error\":\"Un altro dispositivo ha una sessione attiva.\"}".to_string(),
            ))
            .await;
        let _ = socket.close().await;
        return;
    }
    let (dir, manager) = match resolve_manager(&state, server_name.as_deref()).await {
        Ok(v) => v,
        Err(_) => {
            let _ = socket
                .send(Message::Text(
                    "{\"error\":\"Server non trovato.\"}".to_string(),
                ))
                .await;
            let _ = socket.close().await;
            return;
        }
    };

    // Iscrizione PRIMA di leggere lo scrollback: nessuna riga persa nel mezzo
    // (al più qualche duplicato, innocuo).
    let mut rx = manager.subscribe_logs();
    let backlog = manager.log_backlog();
    let (mut sender, mut receiver) = socket.split();
    for line in backlog {
        if sender.send(Message::Text(line)).await.is_err() {
            return;
        }
    }
    if !manager.is_running().await {
        if let Some(pid) = crate::core::process::running_java_pid(&dir) {
            let _ = sender
                .send(Message::Text(format!(
                    "ℹ Server in esecuzione in un altro processo GSMM (PID {}): la console live è disponibile solo lì. Puoi comunque arrestarlo da qui.",
                    pid
                )))
                .await;
        }
    }

    let mut shutdown_rx = state.shutdown.subscribe();
    let mut ping_interval = tokio::time::interval(Duration::from_secs(30));
    ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            log_line = rx.recv() => {
                match log_line {
                    Ok(line) => {
                        if sender.send(Message::Text(line)).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        // Client lento: notifica e prosegui, senza chiudere la console
                        let _ = sender.send(Message::Text(format!("⚠ {} righe di log scartate (client troppo lento)", skipped))).await;
                    }
                    Err(_) => break,
                }
            }
            _ = shutdown_rx.changed() => {
                let _ = sender.send(Message::Text("ℹ Web UI in arresto.".to_string())).await;
                let _ = sender.send(Message::Close(None)).await;
                break;
            }
            _ = ping_interval.tick() => {
                if sender.send(Message::Ping(Vec::new())).await.is_err() {
                    break;
                }
            }
            msg = receiver.next() => {
                match msg {
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = sender.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => break,
                }
            }
        }
    }
}

// ─── Server list & registry ───────────────────────────────────────────────────

async fn list_servers(State(state): State<AppState>) -> Json<Vec<ServerListEntry>> {
    let reg = Registry::load().unwrap_or_default();
    let mut entries: Vec<ServerListEntry> = Vec::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();

    // Server default (se avviato dentro una cartella server)
    if let Some(ref dir) = state.default_server_dir {
        seen_paths.insert(canonical_path(dir));
        let cfg = ServerConfig::load_from_dir(dir).await.ok();
        let name = cfg
            .as_ref()
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "default".to_string());
        let managers = state.managers.read().await;
        let (running, stats) = match managers.get(&canonical_path(dir)) {
            Some(mgr) => {
                let running = mgr.is_running().await;
                let stats = if running {
                    Some(mgr.get_stats(cfg.as_ref().map(|c| c.ram_max_mb)).await)
                } else {
                    None
                };
                (running, stats)
            }
            None => (false, None),
        };
        let external = !running && crate::core::process::running_java_pid(dir).is_some();
        entries.push(ServerListEntry {
            name,
            path: dir.to_string_lossy().to_string(),
            running: running || external,
            external,
            mc_version: cfg.as_ref().map(|c| c.mc_version.clone()),
            loader: cfg.as_ref().map(|c| c.loader.to_string()),
            memory_mb: stats.as_ref().map(|s| s.memory_mb),
            cpu_percent: stats.as_ref().map(|s| s.cpu_percent),
        });
    }

    // Server del registro
    for server_entry in &reg.servers {
        let canon = canonical_path(&server_entry.path);
        if seen_paths.contains(&canon) {
            continue;
        }
        seen_paths.insert(canon);
        let cfg = ServerConfig::load_from_dir(&server_entry.path).await.ok();
        let managers = state.managers.read().await;
        let (running, stats) = match managers.get(&canonical_path(&server_entry.path)) {
            Some(mgr) => {
                let running = mgr.is_running().await;
                let stats = if running {
                    Some(mgr.get_stats(cfg.as_ref().map(|c| c.ram_max_mb)).await)
                } else {
                    None
                };
                (running, stats)
            }
            None => (false, None),
        };
        let external =
            !running && crate::core::process::running_java_pid(&server_entry.path).is_some();
        entries.push(ServerListEntry {
            name: server_entry.name.clone(),
            path: server_entry.path.to_string_lossy().to_string(),
            running: running || external,
            external,
            mc_version: cfg.as_ref().map(|c| c.mc_version.clone()),
            loader: cfg.as_ref().map(|c| c.loader.to_string()),
            memory_mb: stats.as_ref().map(|s| s.memory_mb),
            cpu_percent: stats.as_ref().map(|s| s.cpu_percent),
        });
    }

    Json(entries)
}

#[derive(Deserialize)]
struct RegisterPayload {
    name: String,
    path: String,
}

async fn register_server(
    Json(payload): Json<RegisterPayload>,
) -> Result<Json<MessageResponse>, ApiError> {
    let path = PathBuf::from(&payload.path);
    if !path.exists() {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            format!("Il percorso '{}' non esiste.", payload.path),
        ));
    }
    let mut reg = Registry::load()
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    reg.register(&payload.name, &path)
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(MessageResponse {
        message: format!("Server '{}' registrato con successo.", payload.name),
    }))
}

#[derive(Deserialize)]
struct UnregisterPayload {
    name: String,
}

async fn unregister_server(
    Json(payload): Json<UnregisterPayload>,
) -> Result<Json<MessageResponse>, ApiError> {
    let mut reg = Registry::load()
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let removed = reg
        .unregister(&payload.name)
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if removed {
        Ok(Json(MessageResponse {
            message: format!("Server '{}' rimosso dal registro.", payload.name),
        }))
    } else {
        Err(api_error(
            StatusCode::NOT_FOUND,
            format!("Server '{}' non trovato.", payload.name),
        ))
    }
}

// ─── Config / Status / Start / Stop ──────────────────────────────────────────

async fn get_config(
    State(state): State<AppState>,
    Query(params): Query<ServerQuery>,
) -> Result<Json<ServerConfig>, ApiError> {
    let (dir, _) = resolve_manager(&state, params.server.as_deref()).await?;
    match ServerConfig::load_from_dir(&dir).await {
        Ok(cfg) => Ok(Json(cfg)),
        Err(e) => Err(api_error(StatusCode::NOT_FOUND, e.to_string())),
    }
}

async fn get_status(
    State(state): State<AppState>,
    Query(params): Query<ServerQuery>,
) -> Json<StatusResponse> {
    let running = match resolve_manager(&state, params.server.as_deref()).await {
        Ok((dir, manager)) => {
            manager.is_running().await || crate::core::process::running_java_pid(&dir).is_some()
        }
        Err(_) => false,
    };
    Json(StatusResponse { running })
}

async fn get_stats(
    State(state): State<AppState>,
    Query(params): Query<ServerQuery>,
) -> Json<crate::core::metrics::ServerStats> {
    let stats = match resolve_manager(&state, params.server.as_deref()).await {
        Ok((dir, manager)) => {
            let limit_mb = ServerConfig::load_from_dir(&dir)
                .await
                .ok()
                .map(|c| c.ram_max_mb);
            manager.get_stats(limit_mb).await
        }
        Err(_) => crate::core::metrics::ServerStats::offline(None),
    };
    Json(stats)
}

async fn get_stats_history(
    State(state): State<AppState>,
    Query(params): Query<ServerQuery>,
) -> Json<Vec<MetricsSample>> {
    let history = match resolve_manager(&state, params.server.as_deref()).await {
        Ok((_, manager)) => manager.get_history().await,
        Err(_) => Vec::new(),
    };
    Json(history)
}

use crate::core::config::normalize_ram;

async fn start_server(
    State(state): State<AppState>,
    Json(payload): Json<StartPayload>,
) -> Result<Json<StatusResponse>, ApiError> {
    let (dir, manager) = resolve_manager(&state, payload.server.as_deref()).await?;

    let mut config = ServerConfig::load_from_dir(&dir)
        .await
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e.to_string()))?;

    if !manager.is_running().await {
        if let Some(pid) = crate::core::process::running_java_pid(&dir) {
            return Err(api_error(
                StatusCode::CONFLICT,
                format!(
                    "Il server è già in esecuzione in un altro processo GSMM (PID {}).",
                    pid
                ),
            ));
        }
    }

    // RAM temporanea per questo avvio (come 'gsmm start --ram')
    if let Some(r) = payload.ram {
        let (min, max) = normalize_ram(r);
        config.ram_min_mb = min;
        config.ram_max_mb = max;
    }

    manager
        .start(&dir, &config)
        .await
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(StatusResponse { running: true }))
}

async fn stop_server(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<StatusResponse>, ApiError> {
    let server_name = payload
        .get("server")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let (dir, manager) = resolve_manager(&state, server_name.as_deref()).await?;
    if manager.is_running().await {
        manager
            .stop()
            .await
            .map_err(|e| api_error(StatusCode::BAD_REQUEST, e.to_string()))?;
    } else if crate::core::process::running_java_pid(&dir).is_some() {
        // Server gestito da un altro processo (daemon/servizio): RCON o SIGTERM
        let timeout = ServerConfig::load_from_dir(&dir)
            .await
            .map(|c| c.stop_timeout_secs)
            .unwrap_or(crate::core::config::DEFAULT_STOP_TIMEOUT_SECS);
        crate::core::process::stop_external(&dir, timeout, false)
            .await
            .map_err(|e| api_error(StatusCode::BAD_REQUEST, e.to_string()))?;
    } else {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "Il server non è in esecuzione!".to_string(),
        ));
    }
    Ok(Json(StatusResponse { running: false }))
}

async fn send_command(
    State(state): State<AppState>,
    Json(payload): Json<CommandPayload>,
) -> Result<StatusCode, ApiError> {
    let (_, manager) = resolve_manager(&state, payload.server.as_deref()).await?;
    manager
        .send_command(&payload.command)
        .await
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(StatusCode::OK)
}

// ─── Mods ─────────────────────────────────────────────────────────────────────

/// Target Modrinth (mods/ o plugins/) del server richiesto.
async fn server_target(dir: &Path) -> Result<InstallTarget, ApiError> {
    let config = ServerConfig::load_from_dir(dir)
        .await
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e.to_string()))?;
    InstallTarget::for_server(dir, &config.mc_version, &config.loader)
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e.to_string()))
}

async fn search_mods(
    State(state): State<AppState>,
    Query(params): Query<SearchQuery>,
) -> Result<Json<Vec<crate::downloader::modrinth::ModrinthSearchHit>>, ApiError> {
    let (dir, _) = resolve_manager(&state, params.server.as_deref()).await?;
    let target = server_target(&dir).await?;
    match ModrinthClient::new().search(&params.q, &target, 8).await {
        Ok(hits) => Ok(Json(hits)),
        Err(e) => Err(api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

async fn install_mod(
    State(state): State<AppState>,
    Json(payload): Json<ModPayload>,
) -> Result<Json<Vec<String>>, ApiError> {
    let (dir, _) = resolve_manager(&state, payload.server.as_deref()).await?;
    let target = server_target(&dir).await?;
    let mut installed = HashSet::new();
    match ModrinthClient::new()
        .install_mod_with_dependencies(&payload.slug, &target, &mut installed)
        .await
    {
        Ok(files) => Ok(Json(files)),
        Err(e) => Err(api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

async fn list_mods(
    State(state): State<AppState>,
    Query(params): Query<ServerQuery>,
) -> Result<Json<Vec<String>>, ApiError> {
    let (dir, _) = resolve_manager(&state, params.server.as_deref()).await?;
    // Vanilla: nessuna cartella di contenuti → lista vuota, non un errore
    let Ok(target) = server_target(&dir).await else {
        return Ok(Json(Vec::new()));
    };
    match ModrinthClient::list_installed_mods(&target.dir).await {
        Ok(list) => Ok(Json(list)),
        Err(e) => Err(api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

/// Aggiornamenti disponibili (non modifica nulla).
async fn check_mod_updates(
    State(state): State<AppState>,
    Query(params): Query<ServerQuery>,
) -> Result<Json<UpdateSummary>, ApiError> {
    let (dir, _) = resolve_manager(&state, params.server.as_deref()).await?;
    crate::cli::commands::check_mod_updates(&dir)
        .await
        .map(Json)
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{:#}", e)))
}

async fn update_mods(
    State(state): State<AppState>,
    Json(payload): Json<ServerQuery>,
) -> Result<Json<UpdateSummary>, ApiError> {
    let (dir, manager) = resolve_manager(&state, payload.server.as_deref()).await?;
    if manager.is_running().await || crate::core::process::running_java_pid(&dir).is_some() {
        return Err(api_error(
            StatusCode::CONFLICT,
            "Arresta il server prima di aggiornare le mod!".to_string(),
        ));
    }
    crate::cli::commands::update_mods_core(&dir)
        .await
        .map(Json)
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{:#}", e)))
}

async fn remove_mod(
    State(state): State<AppState>,
    Json(payload): Json<ModRemovePayload>,
) -> Result<StatusCode, ApiError> {
    let (dir, _) = resolve_manager(&state, payload.server.as_deref()).await?;
    let target = server_target(&dir).await?;
    // resolve_installed_file usa solo il basename: "../server.jar" o
    // "/etc/passwd" non possono uscire dalla cartella mods/plugins.
    let path = resolve_installed_file(&target.dir, &payload.filename)
        .map_err(|e| api_error(StatusCode::NOT_FOUND, e.to_string()))?;
    let canon_target = path
        .canonicalize()
        .map_err(|e| api_error(StatusCode::NOT_FOUND, e.to_string()))?;
    let canon_dir = target
        .dir
        .canonicalize()
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if !canon_target.starts_with(&canon_dir) {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "Percorso non consentito".to_string(),
        ));
    }
    tokio::fs::remove_file(&canon_target)
        .await
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(StatusCode::OK)
}

// ─── Diagnostics / Upgrade / Backup / RAM ────────────────────────────────────

async fn get_diagnostics(
    State(state): State<AppState>,
    Query(params): Query<ServerQuery>,
) -> Result<Json<ServerCheckReport>, ApiError> {
    let (dir, _) = resolve_manager(&state, params.server.as_deref()).await?;
    let config_port = ServerConfig::load_from_dir(&dir)
        .await
        .map(|c| c.port)
        .unwrap_or(25565);
    let report = generate_diagnostics_report(config_port).await;
    Ok(Json(report))
}

async fn upgrade_server(
    State(state): State<AppState>,
    Json(payload): Json<UpgradeRequest>,
) -> Result<Json<crate::cli::commands::UpgradeReport>, ApiError> {
    let (dir, manager) = resolve_manager(&state, payload.server.as_deref()).await?;

    if manager.is_running().await {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "Arresta il server prima di effettuare l'aggiornamento!".to_string(),
        ));
    }

    let loader_enum = if let Some(ref l) = payload.loader {
        match l.parse::<crate::core::config::LoaderType>() {
            Ok(parsed) => Some(parsed),
            Err(e) => return Err(api_error(StatusCode::BAD_REQUEST, e.to_string())),
        }
    } else {
        None
    };

    // In un task separato: se il browser si chiude axum abbandona l'handler, e
    // l'aggiornamento resterebbe a metà (mod nuove con il vecchio server).
    let task = tokio::spawn(async move {
        crate::cli::commands::upgrade_server_core(
            &dir,
            &payload.version,
            loader_enum,
            crate::cli::commands::UpgradeOptions {
                backup: payload.backup,
                allow_downgrade: payload.allow_downgrade,
                ignore_incompatible: payload.ignore_incompatible,
                update_mods: payload.update_mods,
            },
        )
        .await
    });
    match task.await.unwrap_or_else(|e| Err(e.into())) {
        Ok(report) => Ok(Json(report)),
        Err(e) => Err(api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("{:#}", e),
        )),
    }
}

async fn trigger_backup(
    State(state): State<AppState>,
    Json(payload): Json<serde_json::Value>,
) -> Result<Json<MessageResponse>, ApiError> {
    let server_name = payload
        .get("server")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let (dir, manager) = resolve_manager(&state, server_name.as_deref()).await?;
    match crate::core::backup::create_world_backup(
        &dir,
        Some(&manager),
        crate::core::backup::DEFAULT_KEEP,
    )
    .await
    {
        Ok(p) => Ok(Json(MessageResponse {
            message: format!("Backup creato: {}", p.display()),
        })),
        Err(e) => Err(api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

async fn update_ram(
    State(state): State<AppState>,
    Json(payload): Json<RamRequest>,
) -> Result<Json<MessageResponse>, ApiError> {
    let (dir, _) = resolve_manager(&state, payload.server.as_deref()).await?;
    let mut config = ServerConfig::load_from_dir(&dir)
        .await
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e.to_string()))?;

    let (min, max) = normalize_ram(payload.ram_mb);
    config.ram_min_mb = min;
    config.ram_max_mb = max;
    config
        .save_to_dir(&dir)
        .await
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(MessageResponse {
        message: format!(
            "RAM aggiornata a {} MB min / {} MB max (attiva al prossimo avvio)",
            min, max
        ),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state(token: &str) -> AppState {
        AppState {
            default_server_dir: None,
            token: Arc::new(token.to_string()),
            session: Arc::new(Mutex::new(None)),
            managers: Arc::new(RwLock::new(HashMap::new())),
            shutdown: Arc::new(tokio::sync::watch::channel(false).0),
        }
    }

    async fn spawn_test_server(state: AppState) -> SocketAddr {
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        addr
    }

    #[test]
    fn token_compare() {
        assert!(token_eq("abc", "abc"));
        assert!(!token_eq("abd", "abc"));
        assert!(!token_eq("ab", "abc"));
    }

    #[tokio::test]
    async fn api_requires_valid_token() {
        let addr = spawn_test_server(test_state("tok-ok-123")).await;
        let base = format!("http://{addr}/api/servers");

        // Senza token → 401
        let r = reqwest::get(&base).await.unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

        // Token errato → 401
        let r = reqwest::Client::new()
            .get(&base)
            .header("X-GSMM-Token", "sbagliato")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

        // Token giusto → 200
        let r = reqwest::Client::new()
            .get(&base)
            .header("X-GSMM-Token", "tok-ok-123")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn login_logout_flow() {
        let addr = spawn_test_server(test_state("tok-flow")).await;
        let client = reqwest::Client::new();

        // Login errato
        let r: LoginResponse = client
            .post(format!("http://{addr}/api/login"))
            .json(&LoginPayload {
                token: "nope".into(),
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(!r.ok);

        // Login corretto
        let r: LoginResponse = client
            .post(format!("http://{addr}/api/login"))
            .json(&LoginPayload {
                token: "tok-flow".into(),
            })
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(r.ok);

        // Logout (necessita token nell'header)
        let r: LoginResponse = client
            .post(format!("http://{addr}/api/logout"))
            .header("X-GSMM-Token", "tok-flow")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(r.ok);
    }

    #[tokio::test]
    async fn ws_rejects_bad_token() {
        let addr = spawn_test_server(test_state("tok-ws")).await;
        let url = format!("ws://{addr}/ws");
        let (mut ws, _resp) = tokio_tungstenite::connect_async(url).await.unwrap();

        // Token errato → il server risponde con errore e chiude
        use futures_util::SinkExt as _;
        let msg = serde_json::json!({"token": "wrong"});
        ws.send(tokio_tungstenite::tungstenite::Message::Text(
            msg.to_string(),
        ))
        .await
        .unwrap();

        let reply = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
        match reply {
            Ok(Some(Ok(m))) => {
                assert!(
                    m.to_text().unwrap().contains("error"),
                    "risposta inattesa: {m:?}"
                );
                // poi chiusura
                let next = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
                assert!(
                    next.is_err()
                        || matches!(next, Ok(None))
                        || matches!(
                            next,
                            Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_))))
                        )
                );
            }
            other => panic!("Attesa risposta di errore, ottenuto: {other:?}"),
        }
    }

    #[tokio::test]
    async fn ws_accepts_good_token_and_stays_open() {
        let mut state = test_state("tok-ws-good");
        // Dir server di default con config minima: senza, la WS viene chiusa
        // con "Server non trovato" prima ancora dell'handshake di autenticazione.
        let dir = std::env::temp_dir().join(format!("gsmm-ws-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(".gsmm.json"),
            r#"{"name":"ws-test","mc_version":"1.21.1","loader":"Vanilla","server_jar":"server.jar","ram_min_mb":512,"ram_max_mb":512,"port":25565,"jvm_args":[]}"#,
        )
        .unwrap();
        state.default_server_dir = Some(dir.clone());

        let addr = spawn_test_server(state).await;
        let url = format!("ws://{addr}/ws");
        let (mut ws, _resp) = tokio_tungstenite::connect_async(url).await.unwrap();

        let msg = serde_json::json!({"token": "tok-ws-good"});
        ws.send(tokio_tungstenite::tungstenite::Message::Text(
            msg.to_string(),
        ))
        .await
        .unwrap();

        // Nessun messaggio di errore entro 1s = autenticato e in ascolto
        let reply = tokio::time::timeout(Duration::from_millis(1000), ws.next()).await;
        match reply {
            Err(_) => { /* nessun messaggio: OK */ }
            Ok(Some(Ok(m))) => {
                let text = m.to_text().unwrap_or("");
                assert!(!text.contains("error"), "auth fallita inattesa: {text}");
            }
            Ok(other) => panic!("socket chiuso inatteso: {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
