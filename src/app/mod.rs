//! `gsmm app`: l'"applicazione" GSMM. È quello che parte facendo doppio clic
//! sull'icona (o scrivendo `gsmm` senza argomenti): una TUI a schermo intero
//! che gestisce più server insieme e, nello STESSO processo, la Web UI.
//! TUI e Web condividono la stessa mappa di `ServerManager`: un server avviato
//! da una parte si vede (console compresa) e si ferma anche dall'altra.

mod stdio;

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::{cursor, execute, terminal};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap,
};
use ratatui::{Frame, Terminal};
use std::collections::HashMap;
use std::fs::File;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::core::config::{ServerConfig, CONFIG_FILE_NAME};
use crate::core::metrics::ServerStats;
use crate::core::process::running_java_pid;
use crate::registry::Registry;
use crate::web::server::{
    manager_for, new_managers, spawn_web_server, stop_all_servers, Managers, WebHandle,
};

// ─── Lingua ─────────────────────────────────────────────────────────────────

static ITALIAN: OnceLock<bool> = OnceLock::new();

fn is_it() -> bool {
    *ITALIAN.get_or_init(|| {
        let env_lang = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.is_empty() && v != "C" && v != "POSIX");
        let lang = env_lang.or_else(sys_locale::get_locale).unwrap_or_default();
        lang.to_lowercase().starts_with("it")
    })
}

/// Testo italiano o inglese in base alla lingua del sistema.
fn t(it: &'static str, en: &'static str) -> &'static str {
    if is_it() {
        it
    } else {
        en
    }
}

// ─── Colori (palette a 256 colori: funziona anche nel Terminale di macOS) ───

const ACCENT: Color = Color::Indexed(99); // viola del logo
const ACCENT2: Color = Color::Indexed(43); // verde acqua del logo
const DIM: Color = Color::Indexed(245);
const OK: Color = Color::Indexed(77);
const WARN: Color = Color::Indexed(214);
const ERR: Color = Color::Indexed(203);

// ─── Modello ────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq)]
enum RunState {
    Stopped,
    Running,
    /// Avviato da un altro processo GSMM (servizio/daemon/altra finestra)
    External,
}

struct Row {
    name: String,
    dir: PathBuf,
    canon: PathBuf,
    in_registry: bool,
    cfg: Option<ServerConfig>,
    state: RunState,
    stats: Option<ServerStats>,
}

enum Msg {
    Ok(String),
    Err(String),
    Info(String),
    Done(PathBuf),
    Terminate,
}

#[derive(PartialEq)]
enum Modal {
    None,
    Help,
    ConfirmQuit(usize),
    ConfirmRemove(String),
    Quitting,
}

enum Suspend {
    NewServer,
    AddServer,
}

struct App {
    managers: Managers,
    default_dir: Option<PathBuf>,
    web: Option<WebHandle>,
    web_error: Option<String>,
    log_path: PathBuf,
    rows: Vec<Row>,
    selected: usize,
    log_lines: Vec<String>,
    /// Righe dal fondo (0 = segue l'output in tempo reale)
    scroll: usize,
    input_mode: bool,
    input: String,
    history: Vec<String>,
    hist_pos: Option<usize>,
    status: Option<(String, Color, Instant)>,
    busy: HashMap<PathBuf, &'static str>,
    modal: Modal,
    tx: mpsc::UnboundedSender<Msg>,
    select_name: Option<String>,
}

fn canonical(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

fn log_file_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("gsmm")
        .join("app.log")
}

/// Cartella dove `N` propone di creare i nuovi server.
fn default_servers_base() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("GSMM")
}

// ─── Avvio ──────────────────────────────────────────────────────────────────

pub struct AppOptions {
    pub default_dir: Option<PathBuf>,
    pub port: u16,
    pub host: String,
    pub no_web: bool,
    pub open_web: bool,
}

pub async fn run_app(opts: AppOptions) -> Result<()> {
    if !std::io::stdin().is_terminal() {
        anyhow::bail!(
            "{}",
            t(
                "'gsmm app' va avviato in un terminale. Per l'uso senza terminale usa 'gsmm web' o 'gsmm start --daemon'.",
                "'gsmm app' needs a terminal. Without one, use 'gsmm web' or 'gsmm start --daemon'."
            )
        );
    }

    let managers = new_managers();
    let (web, web_error) = if opts.no_web {
        (None, None)
    } else {
        match spawn_web_server(
            opts.default_dir.as_deref(),
            managers.clone(),
            opts.port,
            &opts.host,
            true,
        )
        .await
        {
            Ok(w) => (Some(w), None),
            Err(e) => (None, Some(e.to_string())),
        }
    };

    if opts.open_web {
        if let Some(w) = &web {
            let _ = open::that(w.login_url());
        }
    }

    let (tx, rx) = mpsc::unbounded_channel();
    spawn_signal_watcher(tx.clone());

    let log_path = log_file_path();
    let tty = stdio::open_tty()?;
    // Il terminale va creato PRIMA di redirigere stdout: ratatui legge la
    // posizione del cursore e crossterm scrive quella richiesta su stdout.
    let mut terminal = enter_tui(tty)?;
    let mut redirect = stdio::Redirect::to_file(&log_path)?;

    let mut app = App {
        managers,
        default_dir: opts.default_dir.map(|d| canonical(&d)),
        web,
        web_error,
        log_path,
        rows: Vec::new(),
        selected: 0,
        log_lines: Vec::new(),
        scroll: 0,
        input_mode: false,
        input: String::new(),
        history: Vec::new(),
        hist_pos: None,
        status: None,
        busy: HashMap::new(),
        modal: Modal::None,
        tx,
        select_name: None,
    };

    let res = main_loop(&mut app, &mut terminal, rx, &mut redirect).await;

    // Arresto ordinato: prima i server Minecraft (salvataggio), poi la Web UI
    app.modal = Modal::Quitting;
    let _ = terminal.draw(|f| ui(f, &app));
    stop_all_servers(&app.managers).await;
    if let Some(w) = app.web.take() {
        w.shutdown().await;
    }
    leave_tui(&mut terminal);
    redirect.restore();
    if let Err(e) = &res {
        eprintln!("GSMM: {e}");
    }
    println!(
        "{} {}",
        t(
            "GSMM chiuso. Log della sessione:",
            "GSMM closed. Session log:"
        ),
        app.log_path.display()
    );
    res
}

type Term = Terminal<CrosstermBackend<File>>;

fn enter_tui(mut tty: File) -> Result<Term> {
    terminal::enable_raw_mode()?;
    execute!(tty, terminal::EnterAlternateScreen, cursor::Hide)?;
    let mut term = Terminal::new(CrosstermBackend::new(tty))?;
    term.clear()?;
    Ok(term)
}

