# ⛏️ GSMM

**GSMM** è un gestore di server Minecraft **ultra-leggero**, modulare e multipiattaforma (Linux, Windows, macOS) scritto in **Rust**.

Progettato per garantire il **minimo consumo di risorse** (~10 MB di RAM, 0% CPU in idle), include sia una potente **CLI interattiva** (ideale per ambienti headless e VPS) sia una **Web UI moderna embedded** in un unico binario autonomo.

> **Versione attuale: v0.2.1** — loader supportati: Vanilla, Paper, Purpur, Fabric, Forge, NeoForge.
>
> 📖 **Vuoi capire come funziona dentro?** Leggi la [guida completa al progetto](docs/GUIDA_PROGETTO.md): architettura, logica di ogni scelta e documentazione del codice modulo per modulo.

---

## 🚀 Caratteristiche Principali

* **Multi-Server Globale**:
  * Registro centralizzato (`~/.config/gsmm/registry.json`) per gestire più server contemporaneamente.
  * Selezione e controllo simultaneo di più istanze dalla stessa Web UI o tramite CLI.
* **Monitor Risorse Integrato (Ultra-Leggero)**:
  * Monitoraggio in tempo reale di **CPU %**, **RAM fisica reale (RSS)** rispetto al limite configurato, e **Uptime**.
  * Lettura diretta a bassissimo overhead via `/proc` su Linux con fallback compatibile per altri sistemi operativi.
  * Visualizzazione in console live e con mini-barre dinamiche nella Web UI.
* **Download & Setup Automatico in 1-Click**:
  * **Vanilla**: Mojang Version Manifest (`piston-meta`) con verifica SHA-1.
  * **Paper**: PaperMC Fill API v3 con fallback API v2 legacy e verifica SHA-256.
  * **Purpur**: API ufficiale PurpurMC (`api.purpurmc.org/v2`).
  * **Fabric**: Fabric Meta API con installazione del server launcher jar.
  * **Forge / NeoForge**: installer headless con launcher moderno (`@unix_args.txt` / `@windows_args.txt`) per MC 1.17+.
* **Integrazione Modrinth (API v2)**:
  * Ricerca e download di mod direttamente da terminale o browser.
  * Risoluzione automatica di versione, loader e **dipendenze richieste** (es. *Fabric API*).
* **Daemon, Auto-Restart & Notifiche**:
  * `gsmm start --daemon` esegue il server come supervisore: log su stdout, arresto graceful con SIGTERM/SIGINT.
  * **Auto-restart** configurabile in caso di crash del processo Java (max 3 tentativi, 5s di distanza); un arresto volontario (`stop` da console, exit code 0) non riavvia.
  * **Webhook Discord** opzionale per notifiche di avvio, arresto e crash.
  * Integrazione **systemd / launchd / Task Scheduler** pronta all'uso (`gsmm service install`).
