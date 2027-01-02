# 📖 Guida completa al progetto GSMM

> Documentazione tecnica di come funziona **tutto** GSMM: architettura, logica dietro
> ogni scelta, e documentazione del codice modulo per modulo. Riferimenti nel formato
> `file.rs:linea` (possono variare leggermente con l'evoluzione del codice).
>
> Versione di riferimento: **v0.2.1** (fix di robustezza e sicurezza post-review).

---

## Indice

1. [Cos'è GSMM e la filosofia del progetto](#1-cosè-gsmm-e-la-filosofia-del-progetto)
2. [Architettura generale](#2-architettura-generale)
3. [Modello dati](#3-modello-dati)
4. [Documentazione dei moduli](#4-documentazione-dei-moduli)
   - 4.1 [Entry point e CLI](#41-entry-point-e-cli)
   - 4.2 [core/config — la configurazione](#42-coreconfig--la-configurazione)
   - 4.3 [core/java — rilevamento Java](#43-corejava--rilevamento-java)
   - 4.4 [core/process — il cuore: gestione del processo](#44-coreprocess--il-cuore-gestione-del-processo)
   - 4.5 [core/metrics — metriche ultralegger](#45-coremetrics--metriche-ultralegger)
   - 4.6 [core/backup — backup e ripristino](#46-corebackup--backup-e-ripristino)
   - 4.7 [downloader — tutte le API esterne](#47-downloader--tutte-le-api-esterne)
   - 4.8 [registry — registro multi-server](#48-registry--registro-multi-server)
   - 4.9 [network — diagnostica rete](#49-network--diagnostica-rete)
   - 4.10 [service — systemd/launchd/Task Scheduler](#410-service--systemdlaunchdtask-scheduler)
   - 4.11 [web — server Axum e Web UI](#411-web--server-axum-e-web-ui)
   - 4.12 [app — il pannello TUI e i pacchetti di installazione](#412-app--il-pannello-tui-e-i-pacchetti-di-installazione)
5. [Flussi end-to-end](#5-flussi-end-to-end)
6. [Le decisioni di design (il "perché")](#6-le-decisioni-di-design-il-perché)
7. [Sicurezza](#7-sicurezza)
8. [Test](#8-test)
9. [Come estendere il progetto](#9-come-estendere-il-progetto)
10. [Dipendenze e perché](#10-dipendenze-e-perché)

---

## 1. Cos'è GSMM e la filosofia del progetto

GSMM (**G**SMM **S**erver **M**anager for **M**inecraft) è un gestore di server Minecraft
scritto in Rust, distribuito come **unico binario autonomo** (~10 MB) che include:

- una **CLI interattiva** (wizard, console live con comandi `!status`, `!backup`, …)
- una **Web UI** con frontend statico **embedded nel binario** (`rust-embed`)
- un **supervisore daemon** pensato per systemd/launchd/Task Scheduler

### Filosofia

| Principio | Come si traduce nel codice |
|---|---|
| **Zero carico in idle** | Le metriche leggono direttamente `/proc/<pid>/stat` e `/proc/<pid>/status` su Linux (~microsecondi), senza daemon esterni né librerie pesanti |
| **Semplicità operativa** | Nessun database: stato su **file JSON** (`.gsmm.json` per server, `registry.json` globale), scritti in modo **atomico** (tmp + rename) |
| **Robustezza** | Lock anti-doppio-avvio con PID, verifiche SHA-1/SHA-256 dei download, download atomici (`.gsmm-part` + rename), `kill_on_drop` per non lasciare orfani Java |
| **Sicurezza prudente** | Token monouso per sessione web, single-device, WebSocket autenticato nel primo messaggio, nessun CORS permissivo |
| **Tutto async (tokio)** | I/O di rete e disco non bloccano; le parti CPU-bound (tar.gz) vanno in `spawn_blocking` |

---

## 2. Architettura generale

```text
                          ┌─────────────────────────────┐
                          │           main.rs           │
                          │  parse CLI → handle_command │
                          └──────────────┬──────────────┘
                                         │
        ┌──────────────┬─────────────────┼──────────────────┬──────────────┐
        ▼              ▼                 ▼                  ▼              ▼
   cli/commands   cli/interactive   web/server.rs     service/mod.rs   registry/
   (comandi)      (wizard inquire)  (Axum + WS)       (systemd/…)      (registro)
        │              │                 │
        ▼              ▼                 ▼
   ┌─────────────────────────────────────────────┐
   │                 core/                        │
   │  process.rs  ← ServerManager (singleton      │
   │                 per directory server)        │
   │  config.rs   ← ServerConfig (.gsmm.json)     │
   │  metrics.rs  ← /proc o sysinfo               │
   │  backup.rs   ← tar.gz + retention            │
   │  java.rs     ← detect + compatibilità        │
   └──────────────┬──────────────────────────────┘
                  ▼
   ┌─────────────────────────────────────────────┐
   │              downloader/                     │
   │  mod.rs     http_client, hash, download      │
   │  mojang     Vanilla (piston-meta)            │
   │  papermc    Paper (Fill v3, build STABLE)    │
   │  purpur     Purpur (api.purpurmc.org/v2)     │
   │  fabric     Fabric (meta.fabricmc.net)       │
   │  forge      Forge (promotions + maven)       │
   │  neoforge   NeoForge (maven.neoforged.net)   │
   │  modrinth   Mod (api.modrinth.com/v2)        │
   └─────────────────────────────────────────────┘
```

**Tre processi possono coesistere** e tutti si coordinano tramite il **lock file**:

```text
gsmm start (console)  ─┐
gsmm start --daemon    ├─→  server.lock (PID Java)  ←─ gsmm stop (altro processo/SSH)
gsmm web (Web UI)     ─┘
```

Chi detiene il processo Java scrive il **suo PID nel lock file**; gli altri processi GSMM
leggono il PID e sanno se il server è vivo e come fermarlo, anche da sessioni diverse.

---

## 3. Modello dati

### `ServerConfig` — `src/core/config.rs:46`

Il file `.gsmm.json` dentro ogni directory server. È **l'unica fonte di verità** sul server.

| Campo | Significato | Note |
|---|---|---|
| `name` | Nome/MOTD del server | Usato anche come nome nel registro |
| `mc_version` | Versione Minecraft (es. `1.21.1`) | Guida la scelta di Java e dei download |
| `loader` | `Vanilla`/`Paper`/`Purpur`/`Fabric`/`Forge`/`NeoForge` | Enum `LoaderType` (`config.rs:7`) |
| `server_jar` | Nome del jar principale | Per i launcher moderni può essere fittizio |
| `launch_args_file` | Percorso relativo del file `@args` | **Solo Forge/NeoForge 1.17+**: java viene invocato con `@unix_args.txt` invece di `-jar` |
| `java_path` | Percorso Java personalizzato | `None` = auto-rilevamento **consapevole della versione MC** (`detect_java_for_mc`): cerca tra tutti i candidati una JVM con la major version raccomandata, altrimenti usa la più vicina con warning |
| `ram_min_mb` / `ram_max_mb` | `-Xms` / `-Xmx` | |
| `port` | Porta server | Sincronizzata automaticamente con `server.properties` |
| `jvm_args` | Flag JVM extra | Default: set G1GC tuned |
| `auto_restart` | Auto-restart dopo crash | Usato solo dal supervisore (`start --daemon`) |
| `discord_webhook_url` | Webhook Discord notifiche | Fire-and-forget, opzionale |

Compatibilità: `launch_args_file`, `auto_restart` e `discord_webhook_url` hanno
`#[serde(default)]` — le config scritte da versioni precedenti continuano a funzionare
(test `config_backward_compat_new_fields_default`, `config.rs`).

### `ServerInstall` — `src/downloader/mod.rs:39`

Esito unificato di ogni installazione: `{ jar: String, launch_args_file: Option<String> }`.
Tutti i client di download restituiscono questo tipo, così `commands.rs` e `interactive.rs`
non contengono logica per-loader.

### `Registry` — `src/registry/mod.rs:21`

`~/.config/gsmm/registry.json`: lista di `ServerEntry { name, path }`. Mappa nomi
mnemonici ("survival") a directory assolute; gestisce più server da un'unica Web UI.

### `ServerStats` / `MetricsSample` — `src/core/metrics.rs:4` e `:39`

- `ServerStats`: fotografia istantanea (running, pid, cpu %, RSS MB, limite, uptime).
- `MetricsSample`: punto della serie storica `{ ts, cpu_percent, memory_mb }`
  conservata in un ring buffer da **180 campioni ogni 2 s = 6 minuti** (`process.rs:17`).

---

## 4. Documentazione dei moduli

### 4.1 Entry point e CLI

#### `src/main.rs`
Minimo indispensabile:
1. `Cli::parse()` (clap) — `main.rs:12`
2. Risolve la directory server: flag globale `-d/--dir` o cwd — `main.rs:15`
3. Crea la directory **solo per i comandi che la popolano** (wizard e `init`) —
   `gsmm status -d /percorso/con/typo` non crea cartelle spurie — poi delega a
   `handle_command` — `main.rs:22`
4. Errori → stderr + `exit(1)` (i codici di uscita non-zero contano per systemd)

#### `src/cli/mod.rs`
Dichiarazione declarativa di tutti i comandi con derive clap (`Commands` enum, `mod.rs:24`).
Punti notevoli:
- `Start { --ram, --daemon (-D) }` — `-D` maiuscola perché `-d` è già occupato dal
  `--dir` globale (un conflitto qui farebbe panico clap a runtime).
- `Web { --port, --host (-H, default 127.0.0.1), --no-open }` — `mod.rs:98-110`.
- `Backup` è un subcommand (`Create/List/Restore`) mentre gli altri comandi sono piatti.

#### `src/cli/commands.rs` — il dispatcher
- `handle_command` (`commands.rs:22`): match sul comando; risolve sempre la directory
  server (esplicita → registro → cwd) prima di agire.
- `stop_server_cli` (`commands.rs:427`): **arresto cross-processo**. Legge il lock file,
  valida che il PID sia vivo (`process_alive`) **e che sia davvero una JVM**
  (`pid_is_java` — difesa dal PID recycling: un PID riassegnato a un altro programma
  non viene mai SIGTERMato), poi chiama `process::stop_external`: `stop` via RCON se
  attivo, altrimenti SIGTERM su Unix; su Windows senza RCON serve `--force`
  (`taskkill /F`, senza salvataggio). Attende `stop_timeout_secs`, poi rimuove il lock.
- `upgrade_server_core` (`commands.rs:628`): il flusso di aggiornamento condiviso tra CLI
  e Web UI (dettagli in [Flussi](#5-flussi-end-to-end)).
- `handle_console_input` (`commands.rs:721`): parser dei comandi prefissati `!` o `gsmm `
  digitati nella console live (`!check`, `!status`, `!backup`, `!mod …`, `!help`).
  Restituisce `Ok(true)` se il comando è stato consumato da GSMM, `Ok(false)` se deve
  essere inoltrato a Minecraft.

#### `src/cli/interactive.rs` — i wizard
- `run_interactive_wizard` (`interactive.rs:17`): percorso `gsmm init`. Chiede versione,
  loader, RAM, porta, nome; scarica il server; opzionalmente installa mod da Modrinth;
  **chiede accettazione EULA obbligatoria**; chiede auto-restart e webhook Discord;
  scrive `eula.txt`, `server.properties` e `.gsmm.json`.
- `run_upgrade_wizard` (`interactive.rs:336`): percorso `gsmm upgrade`, con backup
  pre-clean opzionale.

### 4.2 core/config — la configurazione

- **`LoaderType`** (`config.rs:7`): enum con `FromStr` tollerante al caso e alias
  (`"neo"` → `NeoForge`). **Nessun fallback silenzioso**: un loader sconosciuto è errore,
  per non finire con config corrotte.
- **`atomic_write`** (`config.rs:100`): scrive su `*.tmp-<uuid>` e poi `rename`.
  Un crash a metà scrittura non lascia mai un file di configurazione troncato.
- **`load_from_dir` / `save_to_dir`** (`config.rs:112` / `:123`): lettura e scrittura di
  `.gsmm.json` via serde, con messaggi d'errore contestualizzati.
- **`ensure_eula`** (`config.rs:131`): crea `eula.txt` con `eula=true` (dopo conferma
  esplicita dell'utente nel wizard — GSMM non accetta mai la EULA al posto tuo in silenzio
  via CLI non-interattiva, tranne nell'installazione diretta dove lo dichiara a video).
- **`ensure_server_properties`** (`config.rs:142`): crea `server.properties` minimale se
  assente (`online-mode=true`, `enable-rcon=false`, porte allineate).
- **`sync_port_in_properties`** (`config.rs:157`): **sauro** della porta — riscrive solo le
  righe `server-port=`/`query.port=` preservando tutto il resto del file, aggiunge le chiavi
  se mancanti, scrive solo se qualcosa è cambiato. Chiamata a ogni `start` (`process.rs:197`):
  così cambiare `port` in `.gsmm.json` basta, senza toccare `server.properties` a mano.

### 4.3 core/java — rilevamento Java

- **`get_recommended_java_version`** (`java.rs:13`): tabella MC→Java hardcoded
  (\<1.17 → 8, \1.17–1.20.4 → 17, \1.20.5+ → 21). Semplice, ma **verificata** dai test.
- **`detect_java`** (`java.rs:40`): se l'utente ha configurato `java_path` usa solo quello;
  altrimenti scandisce i candidati tipici (`java` nel PATH, `JAVA_HOME`, percorsi
  SDKMAN/temurin ecc.) e restituisce il primo **valido**.
- **`check_java_executable`** (`java.rs:142`): lancia `java -version` e parsa la versione
  reale con regex — non ci si fida del nome del binario.
- **`validate_java_compatibility`** (`java.rs:189`): warning se la versione trovata non
  coincide con quella raccomandata (non blocca: l'utente potrebbe sapere cosa fa).

### 4.4 core/process — il cuore: gestione del processo

Il tipo centrale è **`ServerManager`** (`process.rs:43`), clonabile e condivisibile
(Arc interno): un'istanza per directory server, condivisa da CLI e Web UI nello stesso
processo, e **ri-creata ma coordinata via lock file** tra processi diversi.

Stato interno:
```text
ServerManager
├── inner:      Mutex<Option<RunningServer>>   // il processo Java, se attivo
├── log_sender: broadcast::Sender<String>      // canale log (CLI e WS si sottoscrivono)
├── history:    RwLock<VecDeque<MetricsSample>>// ring buffer 180 campioni
└── last_exit:  RwLock<Option<i32>>            // exit code dell'ultimo run (auto-restart)
```

#### Ciclo di vita di `start()` — `process.rs:105`

```text
1. **start_mutex**: l'intera sequenza è serializzata — due chiamate concorrenti
   (es. doppio POST `/api/start`) non possono spawnare due JVM
2. is_running()? → errore "già in esecuzione" (stesso processo)
3. detect_java_for_mc() → sceglie la JVM giusta per la versione MC (valida prima di toccare il disco)
4. Costruzione comando:
   - sempre: -Xms / -Xmx + jvm_args
   - se launch_args_file → java @<args_file relativo completo> nogui   (launcher moderni
     Forge/NeoForge: il CWD è la dir server, quindi serve il percorso intero tipo
     `@libraries/net/minecraftforge/.../unix_args.txt`, non solo il nome del file)
   - altrimenti           → java -jar <server_jar> nogui
5. kill_on_drop(true): se GSMM muore in modo anomalo, il Java viene ucciso (niente orfani)
6. sync_port_in_properties() → server.properties allineata alla config
7. acquire_lock() → server.lock con PID di GSMM (anti doppio avvio ANCHE cross-processo):
   creazione **atomica** (`create_new`) — due processi che partono insieme non possono
   entrambi vincere; un lock esistente è valutato come stale se il PID è morto o non è Java
8. spawn → stdout/stderr in due task che spingono su log_sender (broadcast)
9. lock file RISCRITTO con il PID JAVA (così gsmm stop può SIGTERMare la JVM direttamente)
10. spawn_history_sampler() → campiona CPU/RAM ogni 2 s nella storia
11. notify_discord("server avviato")
```

#### Lettura stato — `is_running()` e `stats_from_lock`
`is_running()` (`process.rs:63`) fa **reaping**: `child.try_wait()`; se il processo è
uscito registra `last_exit`, azzera lo stato e **rimuove il lock file**. È il punto
unico di verità: chiamato dal polling della console, dalla Web UI e dal supervisore.

`stats_from_lock` (`process.rs:322`) legge le metriche del PID Java via
`metrics::read_process_metrics` e calcola anche la percentuale RAM rispetto al limite
configurato (`memory_percent`), utile alla Web UI per la barra di occupazione.

#### `stop()` — arresto graceful — `process.rs:364`

```text
send_command("stop") → la JVM salva il mondo e esce
attesa fino a stop_timeout_secs (default 90 s, da .gsmm.json)
se ancora vivo → SIGTERM (Unix, shutdown hook) + 15 s
se ancora vivo → kill() forzata + rimozione lock
```

#### Console attaccata — `run_attached_cli()` — `process.rs:386`
`gsmm start` classico: log in colorato su terminale (WARN giallo, ERROR rosso), stdin
dell'utente parsing via `handle_console_input` (comandi `!…` per GSMM, tutto il resto
inoltrato allo stdin della JVM). `stop` digitato = arresto graceful. Il loop è un
`select!` su **stdin / segnali / morte del processo**: Ctrl+C ed EOF (Ctrl+D) causano
uno **shutdown graceful con salvataggio mondo** (prima GSMM moriva lasciando la JVM
orfana), e se il server muore da solo la console termina mostrandolo.

#### Supervisore — `run_supervisor()` — `process.rs:477`
`gsmm start --daemon`: nessuna console interattiva; log su stdout (→ journald con
systemd), gestione segnali:

```text
loop {
    select! {
        SIGTERM/SIGINT  → stop() graceful → Discord "arrestato" (await) → exit 0
        wait_exit()     →
            uptime > 60s  → contatore auto-restart azzerato (nuova "serie")
            exit code ∈ {0, None, 143, 130} → arresto volontario o esterno:
                              nessun riavvio → Discord "arrestato" → exit 0
            exit code ≠ 0    → CRASH:
                se !auto_restart → Discord + errore (exit ≠ 0: systemd può reagire)
                altrimenti, max 3 riavvii CONSECUTIVI (5 s di distanza):
                    durante l'attesa si può ancora ricevere SIGTERM → shutdown pulito
                    start() riuscito → si torna ad attendere nel loop esterno
                    3 fallimenti → Discord "❌" + errore
    }
}
```

Classificazione exit code (costanti `JVM_EXIT_*`): `0` = comando `stop` dalla JVM;
`143` (SIGTERM) e `130` (SIGINT) = arresto esterno volontario (systemd, `gsmm stop`
via lock); `None` = ucciso da segnale (OOM-killer). Tutti NON sono crash.

La distinzione **volontario vs crash** è ciò che rende l'auto-restart sicuro: se
l'admin spegne il server, GSMM non lo riavvia in loop. Il **contatore di riavvii si
azzera solo dopo 60 s di uptime** (`RESTART_RESET_UPTIME_SECS`): un crash immediato
in loop (EULA non accettata, porta occupata, jar corrotto) esaurisce i 3 tentativi
in ~15 s e si ferma, invece di ripartire all'infinito. Le notifiche finali
(arresto/crash-loop) usano `notify_discord_await`: l'invio è COMPLETATO prima che
il processo esca, altrimenti il task spawnato verrebbe cancellato e l'evento più
importante perso.

#### Notifiche Discord — `notify_discord()` — `process.rs:22`
Fire-and-forget (`tokio::spawn`): non blocca mai avvio/arresto; URL vuoto → no-op;
errore di rete → solo un warning su stderr. Eventi notificati: avvio, arresto
(daemon), crash, ogni tentativo di restart, esaurimento tentativi.

### 4.5 core/metrics — metriche ultralegger

Due implementazioni selezionate a compile-time:

**Linux** (`metrics.rs:48-120`) — lettura diretta, zero dipendenze:
- **RAM**: `VmRSS:` da `/proc/<pid>/status` (KB → MB).
- **CPU**: `utime + stime` da `/proc/<pid>/stat` (dopo l'ultima `)` per saltare il nome
  del processo, che può contenere spazi). La % è calcolata come **delta di tick tra due
  campioni / tempo reale trascorso**, assumendo `CLK_TCK=100` (standard Linux).
  Il campione precedente (`CpuSample`) è conservato in `RunningServer.cpu_sample`.
- Arrotondate a 1 decimale per non mostrare rumore.

**Non-Linux** (`metrics.rs:138`) — fallback **sysinfo** (compilato solo fuori da Linux,
vedi `Cargo.toml:32`): stesso output, CPU % calcolata dalla libreria.

**`process_alive`** (`metrics.rs:123`): `/proc/<pid>` esiste? (Linux) o refresh mirato
sysinfo. Usata dal lock file per scartare lock obsoleti.

Perché non sysinfo ovunque? Su Linux `/proc` costa microsecondi e nessuna allocazione;
sysinfo fa refresh di strutture molto più grandi. Con campionamento ogni 2 s la
differenza si sente su VPS piccoli.

### 4.6 core/backup — backup e ripristino

**`create_world_backup`** (`backup.rs:20`):
1. **Mutex `BACKUP_RESTORE_LOCK`**: mai un backup durante un restore (e viceversa) —
   anche con richieste Web UI concorrenti.
2. Se il server è gestito da **questo** processo GSMM: `save-off` + `save-all flush`
   (e attesa 3 s — il flush è asincrono lato Minecraft) per un tar **consistente**, poi
   `save-on` **SEMPRE a fine, anche se il backup fallisce** (prima un errore lasciava
   l'autosave disattivato: il mondo non veniva mai più salvato). Se il server gira in
   un altro processo GSMM, il flush non è possibile: il backup viene comunque fatto
   (tar.gz di file a caldo), ed è per questo che `stop`/`restore` sono protetti mentre
   `backup` è permesso.
3. La compressione tar.gz è CPU/IO-bound → **`spawn_blocking`**: non blocca il runtime
   async (la Web UI resta reattiva durante il backup).
4. **Scrittura su file temporaneo + rename atomico**: un backup interrotto (crash,
   disco pieno) non lascia mai un `.tar.gz` troncato col nome definitivo che sembrerebbe
   valido; i residui `.tmp` vengono puliti dal prune successivo.
5. **Retention**: `prune_old_backups` (`backup.rs:109`) tiene i `DEFAULT_KEEP = 10`
   (`backup.rs:15`) più recenti e tocca SOLO i file `world_backup_*.tar.gz` GSMM:
   qualsiasi altro `.gz`/archivio dell'utente nella stessa cartella non viene cancellato.

**`restore_world_backup`** (`backup.rs:163`) — guardie in ordine:
1. **Mutex** backup↔restore acquisito prima di tutto.
2. Il file è risolto relativo a `backups/` (mai uscire da lì).
3. **Conferma interattiva obbligatoria** (`inquire::Confirm`, default false) — sovrascrive
   il mondo.
4. **Guardia lock**: se `server.lock` contiene il PID di una JVM viva → rifiuto
   ("Arrestalo prima").

**`is_safe_entry` + `unpack_in` + no symlink** (in `restore_blocking`): difesa a tre
livelli contro il **tar-slip**. Ogni entry viene validata contro path traversal
(`../`, percorsi assoluti); le entry **symlink/hardlink vengono scartate** (il target
di un link non è validabile: potrebbe reindirizzare le scritture successive fuori
dalla directory server); l'estrazione usa `Entry::unpack_in(server_dir)` che
ri-valida ultimativamente che il path resti dentro la dir server. Un tar.gz ostile
non può scrivere fuori dalla dir server.

**`list_backups`** (`backup.rs:136`): nome + dimensione MB, ordinati.

### 4.7 downloader — tutte le API esterne

#### `downloader/mod.rs` — infrastruttura condivisa

- **`http_client()`** (`mod.rs:28`): l'**unico** costruttore di client HTTP del progetto:
  UA con versione (`GSMM/x.y.z`), connect timeout 10 s, read timeout 30 s. Ogni client
  API lo usa → un solo punto per regole/proxy future.
- **`download_file_with_progress`** (`mod.rs:85`): streaming su file con progress bar
  indicatif (nascosta se stderr non è TTY, es. sotto systemd). Scrittura su
  `<target>.gsmm-part` + **rename finale**: un download interrotto non lascia mai un jar
  corrotto che sembra valido.
- **`verify_hash`** (`mod.rs:175`): SHA-1 (Mojang) o SHA-256 (Paper). Mismatch → il file
  viene **eliminato** ed è errore: mai avviare un jar manomesso/troncato.
- **`find_launcher_args_file`** (`mod.rs:51`): ricerca ricorsiva (iterativa, con stack)
  di `unix_args.txt`/`windows_args.txt` sotto `libraries/` — il file generato dagli
  installer Forge/NeoForge moderni. Se ce ne sono più d'uno (più installazioni), vince
  il più recente per mtime.

#### I client API

| Client | File | API | Note di logica |
|---|---|---|---|
| **Mojang** (Vanilla) | `mojang.rs` | `piston-meta.mojang.com` | Manifest → URL versione → scarica server.jar con **SHA-1** dal manifesto |
| **Paper** | `papermc.rs` | **Fill v3** (`fill.papermc.io/v3`) | Elenco build, scelta dell'ultima STABLE, checksum sha256. La v2 è dismessa |
| **Purpur** | `purpur.rs` | `api.purpurmc.org/v2` | Client dedicato perché la Fill API **non ospita Purpur**; scarica l'ultima build della versione MC |
| **Fabric** | `fabric.rs` | `meta.fabricmc.net` + installer | Compose URL del launcher jar (versione gioco + loader + installer); jar unico, niente installer |
| **Forge** | `forge.rs` | `promotions_slim.json` + `maven.minecraftforge.net` | Vedi sotto |
| **NeoForge** | `neoforge.rs` | `maven.neoforged.net` | Stessa filosofia di Forge, URL diversi |
| **Modrinth** | `modrinth.rs` | `api.modrinth.com/v2` | Vedi sotto |

**Flusso Forge** (`forge.rs:41`):
```text
promotions_slim.json → "{mc}-recommended" (fallback "{mc}-latest")  [forge.rs:20]
→ full_version (gestisce suffissi di branch es. "10.13.4.1614-1.7.10")
→ download forge-<ver>-installer.jar dal maven
→ esecuzione ASINCRONA dell'installer: java -jar installer --installServer (headless)
→ attesa completamento → find_launcher_args_file() cerca @args in libraries/
→ ServerInstall { jar: installer, launch_args_file: "libraries/…/unix_args.txt" }
```
Perché l'installer? Da MC 1.17+ Forge non distribuisce più un server.jar monolitico:
l'installer prepara `libraries/` e il server si avvia solo tramite il file `@args`.
GSMM rende questo trasparente memorizzando `launch_args_file` nella config.

**Modrinth** (`modrinth.rs`):
- `search_mods` (`:94`): ricerca con filtri (versione MC, loader).
- `get_compatible_version` (`:144`): trova la release compatibile con MC + loader.
- **`install_mod_with_dependencies`** (`:193`): installa la mod e **ricorsivamente le
  dipendenze richieste** (`required`), con set di slug già installati per evitare loop;
  le versioni con `server_side == "unsupported"` vengono **rifiutate** (client-only).
- `modupdate.rs`: aggiornamento di mod/plugin in tre fasi. `plan_updates` riconosce i jar per
  hash e sceglie le versioni (mai da release a beta), `StagedUpdate::download` scarica e
  verifica in una cartella temporanea, `StagedUpdate::commit` scambia i file con rollback e
  sposta i vecchi in `backups/mods_<data>/`.
- `list_installed_mods` (`:312`): listing di `mods/` con metadata jar.

### 4.8 registry — registro multi-server

`src/registry/mod.rs` — piccola API sincrona (il registro si tocca raramente):
- `load()` → default vuoto se assente (prima esecuzione senza attriti) — `registry/mod.rs:35`
- `register()` → **canonicalizza** il percorso e deduplica per nome **o** percorso
  (impossibile avere due nomi per la stessa dir) — `registry/mod.rs:67`
- salvataggio **atomico** (tmp + rename) — `registry/mod.rs:54`
- `find_by_name` / `find_by_path` per la risoluzione dei comandi `--name`

### 4.9 network — diagnostica rete

- **`ip.rs`**: `get_local_ip` (UDP "connect trick" — non invia pacchetti, legge solo la
  route scelta), `get_public_ip` (servizi esterni con fallback), `get_network_info`.
- **`port_check.rs`**: `check_local_port` (prova bind sulla porta → libera o occupata?),
  `generate_diagnostics_report` che combina LAN/WAN/stato porta e produce le istruzioni
  di port forwarding. È lo stesso report esposto a `/api/diagnostics` per la Web UI.

### 4.10 service — systemd/launchd/Task Scheduler

`src/service/mod.rs` — `install_service` (`:11`) genera la unit giusta per l'OS:
- **systemd** (`:93`): `ExecStart="<gsmm>" start --daemon` (binario **quotato**: percorsi
  con spazi ok), `Restart=on-failure` + `SuccessExitStatus=143` (non `always`: un
  `gsmm stop` volontario non deve essere riavviato da systemd — la policy di riavvio
  del server Minecraft è già interna a GSMM), `WorkingDirectory=<dir>` — la modalità
  supervisore esiste proprio per questo. Se i permessi mancano, la unit d'esempio
  viene salvata in `/tmp/gsmm-<uuid>.service` (nome non prevedibile).
- **launchd** (`:262`): plist con `KeepAlive` e `ProgramArguments`.
- **Windows** (`:346`): `schtasks /Create` all'avvio.
- `which_gsmm` (`:421`): risolve il proprio binario (`current_exe`) per l'ExecStart,
  così il servizio funziona anche se GSMM non è nel PATH.

### 4.11 web — server Axum e Web UI

`src/web/server.rs` (~1200 righe) + `src/web/static/index.html` (frontend embedded).

#### Stato condiviso — `AppState` (`server.rs:49`)
```text
AppState
├── default_server_dir: Option<PathBuf>  // gsmm web dentro una cartella server
├── token: Arc<String>                   // UUID v4, rigenerato a ogni avvio
├── session: Mutex<Option<SessionState>> // { ip, last_seen } — UN solo dispositivo
└── managers: RwLock<HashMap<PathBuf, Arc<ServerManager>>>  // chiave = percorso canonico
```

**I manager sono keyati per percorso canonico** (`resolve_manager`, `server.rs:206`):
che tu arrivi da "server di default" o dal registro, il medesimo percorso canonico →
il medesimo `ServerManager`. Erano stati storicamente due oggetti diversi → due processi
Java sullo stesso mondo. Oggi impossibile per costruzione (e comunque bloccato dal lock).

#### Autenticazione — due strati

**1. Middleware HTTP** (`auth_middleware`, `server.rs:249`):
- Pubblici: asset statici (SPA) e `/api/login`.
- Protetti: `/api/*` richiede header `X-GSMM-Token` uguale al token.
- Dopo la validazione del token: `check_and_refresh_session` (`server.rs:226`):
  - stesso IP → rinnova `last_seen`;
  - altro IP e sessione scaduta (> 1 h, `SESSION_TTL` `server.rs:39`) → prende il posto;
  - altro IP e sessione viva → **409 Conflict** ("altro dispositivo connesso");
  - nessuna sessione → auto-claim (il token valido È il login).
- **`/ws` è escluso dal middleware**: il WebSocket non può leggere header custom dal
  browser → si autentica nel primo messaggio (sotto).

**2. Login esplicito** — `login_handler` (`server.rs:460`) applica la stessa semantica di
sessione (claim / già tuo / scaduta / conflitto) e `logout_handler` (`server.rs:497`)
rilascia la sessione **solo al proprietario**.

#### WebSocket console — `ws_handler` → `handle_socket` (`server.rs:~700`)

```text
1. entro 10 s deve arrivare {"token": "..."} come PRIMO messaggio
   → sbagliato: messaggio {"error":…} + close        (mai token nell'URL: finirebbe nei log)
2. check_and_refresh_session: stessa regola single-device delle API
3. resolve_manager(server=?) → manager del server (o del default)
4. loop select!:
   - log line dal broadcast  → Text al client
   - RecvError::Lagged       → avviso "N righe scartate" e si CONTINUA (niente close)
   - ogni 30 s               → Ping keepalive (atraversa proxy/timeout)
   - messaggi in ingresso    → Pong/ignora (la console invia comandi via /api/command)
```

#### Router — `build_router` (`server.rs:310`)

| Endpoint | Verbo | Funzione |
|---|---|---|
| `/api/login`, `/api/logout` | POST | Sessione |
| `/api/servers`, `/register`, `/unregister` | GET/POST | Registro |
| `/api/config`, `/api/status`, `/api/stats`, `/api/stats/history` | GET | Config e metriche |
| `/api/start`, `/api/stop`, `/api/command` | POST | Controllo processo |
| `/api/mods/search|install|list|remove` | GET/POST | Modrinth |
| `/api/mods/updates` | GET/POST | Controlla / installa gli aggiornamenti delle mod |
| `/api/diagnostics` | GET | Rete |
| `/api/server/upgrade`, `/backup`, `/ram` | POST | Manutenzione |
| `/ws` | GET (upgrade) | Console live |
| fallback | GET | SPA da `rust-embed` (`static_handler`, `server.rs:430`) |

**Frontend** (`static/index.html`): single-page vanilla JS. Al login salva il token in
memoria e lo manda come header `X-GSMM-Token` su ogni fetch; apre la WS mandando il
token nel primo messaggio; **grafico canvas** CPU/RAM alimentato da polling di
`/api/stats/history` + `/api/stats`; console live in tempo reale; selettore multi-server.

### 4.12 app — il pannello TUI e i pacchetti di installazione

`gsmm app` (e `gsmm` senza argomenti, che è ciò che lanciano le icone degli
installer) apre un pannello a schermo intero fatto con **ratatui**.

- **Un solo processo per TUI e Web.** `run_app` crea la mappa condivisa dei
  `ServerManager` (`web::server::Managers`) e la passa sia a
  `spawn_web_server` sia alla TUI: un server avviato dalla web compare acceso
  nel pannello (con la console) e viceversa. `gsmm web` usa la stessa funzione.
- **Login automatico.** `W` apre `http://localhost:PORTA/#token=…`: il token sta
  nel frammento `#`, che il browser non invia mai al server; `app.js` lo legge,
  fa il login e lo cancella dalla barra degli indirizzi.
- **stdout rediretto.** Molte parti del codice usano `println!` (download,
  avvio Java, backup): durante la TUI stdout/stderr vanno in
  `~/.config/gsmm/app.log` (`app/stdio.rs`: `dup2` su Unix, `SetStdHandle` su
  Windows) e il pannello disegna direttamente su `/dev/tty` / `CONOUT$`.
  Attenzione: crossterm chiede la posizione del cursore scrivendo su stdout,
  quindi `Terminal::new`/`clear()` vanno chiamati a stdout NON rediretto.
- **Wizard.** `N`/`A` sospendono la TUI (stdout ripristinato), usano i prompt
  `inquire` di sempre e poi tornano al pannello.
- **Uscita sicura.** `Q`, SIGHUP (finestra del terminale chiusa), SIGTERM o la
  chiusura della console su Windows fermano con salvataggio tutti i server
  avviati da questo processo.

I pacchetti stanno in `packaging/` e li costruisce `gsmm-release.yml`:
`.deb` (cargo-deb) e `.tar.gz` con `install.sh` per Linux (voce di menu con
`Terminal=true`), installer **Inno Setup** per Windows (collegamento a
`gsmm.exe app`, che apre da sé una console) e **GSMM.app** in un `.dmg` per
macOS (un piccolo script che fa `open -a Terminal` sul binario universale).

---

## 5. Flussi end-to-end

### 5.1 `gsmm init` — installazione

```text
wizard (interactive.rs:17)
→ domande: MC version, loader, RAM, porta, nome
→ installazione: il client API del loader restituisce ServerInstall
→ (opz.) mod da Modrinth con dipendenze
→ EULA confermata → eula.txt
→ server.properties minimale
→ domande: auto_restart, discord_webhook_url
→ .gsmm.json salvato (atomico)
→ server registrato nel registro globale
```

### 5.2 `gsmm start` vs `gsmm start --daemon`

| | console (`start`) | supervisore (`start --daemon`) |
|---|---|---|
| stdin utente | sì (comandi + `!…`) | no |
| log | terminale colorato | stdout (→ journald) |
| segnali | Ctrl+C | SIGTERM/SIGINT = stop graceful |
| crash | termina | **auto-restart** se `auto_restart` |
| uso tipico | gestione manuale | systemd / VPS |

Entrambi passano da `ServerManager::start()` → stesso lock, stesso sampler, stesse notifiche.

### 5.3 Arresto: tre strade

```text
1. `stop` nella console live            → manager.stop() in-process (stesso processo)
2. `gsmm stop` da un'altra sessione     → legge server.lock (PID JAVA) → SIGTERM alla JVM
                                          → shutdown hook JVM → mondo salvato → exit 0
3. SIGTERM al processo GSMM daemon      → run_supervisor riceve il segnale → stop() graceful
```
In tutti i casi il mondo viene salvato dalla JVM stessa: GSMM non killa mai per primo
senza aver dato `stop_timeout_secs` (default 90 s) di grazia e un SIGTERM.

### 5.4 `gsmm web` — sessione di controllo

```text
start_web_server (server.rs:344)
→ token UUID stampato a terminale (valido finché il processo resta attivo)
→ bind di default 127.0.0.1; warning esplicito se bind non-locale (--host 0.0.0.0)
→ Ctrl+C/SIGTERM: graceful shutdown che arresta i server avviati dalla Web UI
→ browser opzionale; axum::serve con ConnectInfo (serve l'IP per la sessione)
→ login → middleware su ogni /api/* → WS console → operazioni
```

### 5.5 `gsmm upgrade`

`upgrade_server_core` (`commands.rs:628`):
```text
(opz.) backup preventivo
→ guardia lock: server attivo? → rifiuta
→ controlla mod/plugin su Modrinth: incompatibili o rete assente → si ferma
→ scarica e verifica le nuove mod, poi scambia i jar in mods/ o plugins/
  (se un passo successivo fallisce, i vecchi tornano al loro posto)
→ scarica il NUOVO server con il client del loader scelto → ServerInstall
→ aggiorna SOLO i campi di versione della config (mc_version, loader, server_jar,
  launch_args_file) e salva atomicamente
→ world/ e server.properties restano intatti
```
Nota: `world/` non viene mai toccata — è il motivo per cui l'upgrade è "senza perdita dati".
I mondi Vanilla/Paper/Fabric sono compatibili tra loro nella pratica; i moddati
(Forge/NeoForge) richiedono attenzione da parte dell'utente (GSMM preserva i file, ma
la compatibilità delle mod dipende dalle mod stesse).

### 5.6 Backup via Web o CLI

Entrambe le strade chiamano `create_world_backup`; differenza: la Web UI passa sempre
il manager del server (→ save-all flush), la CLI lo passa se gestisce quel processo.

---

## 6. Le decisioni di design (il "perché")

**Perché un lock file e non un PID nel registro?**
Il registro è globale ma **il lock è per-directory**: vive e muore col server. Chiunque
(CLI, Web, altro terminale SSH) può leggerlo senza possedere lo stato in memoria.
Contiene il **PID Java** (non GSMM): così `gsmm stop` parla direttamente alla JVM e
sfrutta gli shutdown hook di Minecraft (salvataggio mondo pulito) anche se GSMM che l'ha
avviato non esiste più. La doppia scrittura (PID GSMM in `acquire_lock`, poi PID Java
dopo lo spawn) copre la finestra di avvio.

**Perché broadcast channel per i log?**
Un solo consumatore = problema quando CLI *e* WS vogliono lo stesso stream.
`broadcast::channel(500)`: ogni subscriber ha il suo cursore; un client lento prende
`Lagged` e GSMM lo avvisa **senza chiudere** la console né rallentare il server.

**Perché polling su `try_wait` invece di `wait()`?**
`child.wait()` consuma il child: con più osservatori (console, stats, supervisore) solo
uno riceverebbe l'evento. `try_wait()` è non-consumante, va chiamato ovunque, e il primo
che lo chiama fa il reaping in un punto unico (`is_running`) che aggiorna la stato
condiviso. Con poll 500 ms è sufficiente per un supervisore di server Minecraft.

**Perché `/proc` diretto?**
~10 righe di codice, zero librerie, microsecondi. La % CPU è l'unica parte "furba"
(delta di tick / tempo trascorso). Su Windows/macOS sysinfo, ma **solo lì** (feature
condizionale in Cargo.toml) per non appesantire la build Linux tipica.

**Perché solo Fill v3 per Paper?**
L'API v2 (`api.papermc.io/v2`) è stata dismessa e risponde `"error":"sunset"`.
GSMM legge l'elenco delle build di Fill v3 e sceglie la più recente con canale
STABLE (ripiega sulla più recente, con avviso, se non ce ne sono). Fill richiede
uno User-Agent con un contatto: `GSMM/<versione> (+https://github.com/PlayerintheBUG/GSMM)`.

**Perché il nuovo modulo `mcversion`?**
Da 26.1 Mojang numera le versioni ANNO.DROP[.PATCH] e richiede Java 25. Tutto il
codice che leggeva "1.X.Y" (Java consigliato, ramo NeoForge, downgrade) passa da
`McVersion::parse`, che capisce entrambi gli schemi e li ordina correttamente.

**Perché il file `@args` per Forge/NeoForge?**
Non è una scelta di GSMM: è il launcher moderno. L'installer non produce un jar
avviabile ma `libraries/net/minecraftforge/.../unix_args.txt` con l'intera classpath.
GSMM lo cerca, lo memorizza relativo nella config e avvia `java @unix_args.txt nogui`.
Il jar dell'installer resta in `server_jar` solo come riferimento.

**Perché single-device invece di sessioni multiple?**
Il target è l'hobbista con 1-2 server su un VPS: l'admin è una persona. Un solo device
attivo riduce drasticamente la superficie (nessuna sessione dimenticata su un PC
condiviso), e il TTL 1 h + auto-claim rendono il flusso pratico (riapro il browser,
rientro senza ridigitare il token se entro l'ora).

**Perché token nel primo messaggio WS e non nell'URL?**
I token negli URL finiscono nei log di proxy/access e nella cronologia. Il browser non
può impostare header su WebSocket → primo messaggio JSON è l'alternativa standard.

**Perché download atomici (`.gsmm-part` + rename) e scritture atomiche (tmp + rename)?**
Il rename è atomico su lo stesso filesystem: o il file non c'è, o è completo. Un
download interrotto o un crash durante il salvataggio della config non corrompono mai
lo stato su disco. Successivi avvii falliscono con errori chiari invece che con
jar/config corrotti difficili da diagnosticare.

**Perché `kill_on_drop(true)`?**
Se il processo GSMM gestore viene ucciso con SIGKILL (o crasha), tokio droppa il `Child`
→ la libreria uccide il Java. Senza, si avrebbero server orfani che continuano a scrivere
sul mondo mentre l'admin crede tutto fermo (e il lock risulterebbe obsoleto).

**Perché `spawn_blocking` per tar.gz?**
La compressione può tenere un core per secondi/minuti su mondi grandi. Dentro il runtime
async affamerebbe i worker (la Web UI smetterebbe di rispondere durante il backup).
`spawn_blocking` lo mette sul pool dedicato.

**Perché la porta viene sincronizzata a ogni avvio?**
`server.properties` appartiene a Minecraft, `.gsmm.json` a GSMM: due fonti che divergono
facilmente. La regola è "la config GSMM vince" e la sincronizzazione silenziosa a ogni
`start` elimina la classe di bug "cambio la porta ma non funziona".

---

## 7. Sicurezza

- **Token monouso per avvio** (UUID v4): stampato solo a terminale; scade riavviando la
  Web UI. Non persistito da nessuna parte.
- **Sessione single-device con TTL 1 h** + auto-claim su scadenza + logout esplicito.
- **WS autenticato nel primo messaggio**, con timeout 10 s: nessun socket anonimo.
- **Nessun header CORS permissivo** (rimossi): la Web UI è same-origin, di default
  raggiungibile da LAN solo se `--host` lo consente, con **warning a terminale**.
- **`X-GSMM-Token`** header custom su tutte le API.
- **Path traversal**: su più livelli — restore backup (`is_safe_entry` + scarto
  symlink/hardlink + `unpack_in`), risoluzione percorsi (`canonicalize` prima di
  confrontare e usare i path), `remove_mod` della Web UI (SOLO il `file_name()` del
  filename richiesto + verifica che il path risolto resti dentro `mods/`: un
  `"../server.jar"` o `/etc/passwd` vengono rifiutati).
- **PID recycling**: lock e stop cross-processo valutano il PID con `process_alive` +
  `pid_is_java` (legge `/proc/<pid>/cmdline` su Linux): un PID riassegnato dal kernel
  a un processo qualunque non viene mai SIGTERMato né fa bloccare avvii.
- **Integrità download**: SHA-1/SHA-256 verificati; mismatch → file eliminato. Il
  sidecar `.sha1` di Forge viene accettato solo se la risposta HTTP è un successo e
  contiene un hash della lunghezza giusta (un 404 HTML non fa più eliminare installer
  validi); anche il fallback v2 di Paper verifica lo sha256.
- **XSS nella Web UI**: tutto ciò che arriva da fonti esterne (nomi server, titoli e
  descrizioni Modrinth, nomi file mod) viene escapato (`esc()`) o inserito via
  `textContent` + `addEventListener`, mai via `innerHTML` grezzo.
- **Comandi console**: passano solo via `/api/command` (autenticato) o stdin locale;
  la WS di sola lettura non inoltra input alla JVM.
- **Frontend resiliente**: riconnessione WS con backoff esponenziale (3→30 s) e solo
  se la chiusura non è voluta; risposta 401 = ritorno automatico al login; la console
  a schermo ha un cap di 2000 righe per non esaurire memoria con log rumorosi.

Rischi residui noti (accettati, documentati): il token in chiaro in memoria e su rete
locale se si usa `--host 0.0.0.0` senza HTTPS (GSMM non fa TLS: usare un reverse proxy
se esposto a Internet); nessuna autenticazione multi-utente (scelta di prodotto).

---

## 8. Test

`cargo test` — 28 test, tutti offline (nessuna rete):

| Area | Test | Cosa prova |
|---|---|---|
| config | `loader_type_parse`, `config_roundtrip`, `atomic_write_works`, `sync_port_updates_only_port_lines` | Parsing loader, roundtrip JSON, scrittura atomica, sync porta selettiva |
| config | `old_config_without_launch_args_file_loads`, `config_backward_compat_new_fields_default` | Compatibilità con config di versioni precedenti |
| java | `recommended_java_versions`, `parse_java_version_strings`, `parse_java_version_unknown_is_tolerated` | Tabella MC→Java e parsing `java -version` |
| metrics | `offline_stats`, `uptime_formatting`, `own_process_is_alive` | Stati e formattazioni; `process_alive` su se stesso |
| downloader | `hash_verification_detects_mismatch`, `server_install_plain_jar` | Verifica hash (sha1/sha256) e tipo `ServerInstall` |
| forge | `forge_build_prefers_recommended`, `forge_build_falls_back_to_latest`, `forge_build_unknown_version_is_none` | Selezione build dalle promotions |
| registry | `register_unregister_roundtrip`, `register_replaces_same_name`, `load_missing_file_returns_empty` | Ciclo di vita registro |
| backup | `backup_and_restore_roundtrip`, `prune_keeps_newest`, `prune_ignores_foreign_gz_files`, `unsafe_tar_entries_are_rejected` | Roundtrip completo, retention, prune selettivo (non cancella archivi estranei), **rifiuto path traversal nei tar** |
| **web (integrazione)** | `api_requires_valid_token`, `login_logout_flow`, `ws_rejects_bad_token`, `ws_accepts_good_token_and_stays_open` | Router reale con `axum::serve` + client WS `tokio-tungstenite` (dev-dep) |

Nota sul test WS `ws_accepts_good_token_and_stays_open`: crea una directory server temporanea con `.gsmm.json`
minima e la imposta come `default_server_dir` — senza, `resolve_manager` chiuderebbe
il socket prima dell'handshake e il test perderebbe significato.

---

## 9. Come estendere il progetto

### Aggiungere un nuovo loader (es. Quilt)
1. Nuovo file `src/downloader/quilt.rs` con un client che implementa la stessa forma:
   `async fn download_and_install(&self, mc_version, target_dir, java_path) -> Result<ServerInstall>`.
2. Registrare il modulo in `src/downloader/mod.rs`.
3. Aggiungere la variante a `LoaderType` (`config.rs:7`) + parsing in `FromStr`
   + il braccio nel `match` di `upgrade_server_core` (`commands.rs:701`) e del wizard.
4. Test del parsing (come `forge.rs` fa per `find_forge_build`).

### Aggiungere un endpoint Web
1. Handler `async fn foo(State(state): State<AppState>, …) -> Result<Json<…>, ApiError>`
   in `server.rs`, che usa `resolve_manager` per il server.
2. `.route("/api/foo", post(foo))` in `build_router` — l'autenticazione arriva gratis
   dal middleware.
3. Lato frontend: `fetch("/api/foo", { headers: { "X-GSMM-Token": token } })`.

### Aggiungere un evento Discord
Chiamare `notify_discord(&config, "testo")` in `process.rs` nel punto dell'evento.
È già fire-and-forget: nessun autre setup.

### Aggiungere una metrica
Estendere `MetricsSample` (`metrics.rs:39`) con `#[serde(default)]` (compatibilità con
storie esistenti in memoria), aggiornare `stats_from_lock`/sampler e il grafico canvas
in `index.html`.

---

## 10. Dipendenze e perché

| Crate | Perché |
|---|---|
| `tokio` (full) | Runtime async: processo child, I/O, timer, segnali |
| `reqwest` (rustls, no default) | HTTP client; rustls = niente OpenSSL |
| `axum` + `ws` | Web server e WebSocket |
| `rust-embed` | Frontend dentro il binario |
| `serde` / `serde_json` | Config, registro, API, WS |
| `clap` (derive) | CLI dichiarativa |
| `inquire` | Prompt interattivi (wizard, conferme) |
| `indicatif` | Progress bar download (nascosta se non-TTY) |
| `colored` | Output CLI colorato |
| `anyhow` | Errori con contesto |
| `flate2` + `tar` | Backup tar.gz |
| `sha1` / `sha2` | Verifica integrità jar |
| `uuid` | Token web, nomi file temporanei atomici |
| `dirs` | Percorsi config utente (registro) |
| `regex` | Parsing `java -version`, API varie |
| `futures-util` | Stream download, split WS |
| `open` | Apertura browser |
| `sysinfo` *(solo non-Linux)* | Metriche fallback |
| `tokio-tungstenite` *(dev)* | Client WS per i test di integrazione |

---

*Guida generata dal codice sorgente (v0.2.1). Per l'uso quotidiano vedi il
[README](../README.md); per contribuire vedi la sezione 9.*