fn leave_tui(term: &mut Term) {
    let _ = terminal::disable_raw_mode();
    let _ = execute!(
        term.backend_mut(),
        terminal::LeaveAlternateScreen,
        cursor::Show
    );
}

/// Chiusura della finestra del terminale (SIGHUP), SIGTERM, o chiusura della
/// console su Windows: si esce salvando e fermando i server.
fn spawn_signal_watcher(tx: mpsc::UnboundedSender<Msg>) {
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let mut hup = signal(SignalKind::hangup()).ok();
            let mut term = signal(SignalKind::terminate()).ok();
            tokio::select! {
                _ = async { match hup.as_mut() { Some(s) => { s.recv().await; } None => std::future::pending().await } } => {},
                _ = async { match term.as_mut() { Some(s) => { s.recv().await; } None => std::future::pending().await } } => {},
                _ = tokio::signal::ctrl_c() => {},
            }
        }
        #[cfg(windows)]
        {
            let mut close = tokio::signal::windows::ctrl_close().ok();
            tokio::select! {
                _ = async { match close.as_mut() { Some(s) => { s.recv().await; } None => std::future::pending().await } } => {},
                _ = tokio::signal::ctrl_c() => {},
            }
        }
        let _ = tx.send(Msg::Terminate);
    });
}

// ─── Ciclo principale ───────────────────────────────────────────────────────

async fn main_loop(
    app: &mut App,
    terminal: &mut Term,
    mut rx: mpsc::UnboundedReceiver<Msg>,
    redirect: &mut stdio::Redirect,
) -> Result<()> {
    let mut last_refresh = Instant::now() - Duration::from_secs(10);
    let mut last_draw = Instant::now() - Duration::from_secs(10);
    let mut dirty = true;
    loop {
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Msg::Ok(s) => app.set_status(s, OK),
                Msg::Err(s) => app.set_status(s, ERR),
                Msg::Info(s) => app.set_status(s, ACCENT2),
                Msg::Done(dir) => {
                    app.busy.remove(&dir);
                    last_refresh = Instant::now() - Duration::from_secs(10);
                }
                Msg::Terminate => return Ok(()),
            }
            dirty = true;
        }

        if last_refresh.elapsed() >= Duration::from_secs(1) {
            app.refresh_rows().await;
            last_refresh = Instant::now();
        }
        // Ridisegno solo dopo un tasto o ogni 300 ms: a riposo la CPU resta ~0%
        if dirty || last_draw.elapsed() >= Duration::from_millis(300) {
            app.refresh_logs().await;
            terminal.draw(|f| ui(f, app))?;
            last_draw = Instant::now();
            dirty = false;
        }

        if !event::poll(Duration::from_millis(0))? {
            tokio::time::sleep(Duration::from_millis(30)).await;
            continue;
        }
        dirty = true;
        while event::poll(Duration::from_millis(0))? {
            match event::read()? {
                Event::Key(k) if k.kind == KeyEventKind::Press => match app.on_key(k) {
                    Action::None => {}
                    Action::Quit => return Ok(()),
                    Action::Suspend(what) => {
                        leave_tui(terminal);
                        redirect.restore();
                        let outcome = match what {
                            Suspend::NewServer => new_server_flow().await,
                            Suspend::AddServer => add_server_flow().await,
                        };
                        redirect.apply();
                        terminal::enable_raw_mode()?;
                        execute!(
                            terminal.backend_mut(),
                            terminal::EnterAlternateScreen,
                            cursor::Hide
                        )?;
                        // Non `clear()`: chiederebbe la posizione del cursore su
                        // stdout, che ora è rediretto. `resize` ridisegna tutto.
                        let sz = terminal.size()?;
                        terminal.resize(Rect::new(0, 0, sz.width, sz.height))?;
                        match outcome {
                            Ok(Some(name)) => {
                                app.set_status(
                                    format!("{} '{name}'", t("Server pronto:", "Server ready:")),
                                    OK,
                                );
                                app.select_name = Some(name);
                            }
                            Ok(None) => app.set_status(
                                t("Operazione annullata.", "Cancelled.").to_string(),
                                DIM,
                            ),
                            Err(e) => app.set_status(e.to_string(), ERR),
                        }
                        last_refresh = Instant::now() - Duration::from_secs(10);
                        break;
                    }
                },
                Event::Resize(..) => {}
                _ => {}
            }
        }
    }
}

enum Action {
    None,
    Quit,
    Suspend(Suspend),
}

impl App {
    fn set_status(&mut self, s: String, color: Color) {
        self.status = Some((s, color, Instant::now()));
    }

    fn current(&self) -> Option<&Row> {
        self.rows.get(self.selected)
    }

    fn running_here(&self) -> usize {
        self.rows
            .iter()
            .filter(|r| r.state == RunState::Running)
            .count()
    }

    async fn refresh_rows(&mut self) {
        let prev = self.current().map(|r| r.canon.clone());
        let reg = Registry::load().unwrap_or_default();
        let mut list: Vec<(String, PathBuf, bool)> = Vec::new();
        if let Some(d) = &self.default_dir {
            list.push((String::new(), d.clone(), false));
        }
        for e in &reg.servers {
            let canon = canonical(&e.path);
            if let Some(first) = list.iter_mut().find(|(_, p, _)| canonical(p) == canon) {
                first.0 = e.name.clone();
                first.2 = true;
                continue;
            }
            list.push((e.name.clone(), e.path.clone(), true));
        }

        let mut rows = Vec::with_capacity(list.len());
        for (name, dir, in_registry) in list {
            let canon = canonical(&dir);
            let cfg = ServerConfig::load_from_dir(&dir).await.ok();
            let mgr = self.managers.read().await.get(&canon).cloned();
            let (running, stats) = match mgr {
                Some(m) if m.is_running().await => {
                    let s = m.get_stats(cfg.as_ref().map(|c| c.ram_max_mb)).await;
                    (true, Some(s))
                }
                _ => (false, None),
            };
            let state = if running {
                RunState::Running
            } else if running_java_pid(&dir).is_some() {
                RunState::External
            } else {
                RunState::Stopped
            };
            let name = if name.is_empty() {
                cfg.as_ref()
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| "server".into())
            } else {
                name
            };
            rows.push(Row {
                name,
                dir,
                canon,
                in_registry,
                cfg,
                state,
                stats,
            });
        }
        self.rows = rows;