* **Sicurezza & Web UI Protetta**:
  * Token di autenticazione monouso generato ad ogni avvio della Web UI e mostrato nel terminale.
  * Blocco a **dispositivo singolo** (1 sola sessione attiva per volta via IP, con scadenza dopo 1 ora di inattività).
  * WebSocket autenticato (il token viene inviato nel primo messaggio, mai nell'URL).
  * Gestione completa da interfaccia: console live WebSocket, mod, diagnostica e impostazioni.
* **Metriche & Storico**:
  * **Dashboard storico** nella Web UI: grafico CPU/RAM degli ultimi minuti (`/api/stats/history`) disegnato su canvas.
* **Diagnostica Rete & Port Forwarding**:
  * Rilevamento istantaneo dell'IP locale (LAN) e dell'IP pubblico (WAN).
  * Verifica dello stato di ascolto locale della porta e istruzioni per il port forwarding.
* **Backup & Ripristino**:
  * Backup compressi `.tar.gz` con `save-all flush` automatico se il server è attivo.
  * **Retention configurabile** e comandi `backup list` / `backup restore` con conferma interattiva.
* **Upgrade Senza Perdita Dati**:
  * Aggiorna la versione di Minecraft o cambia loader mantenendo il mondo (`world/`) intatto al 100%.

---

## 📦 Installazione e Compilazione

### Prerequisiti
* [Rust & Cargo](https://rustup.rs/) (1.75+)
* Java (compatibile con la versione di Minecraft scelta)

### Compilazione dal sorgente
```bash
# Clona il repository
git clone https://github.com/PlayerintheBUG/GSMM.git
cd GSMM

# Compila la build ottimizzata
cargo build --release

# (Opzionale su Linux/macOS) Installa il binario a livello globale
sudo cp target/release/gsmm /usr/local/bin/
```

---

## 🛠️ Guida ai Comandi CLI

### 1. Inizializzazione Server (`init`)
Crea e configura una nuova istanza di Minecraft:
```bash
# Modalità wizard interattivo con menu a frecce
gsmm init

# Oppure configurazione rapida diretta con nome per il registro
gsmm init -v 1.21.1 -l fabric -r 4096 -n survival -m "lithium,ferrite-core"
```

### 2. Gestione Multi-Server (`server`)
Gestisci le istanze registrate nel registro globale:
```bash
# Elenca tutti i server registrati e il loro stato
gsmm server list

# Aggiunge un server esistente al registro (dalla cartella corrente o specificando il percorso)
gsmm server add survival
gsmm server add creative --path /home/utente/minecraft/creative

# Rimuove un server dal registro (i file non vengono eliminati)
gsmm server remove creative
```

### 3. Avvio e Console Live (`start`)
```bash
# Avvia il server nella cartella corrente (console interattiva in primo piano)
gsmm start

# Oppure specificando un limite temporaneo di RAM (MB)
gsmm start --ram 8192

# Modalità daemon/supervisore: log su stdout, arresto graceful con Ctrl+C o SIGTERM,
# auto-restart in caso di crash (se abilitato nella config del server)
gsmm start --daemon -n survival

# Arresta un server gestito da un altro processo GSMM (anche da un'altra sessione SSH)
gsmm stop -n survival
```
* `gsmm stop` invia SIGTERM direttamente al processo Java (letto da `server.lock`): la JVM esegue gli *shutdown hook* salvando il mondo prima di uscire.
* Il lock file impedisce doppii avvii sulla stessa directory, anche da processi GSMM diversi (CLI e Web UI).

Durante l'esecuzione, la console accetta sia comandi Minecraft che comandi speciali GSMM:
* **Comandi Minecraft**: `help`, `op nome`, `whitelist add nome`, `stop`
* **Comandi GSMM in tempo reale**:
  * `!status` $\rightarrow$ Mostra PID, CPU %, RAM reale usata su totale configurato e Uptime.
  * `!check` $\rightarrow$ Mostra IP LAN, IP Pubblico e diagnostica porta.
  * `!backup` $\rightarrow$ Esegue un backup compresso istantaneo del mondo.
  * `!mod search <query>` $\rightarrow$ Cerca mod su Modrinth.
  * `!mod add <slug>` $\rightarrow$ Scarica e installa mod al volo in `mods/`.
  * `!mod list` $\rightarrow$ Elenca le mod attualmente presenti.
  * `!mod remove <file>` $\rightarrow$ Rimuove una mod.
  * `!help` $\rightarrow$ Mostra l'elenco dei comandi GSMM disponibili.

### 4. Interfaccia Grafica Web (`web`)
```bash
# Avvia la Web UI sulla porta predefinita (8080), in ascolto su tutte le interfacce
gsmm web

# Solo localhost + porta personalizzata, senza apertura automatica del browser
gsmm web --port 3000 --no-open --host 127.0.0.1
```
* All'avvio viene stampato a terminale un **Token di sicurezza**.
* Apri il browser, inserisci il token per autenticarti.
* Accesso limitato a **1 solo dispositivo alla volta** (la sessione scade dopo 1 ora di inattività).
* Dalla Web UI puoi controllare tutti i server registrati, vedere console live, installare mod, monitorare le risorse con **grafico storico CPU/RAM** e aggiornare le impostazioni.

### 5. Installazione come Servizio di Sistema (`service`)
Rende l'avvio del server automatico all'accensione della macchina:
```bash
# Installa come servizio (systemd su Linux, launchd su macOS, scheduler su Windows)
gsmm service install

# Con nome personalizzato
gsmm service install --name survival

# Controlla lo stato o disinstalla il servizio
gsmm service status survival
gsmm service uninstall survival
```

### 6. Aggiornamento Versione & Cambio Loader (`upgrade`)
```bash
# Wizard interattivo
gsmm upgrade

# Diretto da riga di comando
gsmm upgrade --version 1.21.4 --loader fabric --backup true
```
*Scarica i nuovi file e aggiorna la configurazione mantenendo inalterata la cartella `world/`.*

### 7. Backup del Mondo (`backup`)
```bash
# Crea un backup compresso del mondo (con save-all flush se il server è attivo)
gsmm backup -n survival

# Elenca i backup disponibili con dimensione e data
gsmm backup list -n survival

# Ripristina un backup (con conferma interattiva: sovrascrive world/)
gsmm backup restore -n survival
```
* Gli archivi `.tar.gz` vengono salvati nella cartella `backups/` della directory del server.
* **Retention automatica**: vengono conservati i 10 backup più recenti.

### 8. Gestione Mod da CLI (`mod`)
```bash
gsmm mod search "voice chat"       # Cerca mod compatibili su Modrinth
gsmm mod add simple-voice-chat     # Installa con risoluzione automatica delle dipendenze
gsmm mod list                      # Elenca mod installate in mods/
gsmm mod remove simple-voice-chat  # Rimuove una mod
```

### 9. Verifica di Rete (`check`)
```bash
gsmm check
gsmm check --port 25565
```
*Fornisce gli indirizzi IP (LAN e WAN) formattati e pronti da condividere con altri giocatori.*

---

## ⚙️ Configurazione del Server (`.gsmm.json`)

Ogni directory server contiene un file `.gsmm.json` con la configurazione GSMM. Campi principali:

| Campo | Tipo | Descrizione |
|---|---|---|
| `name` | string | Nome/MOTD del server |
| `mc_version` | string | Versione di Minecraft (es. `1.21.1`) |
| `loader` | string | `vanilla`, `paper`, `purpur`, `fabric`, `forge`, `neoforge` |
| `server_jar` | string | Nome del jar principale |
| `java_path` | string/null | Percorso Java personalizzato (auto-rilevato se null) |
| `ram_min_mb` / `ram_max_mb` | number | Heap JVM in MB (`-Xms` / `-Xmx`) |
| `port` | number | Porta del server (sincronizzata con `server.properties`) |
| `jvm_args` | array | Flag JVM aggiuntivi |
| `launch_args_file` | string/null | File `@args` per i launcher moderni Forge/NeoForge |
| `auto_restart` | bool | Auto-restart dopo un crash (usato da `start --daemon`) |
| `discord_webhook_url` | string/null | Webhook Discord per notifiche avvio/arresto/crash |

---

## 📁 Struttura del Progetto

```text
GSMM/
├── src/
│   ├── main.rs            # Entry point dell'applicazione
│   ├── cli/               # Parser argomenti clap, comandi e wizard interattivo
│   ├── core/
│   │   ├── config.rs      # Gestione file di configurazione (.gsmm.json)
│   │   ├── java.rs        # Rilevamento e validazione versioni Java
│   │   ├── process.rs     # Gestore del processo Java, lock anti-doppio-avvio, supervisore daemon
│   │   ├── metrics.rs     # Monitor risorse ultra-leggero (CPU, RAM, Uptime, storico)
│   │   └── backup.rs      # Backup/ripristino archivi compressi tar.gz con retention
│   ├── downloader/        # Client API Mojang, PaperMC, Purpur, Fabric, Forge, NeoForge e Modrinth
│   ├── network/           # Diagnostica IP LAN/WAN e verifica porte
│   ├── registry/          # Registro globale multi-server (~/.config/gsmm/registry.json)
│   ├── service/           # Gestione servizi di sistema (systemd, launchd, task scheduler)
│   └── web/               # Server Axum, middleware token auth, WebSocket e Web UI embedded
├── Cargo.toml
└── LICENSE
```

---

## 📄 Licenza

Questo progetto è rilasciato sotto licenza **GNU General Public License v3.0 (GPL-3.0)**. Consulta il file [LICENSE](LICENSE) per i dettagli completi.