        let want = self.select_name.take();
        if let Some(name) = want {
            if let Some(i) = self.rows.iter().position(|r| r.name == name) {
                self.selected = i;
            }
        } else if let Some(p) = prev {
            if let Some(i) = self.rows.iter().position(|r| r.canon == p) {
                self.selected = i;
            }
        }
        if self.selected >= self.rows.len() {
            self.selected = self.rows.len().saturating_sub(1);
        }
    }

    async fn refresh_logs(&mut self) {
        let Some(canon) = self.current().map(|r| r.canon.clone()) else {
            self.log_lines.clear();
            return;
        };
        let mgr = self.managers.read().await.get(&canon).cloned();
        self.log_lines = mgr.map(|m| m.log_backlog()).unwrap_or_default();
    }

    /// Esegue un'operazione lunga in background e ne riporta l'esito.
    fn spawn_op<F>(&mut self, dir: PathBuf, label: &'static str, fut: F)
    where
        F: std::future::Future<Output = Result<String>> + Send + 'static,
    {
        if let Some(b) = self.busy.get(&dir) {
            self.set_status(
                format!("{} ({b})", t("Operazione già in corso", "Already busy")),
                WARN,
            );
            return;
        }
        self.busy.insert(dir.clone(), label);
        let tx = self.tx.clone();
        tokio::spawn(async move {
            match fut.await {
                Ok(m) if m.is_empty() => {}
                Ok(m) => {
                    let _ = tx.send(Msg::Ok(m));
                }
                Err(e) => {
                    let _ = tx.send(Msg::Err(e.to_string()));
                }
            }
            let _ = tx.send(Msg::Done(dir));
        });
    }

    fn on_key(&mut self, k: KeyEvent) -> Action {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);

        // Finestre modali
        match &self.modal {
            Modal::Help => {
                self.modal = Modal::None;
                return Action::None;
            }
            Modal::ConfirmQuit(_) => {
                match k.code {
                    KeyCode::Char('s' | 'S' | 'y' | 'Y') | KeyCode::Enter => return Action::Quit,
                    _ => self.modal = Modal::None,
                }
                return Action::None;
            }
            Modal::ConfirmRemove(name) => {
                let name = name.clone();
                self.modal = Modal::None;
                if matches!(
                    k.code,
                    KeyCode::Char('s' | 'S' | 'y' | 'Y') | KeyCode::Enter
                ) {
                    let res = Registry::load().and_then(|mut r| {
                        let removed = r.unregister(&name)?;
                        r.save()?;
                        Ok(removed)
                    });
                    match res {
                        Ok(_) => self.set_status(
                            format!(
                                "'{name}' {}",
                                t(
                                    "tolto dall'elenco (i file sono ancora al loro posto).",
                                    "removed from the list (files were kept)."
                                )
                            ),
                            OK,
                        ),
                        Err(e) => self.set_status(e.to_string(), ERR),
                    }
                }
                return Action::None;
            }
            Modal::Quitting => return Action::None,
            Modal::None => {}
        }

        // Scorrimento della console (anche mentre si scrive)
        match k.code {
            KeyCode::PageUp => {
                self.scroll = (self.scroll + 10).min(self.log_lines.len().saturating_sub(1) * 4);
                return Action::None;
            }
            KeyCode::PageDown => {
                self.scroll = self.scroll.saturating_sub(10);
                return Action::None;
            }
            _ => {}
        }

        if self.input_mode {
            match k.code {
                KeyCode::Esc => {
                    self.input_mode = false;
                    self.input.clear();
                }
                KeyCode::Char('c') if ctrl => {
                    if self.input.is_empty() {
                        self.input_mode = false;
                    }
                    self.input.clear();
                }
                KeyCode::Char('u') if ctrl => self.input.clear(),
                KeyCode::Enter => {
                    let cmd = self.input.trim().trim_start_matches('/').to_string();
                    self.input.clear();
                    self.hist_pos = None;
                    if !cmd.is_empty() {
                        if self.history.last() != Some(&cmd) {
                            self.history.push(cmd.clone());
                        }
                        self.send_command(cmd);
                    }
                }
                KeyCode::Backspace => {
                    self.input.pop();
                }
                KeyCode::Up if !self.history.is_empty() => {
                    let i = match self.hist_pos {
                        None => self.history.len() - 1,
                        Some(i) => i.saturating_sub(1),
                    };
                    self.hist_pos = Some(i);
                    self.input = self.history[i].clone();
                }
                KeyCode::Down => match self.hist_pos {
                    Some(i) if i + 1 < self.history.len() => {
                        self.hist_pos = Some(i + 1);
                        self.input = self.history[i + 1].clone();
                    }
                    _ => {
                        self.hist_pos = None;
                        self.input.clear();
                    }
                },
                KeyCode::Char(c) if !ctrl => self.input.push(c),
                _ => {}
            }
            return Action::None;
        }

        match k.code {
            KeyCode::Char('c') if ctrl => return self.ask_quit(),
            KeyCode::Char('q' | 'Q') => return self.ask_quit(),
            KeyCode::Up | KeyCode::Char('k') => {
                if self.selected > 0 {
                    self.selected -= 1;
                    self.scroll = 0;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.selected + 1 < self.rows.len() {
                    self.selected += 1;
                    self.scroll = 0;
                }
            }
            KeyCode::Home => self.scroll = self.log_lines.len() * 4,
            KeyCode::End => self.scroll = 0,
            KeyCode::Enter | KeyCode::Char(':' | '/' | 'c' | 'C') => {
                if self.current().is_some() {
                    self.input_mode = true;
                }
            }
            KeyCode::Char('s' | 'S') => self.start_selected(),
            KeyCode::Char('x' | 'X') => self.stop_selected(),
            KeyCode::Char('r' | 'R') => self.restart_selected(),
            KeyCode::Char('b' | 'B') => self.backup_selected(),
            KeyCode::Char('w' | 'W') => self.open_web(),
            KeyCode::Char('n' | 'N') => return Action::Suspend(Suspend::NewServer),
            KeyCode::Char('a' | 'A') => return Action::Suspend(Suspend::AddServer),
            KeyCode::Char('d' | 'D') | KeyCode::Delete => {
                if let Some(r) = self.current() {
                    if r.in_registry {
                        self.modal = Modal::ConfirmRemove(r.name.clone());
                    } else {
                        self.set_status(
                            t(
                                "Questo server è la cartella da cui hai aperto GSMM: non è nell'elenco salvato.",
                                "This server is the folder GSMM was opened from: it is not in the saved list.",
                            )
                            .into(),
                            WARN,
                        );
                    }
                }
            }
            KeyCode::Char('?' | 'h' | 'H') | KeyCode::F(1) => self.modal = Modal::Help,
            _ => {}
        }
        Action::None
    }

    fn ask_quit(&mut self) -> Action {
        let n = self.running_here();
        if n == 0 {
            Action::Quit
        } else {
            self.modal = Modal::ConfirmQuit(n);
            Action::None
        }
    }

    fn open_web(&mut self) {
        match &self.web {
            Some(w) => {
                let url = w.login_url();
                let shown = w.url();
                match open::that(url) {
                    Ok(_) => self.set_status(
                        format!(
                            "{} {shown}",
                            t(
                                "Interfaccia web aperta nel browser:",
                                "Web interface opened in the browser:"
                            )
                        ),
                        OK,
                    ),
                    Err(e) => self.set_status(
                        format!("{} {shown} ({e})", t("Apri a mano:", "Open manually:")),
                        WARN,
                    ),
                }
            }
            None => self.set_status(
                t(
                    "La Web UI non è attiva in questa sessione.",
                    "The Web UI is not running in this session.",
                )
                .into(),
                WARN,
            ),
        }
    }

    fn start_selected(&mut self) {
        let Some(r) = self.current() else { return };
        if r.state != RunState::Stopped {
            self.set_status(
                t("Il server è già acceso.", "The server is already running.").into(),
                WARN,
            );
            return;
        }
        let (dir, name) = (r.dir.clone(), r.name.clone());
        let managers = self.managers.clone();
        let _ = self
            .tx
            .send(Msg::Info(format!("{} {name}…", t("Avvio di", "Starting"))));
        self.scroll = 0;
        self.spawn_op(r_canon(&dir), t("avvio", "starting"), async move {
            op_start(&managers, &dir).await?;
            Ok(format!("{name} {}", t("avviato.", "started.")))
        });
    }

    fn stop_selected(&mut self) {
        let Some(r) = self.current() else { return };
        if r.state == RunState::Stopped {
            self.set_status(
                t("Il server è già spento.", "The server is already stopped.").into(),
                WARN,
            );
            return;
        }
        let (dir, name) = (r.dir.clone(), r.name.clone());
        let timeout = r
            .cfg
            .as_ref()
            .map(|c| c.stop_timeout_secs)
            .unwrap_or(crate::core::config::DEFAULT_STOP_TIMEOUT_SECS);
        let managers = self.managers.clone();
        let _ = self.tx.send(Msg::Info(format!(
            "{} {name}…",
            t("Salvataggio e arresto di", "Saving and stopping")
        )));
        self.spawn_op(r_canon(&dir), t("arresto", "stopping"), async move {
            op_stop(&managers, &dir, timeout).await?;
            Ok(format!("{name} {}", t("fermato.", "stopped.")))
        });
    }

    fn restart_selected(&mut self) {
        let Some(r) = self.current() else { return };
        if r.state == RunState::External {
            self.set_status(
                t(
                    "Server avviato da un altro processo: fermalo (X) e riavvialo da qui.",
                    "Server started by another process: stop it (X) and start it from here.",
                )
                .into(),
                WARN,
            );
            return;
        }
        let (dir, name, running) = (r.dir.clone(), r.name.clone(), r.state == RunState::Running);
        let timeout = r
            .cfg
            .as_ref()
            .map(|c| c.stop_timeout_secs)
            .unwrap_or(crate::core::config::DEFAULT_STOP_TIMEOUT_SECS);
        let managers = self.managers.clone();
        let _ = self.tx.send(Msg::Info(format!(
            "{} {name}…",
            t("Riavvio di", "Restarting")
        )));
        self.spawn_op(r_canon(&dir), t("riavvio", "restarting"), async move {
            if running {
                op_stop(&managers, &dir, timeout).await?;
            }
            op_start(&managers, &dir).await?;
            Ok(format!("{name} {}", t("riavviato.", "restarted.")))
        });
    }

    fn backup_selected(&mut self) {
        let Some(r) = self.current() else { return };
        let dir = r.dir.clone();
        let managers = self.managers.clone();
        let _ = self.tx.send(Msg::Info(
            t(
                "Backup in corso… (puoi continuare a usare GSMM)",
                "Backup running… (you can keep using GSMM)",
            )
            .into(),
        ));
        self.spawn_op(r_canon(&dir), "backup", async move {
            let mgr = manager_for(&managers, &dir).await;
            let p = crate::core::backup::create_world_backup(
                &dir,
                Some(&mgr),
                crate::core::backup::DEFAULT_KEEP,
            )
            .await?;
            Ok(format!(
                "{} {}",
                t("Backup creato:", "Backup created:"),
                p.file_name()
                    .map(|f| f.to_string_lossy().to_string())
                    .unwrap_or_default()
            ))
        });
    }

    fn send_command(&mut self, cmd: String) {
        let Some(r) = self.current() else { return };
        let dir = r.dir.clone();
        let state = r.state;
        let managers = self.managers.clone();
        let tx = self.tx.clone();
        self.scroll = 0;
        tokio::spawn(async move {
            let res: Result<Option<String>> = match state {
                RunState::Running => {
                    let mgr = manager_for(&managers, &dir).await;
                    mgr.send_command(&cmd).await.map(|_| None)
                }
                RunState::External => crate::core::rcon::exec(&dir, &cmd).await.map(Some),
                RunState::Stopped => Err(anyhow::anyhow!(
                    "{}",
                    t(
                        "Il server è spento: avvialo con S.",
                        "The server is stopped: start it with S."
                    )
                )),
            };
            let _ = match res {
                Ok(Some(reply)) => tx.send(Msg::Info(format!("RCON › {}", clean_line(&reply)))),
                Ok(None) => Ok(()),
                Err(e) => tx.send(Msg::Err(e.to_string())),
            };
        });
    }
}

fn r_canon(dir: &Path) -> PathBuf {
    canonical(dir)
}

async fn op_start(managers: &Managers, dir: &Path) -> Result<()> {
    let mgr = manager_for(managers, dir).await;
    if mgr.is_running().await {
        anyhow::bail!(
            "{}",
            t("Il server è già acceso.", "The server is already running.")
        );
    }
    if let Some(pid) = running_java_pid(dir) {
        anyhow::bail!(
            "{} (PID {pid})",
            t(
                "Il server è già acceso in un altro processo GSMM",
                "The server is already running in another GSMM process"
            )
        );
    }
    let cfg = ServerConfig::load_from_dir(dir).await?;
    mgr.start(dir, &cfg).await
}

async fn op_stop(managers: &Managers, dir: &Path, timeout: u64) -> Result<()> {
    let mgr = manager_for(managers, dir).await;
    if mgr.is_running().await {
        mgr.stop().await
    } else if running_java_pid(dir).is_some() {
        crate::core::process::stop_external(dir, timeout, false).await
    } else {
        anyhow::bail!(
            "{}",
            t("Il server non è acceso.", "The server is not running.")
        )
    }
}

// ─── Flussi interattivi (TUI sospesa, prompt classici) ──────────────────────

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' '))
}

fn cancelled(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref::<inquire::InquireError>(),
        Some(
            inquire::InquireError::OperationCanceled | inquire::InquireError::OperationInterrupted
        )
    )
}

fn pause() {
    use std::io::Write;
    print!(
        "\n{}",
        t(
            "Premi Invio per tornare a GSMM…",
            "Press Enter to go back to GSMM…"
        )
    );
    let _ = std::io::stdout().flush();
    let mut s = String::new();
    let _ = std::io::stdin().read_line(&mut s);
}

async fn new_server_flow() -> Result<Option<String>> {
    let res = new_server_inner().await;
    match res {
        Err(e) if cancelled(&e) => Ok(None),
        Err(e) => {
            eprintln!("\n❌ {e}");
            pause();
            Err(e)
        }
        Ok(v) => {
            if v.is_some() {
                pause();
            }
            Ok(v)
        }
    }
}

async fn new_server_inner() -> Result<Option<String>> {
    use inquire::Text;
    println!(
        "\n{}\n{}\n",
        t(
            "── Nuovo server ─────────────────────────────",
            "── New server ───────────────────────────────"
        ),
        t(
            "(Esc per annullare e tornare a GSMM)",
            "(Esc to cancel and go back to GSMM)"
        )
    );
    let reg = Registry::load().unwrap_or_default();
    let name = loop {
        let n = Text::new(t(
            "Nome del server (es. survival):",
            "Server name (e.g. survival):",
        ))
        .prompt()?;
        let n = n.trim().to_string();
        if !valid_name(&n) {
            println!(
                "{}",
                t(
                    "Usa lettere, cifre, spazi, - e _ (max 64).",
                    "Use letters, digits, spaces, - and _ (max 64)."
                )
            );
        } else if reg.find_by_name(&n).is_some() {
            println!(
                "{}",
                t(
                    "Esiste già un server con questo nome.",
                    "A server with this name already exists."
                )
            );
        } else {
            break n;
        }
    };
    let suggested = default_servers_base().join(&name);
    let path = Text::new(t("Cartella del server:", "Server folder:"))
        .with_default(&suggested.to_string_lossy())
        .prompt()?;
    let path = PathBuf::from(path.trim());
    if path.join(CONFIG_FILE_NAME).exists() {
        anyhow::bail!(
            "{}",
            t(
                "In quella cartella c'è già un server GSMM: usa 'A' (aggiungi esistente).",
                "That folder already has a GSMM server: use 'A' (add existing)."
            )
        );
    }
    if path.is_dir()
        && std::fs::read_dir(&path)
            .map(|mut d| d.next().is_some())
            .unwrap_or(false)
    {
        anyhow::bail!(
            "{}",
            t(
                "La cartella esiste e non è vuota.",
                "The folder exists and is not empty."
            )
        );
    }
    tokio::fs::create_dir_all(&path).await?;
    let path = canonical(&path);
    crate::cli::interactive::run_interactive_wizard(&path).await?;
    let mut reg = Registry::load().unwrap_or_default();
    reg.register(&name, &path)?;
    reg.save()?;
    Ok(Some(name))
}

async fn add_server_flow() -> Result<Option<String>> {
    let res = add_server_inner().await;
    match res {
        Err(e) if cancelled(&e) => Ok(None),
        Err(e) => {
            eprintln!("\n❌ {e}");
            pause();
            Err(e)
        }
        Ok(v) => Ok(v),
    }
}

async fn add_server_inner() -> Result<Option<String>> {
    use inquire::Text;
    println!(
        "\n{}\n{}\n",
        t(
            "── Aggiungi un server esistente ─────────────",
            "── Add an existing server ───────────────────"
        ),
        t(
            "(Esc per annullare e tornare a GSMM)",
            "(Esc to cancel and go back to GSMM)"
        )
    );
    let path = Text::new(t(
        "Percorso della cartella del server:",
        "Path of the server folder:",
    ))
    .prompt()?;
    let raw = path.trim().trim_matches(|c| c == '"' || c == '\'');
    let path = if let Some(rest) = raw.strip_prefix("~/") {
        dirs::home_dir().unwrap_or_default().join(rest)
    } else {
        PathBuf::from(raw)
    };
    let cfg = ServerConfig::load_from_dir(&path).await.map_err(|_| {
        anyhow::anyhow!(
            "{}",
            t(
                "Nessun server GSMM in quella cartella (manca .gsmm.json). Per un server nuovo usa 'N'.",
                "No GSMM server in that folder (.gsmm.json missing). For a new server use 'N'."
            )
        )
    })?;
    let default_name: String = cfg
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' '))
        .take(64)
        .collect();
    let default_name = if default_name.trim().is_empty() {
        "server".to_string()
    } else {
        default_name
    };
    let name = Text::new(t(
        "Nome da mostrare nell'elenco:",
        "Name to show in the list:",
    ))
    .with_default(default_name.trim())
    .prompt()?;
    let name = name.trim().to_string();
    if !valid_name(&name) {
        anyhow::bail!("{}", t("Nome non valido.", "Invalid name."));
    }
    let mut reg = Registry::load().unwrap_or_default();
    reg.register(&name, &canonical(&path))?;
    reg.save()?;
    Ok(Some(name))
}

// ─── Disegno ────────────────────────────────────────────────────────────────

fn ansi_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|§.").unwrap())
}

/// Toglie colori ANSI e codici § di Minecraft.
fn clean_line(s: &str) -> String {
    ansi_re().replace_all(s, "").replace(['\r', '\t'], " ")
}

fn line_style(l: &str) -> Style {
    // Si guarda il livello del log ([.../WARN]), non le parole nel messaggio:
    // "Unknown command, see below for error" non è un errore del server.
    let up = l.to_ascii_uppercase();
    let has = |tag: &str| up.contains(&format!("/{tag}]")) || up.contains(&format!("[{tag}]"));
    if has("ERROR") || has("SEVERE") || has("FATAL") || l.contains("Exception") {
        Style::new().fg(ERR)
    } else if has("WARN") || has("WARNING") {
        Style::new().fg(WARN)
    } else if l.starts_with("> ") {
        Style::new().fg(ACCENT2).add_modifier(Modifier::BOLD)
    } else if l.contains("joined the game") || l.contains("left the game") {
        Style::new().fg(OK)
    } else if l.contains("Done (") {
        Style::new().fg(OK).add_modifier(Modifier::BOLD)
    } else if !l.starts_with('[') {
        Style::new().fg(Color::Indexed(141))
    } else {
        Style::new()
    }
}

/// A capo manuale (per sapere quante righe occupa l'output e scorrere bene).
fn wrap(s: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut w = 0;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if w + cw > width {
            out.push(std::mem::take(&mut cur));
            w = 0;
        }
        cur.push(ch);
        w += cw;
    }
    out.push(cur);
    out
}

/// Percorso con `~` al posto della home (più corto da leggere).
fn pretty_path(p: &Path) -> String {
    if let Some(home) = dirs::home_dir() {
        if let Ok(rest) = p.strip_prefix(&home) {
            return format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display());
        }
    }
    p.display().to_string()
}

fn fmt_mb(mb: u64) -> String {
    if mb >= 1024 {
        format!("{:.1} GB", mb as f64 / 1024.0)
    } else {
        format!("{mb} MB")
    }
}

fn ui(f: &mut Frame, app: &App) {
    let area = f.area();
    let [header, body, status, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(5),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);

    draw_header(f, app, header);

    let list_w = (area.width / 3).clamp(22, 34);
    let [left, right] =
        Layout::horizontal([Constraint::Length(list_w), Constraint::Min(20)]).areas(body);
    draw_list(f, app, left);
    draw_main(f, app, right);
    draw_status(f, app, status);
    draw_footer(f, app, footer);

    match &app.modal {
        Modal::None => {}
        Modal::Help => draw_help(f, app, area),
        Modal::ConfirmQuit(n) => {
            let body = if is_it() {
                format!("Ci sono {n} server accesi da GSMM.\nVerranno salvati e fermati.\n\nUscire? [S]ì / [N]o")
            } else {
                format!("{n} server(s) are running in GSMM.\nThey will be saved and stopped.\n\nQuit? [Y]es / [N]o")
            };
            draw_dialog(f, area, t(" Uscire? ", " Quit? "), &body, WARN);
        }
        Modal::ConfirmRemove(name) => {
            let body = if is_it() {
                format!("Togliere '{name}' dall'elenco?\nI file del server NON vengono cancellati.\n\n[S]ì / [N]o")
            } else {
                format!(
                    "Remove '{name}' from the list?\nServer files are NOT deleted.\n\n[Y]es / [N]o"
                )
            };
            draw_dialog(f, area, t(" Rimuovi ", " Remove "), &body, WARN);
        }
        Modal::Quitting => {
            let body = t(
                "Salvataggio e arresto dei server in corso…\nPuò richiedere qualche secondo.",
                "Saving and stopping servers…\nThis can take a few seconds.",
            );
            draw_dialog(f, area, " GSMM ", body, ACCENT2);
        }
    }
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let total = app.rows.len();
    let on = app
        .rows
        .iter()
        .filter(|r| r.state != RunState::Stopped)
        .count();
    let left = Line::from(vec![
        Span::styled(" ◆ GSMM ", Style::new().fg(Color::White).bg(ACCENT).bold()),
        Span::styled(
            format!(" v{} ", env!("CARGO_PKG_VERSION")),
            Style::new().fg(DIM),
        ),
        Span::raw("  "),
        Span::styled(
            format!("{on}/{total} {}", t("server accesi", "servers running")),
            Style::new().fg(if on > 0 { OK } else { DIM }),
        ),
    ]);
    f.render_widget(Paragraph::new(left), area);

    let right = match (&app.web, &app.web_error) {
        (Some(w), _) => Line::from(vec![
            Span::styled("Web ", Style::new().fg(DIM)),
            Span::styled(w.url(), Style::new().fg(ACCENT2).underlined()),
            Span::styled(
                format!("  [W] {} ", t("apri", "open")),
                Style::new().fg(DIM),
            ),
        ]),
        (None, Some(_)) => Line::from(Span::styled(
            t(
                "Web UI non avviata (porta occupata?) ",
                "Web UI not started (port busy?) ",
            ),
            Style::new().fg(WARN),
        )),
        (None, None) => Line::from(Span::styled(
            t("Web UI disattivata ", "Web UI disabled "),
            Style::new().fg(DIM),
        )),
    };
    f.render_widget(Paragraph::new(right).alignment(Alignment::Right), area);
}

fn state_badge(r: &Row, busy: Option<&&str>) -> (String, Color) {
    if let Some(b) = busy {
        return (format!("◌ {b}…"), WARN);
    }
    match r.state {
        RunState::Running => (format!("● {}", t("acceso", "running")), OK),
        RunState::External => (
            format!("◐ {}", t("acceso altrove", "running elsewhere")),
            ACCENT2,
        ),
        RunState::Stopped => (format!("○ {}", t("spento", "stopped")), DIM),
    }
}

fn draw_list(f: &mut Frame, app: &App, area: Rect) {
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(if app.input_mode { DIM } else { ACCENT }))
        .title(Span::styled(
            format!(" {} ", t("Server", "Servers")),
            Style::new().bold(),
        ));

    if app.rows.is_empty() {
        let p = Paragraph::new(vec![
            Line::raw(""),
            Line::styled(
                t(" Nessun server.", " No servers yet."),
                Style::new().fg(DIM),
            ),
            Line::raw(""),
            Line::from(vec![
                Span::styled(" N ", Style::new().fg(ACCENT2).bold()),
                Span::raw(t("crea nuovo", "create new")),
            ]),
            Line::from(vec![
                Span::styled(" A ", Style::new().fg(ACCENT2).bold()),
                Span::raw(t("aggiungi esistente", "add existing")),
            ]),
        ])
        .block(block);
        f.render_widget(p, area);
        return;
    }

    let inner_w = area.width.saturating_sub(4) as usize;
    let items: Vec<ListItem> = app
        .rows
        .iter()
        .map(|r| {
            let (badge, color) = state_badge(r, app.busy.get(&r.canon));
            let dot: String = badge.chars().take(1).collect();
            let mut name = r.name.clone();
            if name.width() > inner_w.saturating_sub(2) {
                name = name
                    .chars()
                    .take(inner_w.saturating_sub(3))
                    .collect::<String>()
                    + "…";
            }
            let sub = match &r.cfg {
                Some(c) => format!("  {} · {}", c.mc_version, c.loader),
                None => format!("  {}", t("config mancante", "config missing")),
            };
            ListItem::new(vec![
                Line::from(vec![
                    Span::styled(format!("{dot} "), Style::new().fg(color)),
                    Span::styled(name, Style::new().bold()),
                ]),
                Line::styled(sub, Style::new().fg(DIM)),
            ])
        })
        .collect();

    let list = List::new(items)
        .block(block)
        .highlight_style(Style::new().bg(Color::Indexed(236)))
        .highlight_symbol("▌");
    let mut st = ListState::default().with_selected(Some(app.selected));
    f.render_stateful_widget(list, area, &mut st);
}

fn draw_main(f: &mut Frame, app: &App, area: Rect) {
    let Some(r) = app.current() else {
        draw_welcome(f, app, area);
        return;
    };

    let [info, console, input] = Layout::vertical([
        Constraint::Length(5),
        Constraint::Min(3),
        Constraint::Length(3),
    ])
    .areas(area);

    // Scheda informazioni
    let (badge, color) = state_badge(r, app.busy.get(&r.canon));
    let mut lines = vec![];
    match &r.cfg {
        Some(c) => lines.push(Line::from(vec![
            Span::styled("Minecraft ", Style::new().fg(DIM)),
            Span::styled(c.mc_version.clone(), Style::new().bold()),
            Span::styled("  ·  ", Style::new().fg(DIM)),
            Span::raw(c.loader.to_string()),
            Span::styled(
                format!("  ·  {} ", t("porta", "port")),
                Style::new().fg(DIM),
            ),
            Span::raw(c.port.to_string()),
            Span::styled("  ·  RAM max ", Style::new().fg(DIM)),
            Span::raw(fmt_mb(c.ram_max_mb as u64)),
        ])),
        None => lines.push(Line::styled(
            t(
                "Configurazione .gsmm.json non leggibile.",
                "Can't read .gsmm.json.",
            ),
            Style::new().fg(ERR),
        )),
    }
    match (&r.stats, r.state) {
        (Some(s), RunState::Running) => lines.push(Line::from(vec![
            Span::styled("CPU ", Style::new().fg(DIM)),
            Span::raw(format!("{:.0}%", s.cpu_percent)),
            Span::styled("  ·  RAM ", Style::new().fg(DIM)),
            Span::raw(fmt_mb(s.memory_mb)),
            Span::styled(
                format!("  ·  {} ", t("acceso da", "up for")),
                Style::new().fg(DIM),
            ),
            Span::raw(s.format_uptime()),
        ])),
        (_, RunState::External) => lines.push(Line::styled(
            t(
                "Avviato da un altro processo GSMM: comandi via RCON, X per fermarlo.",
                "Started by another GSMM process: commands go via RCON, X stops it.",
            ),
            Style::new().fg(ACCENT2),
        )),
        _ => lines.push(Line::styled(
            t(
                "Spento. Premi S per avviarlo.",
                "Stopped. Press S to start it.",
            ),
            Style::new().fg(DIM),
        )),
    }
    lines.push(Line::styled(pretty_path(&r.dir), Style::new().fg(DIM)));
    let info_block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(DIM))
        .title(Span::styled(format!(" {} ", r.name), Style::new().bold()))
        .title(
            Line::from(Span::styled(format!(" {badge} "), Style::new().fg(color))).right_aligned(),
        );
    f.render_widget(Paragraph::new(lines).block(info_block), info);

    // Console
    let inner_w = console.width.saturating_sub(2) as usize;
    let inner_h = console.height.saturating_sub(2) as usize;
    let mut wrapped: Vec<(String, Style)> = Vec::new();
    for l in &app.log_lines {
        let c = clean_line(l);
        let st = line_style(&c);
        for piece in wrap(&c, inner_w) {
            wrapped.push((piece, st));
        }
    }
    let max_scroll = wrapped.len().saturating_sub(inner_h);
    let scroll = app.scroll.min(max_scroll);
    let end = wrapped.len() - scroll;
    let start = end.saturating_sub(inner_h);
    let mut shown: Vec<Line> = wrapped[start..end]
        .iter()
        .map(|(s, st)| Line::styled(s.clone(), *st))
        .collect();
    if wrapped.is_empty() {
        let hint = match r.state {
            RunState::External => t(
                "La console di questo server è nella finestra/servizio che l'ha avviato.",
                "This server's console lives in the window/service that started it.",
            ),
            RunState::Running => t("In attesa di output…", "Waiting for output…"),
            RunState::Stopped => t(
                "Nessun output. Premi S per avviare il server.",
                "No output yet. Press S to start the server.",
            ),
        };
        shown = vec![
            Line::raw(""),
            Line::styled(format!(" {hint}"), Style::new().fg(DIM)),
        ];
    }
    let scroll_note = if scroll > 0 {
        format!(
            " ↑ {scroll} · End {} ",
            t("per tornare giù", "to go back down")
        )
    } else {
        String::new()
    };
    let console_block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(DIM))
        .title(Span::styled(" Console ", Style::new().bold()))
        .title(Line::from(Span::styled(scroll_note, Style::new().fg(WARN))).right_aligned());
    f.render_widget(Paragraph::new(shown).block(console_block), console);

    // Riga di comando
    let (text, style, border) = if app.input_mode {
        (
            Line::from(vec![
                Span::styled("› ", Style::new().fg(ACCENT2).bold()),
                Span::raw(app.input.clone()),
            ]),
            Style::new(),
            ACCENT2,
        )
    } else {
        (
            Line::from(Span::styled(
                t(
                    "Premi Invio per scrivere un comando (es. say ciao, op Steve, list)",
                    "Press Enter to type a command (e.g. say hi, op Steve, list)",
                ),
                Style::new().fg(DIM),
            )),
            Style::new(),
            DIM,
        )
    };
    let input_block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(border))
        .title(Span::styled(
            format!(" {} ", t("Comando", "Command")),
            Style::new().bold(),
        ));
    f.render_widget(Paragraph::new(text).style(style).block(input_block), input);
    if app.input_mode {
        let x = input.x + 3 + app.input.width() as u16;
        if x < input.x + input.width - 1 {
            f.set_cursor_position((x, input.y + 1));
        }
    }
}

fn draw_welcome(f: &mut Frame, app: &App, area: Rect) {
    let key = |k: &'static str| {
        Span::styled(
            format!(" {k} "),
            Style::new().fg(Color::Black).bg(ACCENT2).bold(),
        )
    };
    let mut lines = vec![
        Line::raw(""),
        Line::styled(
            t("Benvenuto in GSMM", "Welcome to GSMM"),
            Style::new().fg(ACCENT).bold(),
        ),
        Line::raw(""),
        Line::raw(t(
            "Qui gestisci i tuoi server Minecraft. Per cominciare:",
            "Manage your Minecraft servers from here. To get started:",
        )),
        Line::raw(""),
        Line::from(vec![
            key("N"),
            Span::raw(t(
                "  crea un nuovo server (ti guido passo passo)",
                "  create a new server (step by step)",
            )),
        ]),
        Line::raw(""),
        Line::from(vec![
            key("A"),
            Span::raw(t(
                "  aggiungi un server che hai già",
                "  add a server you already have",
            )),
        ]),
        Line::raw(""),
        Line::from(vec![
            key("W"),
            Span::raw(t(
                "  apri l'interfaccia web nel browser",
                "  open the web interface in the browser",
            )),
        ]),
        Line::raw(""),
        Line::from(vec![
            key("?"),
            Span::raw(t("  tutti i tasti", "  all keys")),
        ]),
    ];
    if let Some(w) = &app.web {
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            format!(
                "{} {}",
                t(
                    "La dashboard web è già attiva su",
                    "The web dashboard is already running at"
                ),
                w.url()
            ),
            Style::new().fg(DIM),
        ));
    }
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(DIM));
    f.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: false })
            .block(block),
        area,
    );
}

fn draw_status(f: &mut Frame, app: &App, area: Rect) {
    if let Some((msg, color, at)) = &app.status {
        if at.elapsed() < Duration::from_secs(8) {
            let p = Paragraph::new(Line::styled(format!(" {msg}"), Style::new().fg(*color)));
            f.render_widget(p, area);
        }
    }
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let k = |key: &'static str, label: &'static str| {
        vec![
            Span::styled(
                format!(" {key} "),
                Style::new().fg(Color::White).bg(Color::Indexed(238)).bold(),
            ),
            Span::styled(format!(" {label}  "), Style::new().fg(DIM)),
        ]
    };
    let spans: Vec<Span> = if app.input_mode {
        [
            k(t("Invio", "Enter"), t("invia", "send")),
            k("↑↓", t("cronologia", "history")),
            k(t("PagSu/Giù", "PgUp/Dn"), t("scorri", "scroll")),
            k("Esc", t("chiudi", "close")),
        ]
        .concat()
    } else {
        [
            k("↑↓", "server"),
            k("S", t("avvia", "start")),
            k("X", t("ferma", "stop")),
            k("R", t("riavvia", "restart")),
            k(t("Invio", "Enter"), t("comando", "command")),
            k("B", "backup"),
            k("W", "web"),
            k("N", t("nuovo", "new")),
            k("?", t("aiuto", "help")),
            k("Q", t("esci", "quit")),
        ]
        .concat()
    };
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(2));
    let h = h.min(area.height.saturating_sub(2));
    Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    }
}

fn draw_dialog(f: &mut Frame, area: Rect, title: &str, body: &str, color: Color) {
    let lines: Vec<&str> = body.lines().collect();
    let w = lines.iter().map(|l| l.width()).max().unwrap_or(10) as u16 + 6;
    let h = lines.len() as u16 + 4;
    let r = centered(area, w, h);
    f.render_widget(Clear, r);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(color))
        .title(Span::styled(
            title.to_string(),
            Style::new().fg(color).bold(),
        ));
    let text: Vec<Line> = std::iter::once(Line::raw(""))
        .chain(lines.iter().map(|l| Line::raw(l.to_string())))
        .collect();
    f.render_widget(
        Paragraph::new(text)
            .alignment(Alignment::Center)
            .block(block),
        r,
    );
}

fn draw_help(f: &mut Frame, app: &App, area: Rect) {
    let rows: Vec<(&str, &str)> = vec![
        ("↑ ↓", t("scegli il server", "pick a server")),
        ("S", t("avvia il server", "start the server")),
        (
            "X",
            t(
                "ferma il server (salva il mondo)",
                "stop the server (saves the world)",
            ),
        ),
        ("R", t("riavvia", "restart")),
        (
            t("Invio", "Enter"),
            t("scrivi un comando nella console", "type a console command"),
        ),
        (
            t("PagSu PagGiù", "PgUp PgDn"),
            t("scorri la console", "scroll the console"),
        ),
        ("B", t("backup del mondo adesso", "back up the world now")),
        (
            "W",
            t(
                "apri l'interfaccia web (già collegata)",
                "open the web interface (already logged in)",
            ),
        ),
        ("N", t("crea un nuovo server", "create a new server")),
        (
            "A",
            t("aggiungi un server esistente", "add an existing server"),
        ),
        (
            "D",
            t(
                "togli dall'elenco (non cancella i file)",
                "remove from list (keeps files)",
            ),
        ),
        (
            "Q",
            t(
                "esci (salva e ferma i server accesi)",
                "quit (saves and stops running servers)",
            ),
        ),
    ];
    let mut lines = vec![Line::raw("")];
    for (k, d) in &rows {
        lines.push(Line::from(vec![
            Span::styled(format!("  {:<14}", k), Style::new().fg(ACCENT2).bold()),
            Span::raw(d.to_string()),
        ]));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        t(
            "  Tutto quello che fai qui si vede anche nella web, e viceversa.",
            "  Everything you do here also shows in the web UI, and vice versa.",
        ),
        Style::new().fg(DIM),
    ));
    if let Some(w) = &app.web {
        lines.push(Line::from(vec![
            Span::styled(
                t(
                    "  Token web (per un altro browser): ",
                    "  Web token (for another browser): ",
                ),
                Style::new().fg(DIM),
            ),
            Span::styled(w.token.clone(), Style::new().bold()),
        ]));
    }
    lines.push(Line::styled(
        t(
            "  Premi un tasto per chiudere.",
            "  Press any key to close.",
        ),
        Style::new().fg(DIM),
    ));
    let h = lines.len() as u16 + 2;
    let r = centered(area, 80, h);
    f.render_widget(Clear, r);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Span::styled(
            t(" Tasti ", " Keys "),
            Style::new().fg(ACCENT).bold(),
        ));
    f.render_widget(Paragraph::new(lines).block(block), r);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_splits_by_width() {
        assert_eq!(wrap("abcdef", 4), vec!["abcd", "ef"]);
        assert_eq!(wrap("", 4), vec![""]);
    }

    #[test]
    fn clean_strips_ansi_and_section_codes() {
        assert_eq!(clean_line("\x1b[32m§aHello\x1b[0m"), "Hello");
    }

    #[test]
    fn log_level_colors() {
        assert_eq!(
            line_style("[12:00:00] [Server thread/WARN]: lag").fg,
            Some(WARN)
        );
        assert_eq!(
            line_style("[12:00:00] [Server thread/ERROR]: boom").fg,
            Some(ERR)
        );
        assert_eq!(
            line_style("[12:00:00] [Server thread/INFO]: Unknown command, see below for error").fg,
            None
        );
    }

    #[test]
    fn names_are_validated() {
        assert!(valid_name("survival 2"));
        assert!(!valid_name("../evil"));
        assert!(!valid_name(""));
    }
}
