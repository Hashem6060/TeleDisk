//! TeleDisk without a window, for servers: the same engine as the desktop app (same channel, index,
//! folders = channels, Sync), driven from the command line and run as a service.
//!
//!   teledisk-server login [--phone]   sign in once (QR code in the terminal, or phone number + code)
//!   teledisk-server run               connect, mount the drive folder and keep running (systemd)
//!   teledisk-server status            settings and login state
//!   teledisk-server set <key> <value> change a setting (see `help`)
//!   teledisk-server sync              bring new files from the chats selected for Sync, then exit
//!   teledisk-server logout            end the session on Telegram and forget it here
//!
//! Options: --data <folder> (default $TELEDISK_DATA or ~/.local/share/teledisk),
//!          --rclone <path> (default $TELEDISK_RCLONE or `rclone` from the PATH).

use anyhow::{anyhow, bail, Result};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use teledisk_core::engine::{traduz, Engine};

const AJUDA: &str = "TeleDisk server (no window)

Usage: teledisk-server [--data <folder>] [--rclone <path>] <command>

Commands:
  login [--phone]      Sign in to Telegram (QR code in the terminal; --phone: phone number + code)
  run                  Connect, mount the drive folder and keep running (for systemd)
  status               Show the settings and whether a login is saved
  set <key> <value>    Change a setting:
                         mount <folder>        where the drive is mounted (empty folder; default ~/TeleDisk)
                         auto-mount on|off     mount when `run` starts (default on)
                         mode direct|cache     direct upload (default) or with a disk cache
                         cache-gb <n>          disk cache size for mode cache
                         tg-port 80|5222|auto  Telegram port, for networks where 443 is blocked (default auto = 443)
  sync                 Bring new files from the chats selected for Sync (set up in the desktop app), then exit
  logout               End this session on Telegram and forget it here

Data folder: --data, or $TELEDISK_DATA, or ~/.local/share/teledisk
rclone:      --rclone, or $TELEDISK_RCLONE, or `rclone` from the PATH";

struct Args {
    data: PathBuf,
    rclone: PathBuf,
    cmd: Vec<String>,
}

fn args() -> Result<Args> {
    let mut data = std::env::var_os("TELEDISK_DATA").map(PathBuf::from);
    let mut rclone = std::env::var_os("TELEDISK_RCLONE").map(PathBuf::from);
    let mut cmd = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--data" => data = Some(it.next().ok_or_else(|| anyhow!("--data needs a folder"))?.into()),
            "--rclone" => rclone = Some(it.next().ok_or_else(|| anyhow!("--rclone needs a path"))?.into()),
            "-h" | "--help" => cmd = vec!["help".into()],
            "-V" | "--version" => cmd = vec!["version".into()],
            _ => cmd.push(a),
        }
    }
    let data = data.unwrap_or_else(|| dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("teledisk"));
    let rclone = rclone.unwrap_or_else(|| {
        let nome = if cfg!(windows) { "rclone.exe" } else { "rclone" };
        std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join(nome)).find(|p| p.exists())).unwrap_or_else(|| PathBuf::from(nome))
    });
    Ok(Args { data, rclone, cmd })
}

/// Reads one line from the terminal (hidden for passwords).
async fn perguntar(texto: &str, oculto: bool) -> Result<String> {
    let texto = texto.to_string();
    tokio::task::spawn_blocking(move || -> Result<String> {
        if oculto {
            return Ok(rpassword::prompt_password(texto)?.trim().to_string());
        }
        print!("{texto}");
        std::io::stdout().flush()?;
        let mut s = String::new();
        if std::io::stdin().read_line(&mut s)? == 0 {
            bail!("no input (run this command in a terminal)");
        }
        Ok(s.trim().to_string())
    })
    .await?
}

fn status(e: &Engine) -> String {
    e.state()["status"].as_str().unwrap_or("").to_string()
}

fn mostrar_qr(url: &str) {
    use qrcode::render::unicode::Dense1x2;
    if let Ok(c) = qrcode::QrCode::new(url.as_bytes()) {
        // blocks are the light modules: looks right on a dark terminal (Tabby, most SSH clients)
        let s = c.render::<Dense1x2>().dark_color(Dense1x2::Light).light_color(Dense1x2::Dark).quiet_zone(true).build();
        println!("\n{s}\n");
        println!("Scan it with the Telegram app on your phone: Settings > Devices > Link Desktop Device.");
        println!("(If it does not scan, make the terminal window bigger, or use: teledisk-server login --phone)\n");
    }
}

async fn pedir_senha(e: &Arc<Engine>) -> Result<()> {
    loop {
        let dica = e.state()["dicaSenha"].as_str().unwrap_or("").to_string();
        if !dica.is_empty() {
            println!("Password hint: {dica}");
        }
        let pw = perguntar("Two-step verification password (hidden): ", true).await?;
        match e.senha(&pw).await {
            Ok(_) => return Ok(()),
            Err(x) => println!("{}", traduz(&x)),
        }
    }
}

async fn login(e: &Arc<Engine>, telefone: bool) -> Result<()> {
    if !e.state()["hasApi"].as_bool().unwrap_or(false) {
        println!("TeleDisk needs your own Telegram API key (free, about 2 minutes):");
        println!("  open https://my.telegram.org > API development tools > create an app, then copy its values here.\n");
        loop {
            let id = perguntar("App api_id: ", false).await?;
            let hash = perguntar("App api_hash (hidden): ", true).await?;
            match e.salvar_chave_api(&id, &hash) {
                Ok(()) => break,
                Err(x) => println!("{}", traduz(&x)),
            }
        }
    } else if tokio::time::timeout(Duration::from_secs(60), e.resume()).await.unwrap_or(false) {
        println!("Already signed in. To use another account, run `teledisk-server logout` first.");
        return Ok(());
    }
    if telefone {
        loop {
            let tel = perguntar("Phone number with country code (e.g. +1 555 000 0000): ", false).await?;
            match e.enviar_codigo(&tel).await {
                Ok(_) => break,
                Err(x) => println!("{}", traduz(&x)),
            }
        }
        println!("Telegram sent a code to your Telegram app (or by SMS).");
        loop {
            let cod = perguntar("Code: ", false).await?;
            match e.entrar(&cod).await {
                Ok(r) => {
                    if r["needPassword"].as_bool() == Some(true) {
                        pedir_senha(e).await?;
                    }
                    break;
                }
                Err(x) => println!("{}", traduz(&x)),
            }
        }
    } else {
        let e2 = Arc::clone(e);
        let qr = tokio::spawn(async move { e2.qr_iniciar().await });
        let mut ultimo = String::new();
        loop {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let s = e.state();
            match s["status"].as_str().unwrap_or("") {
                "aguardando-senha" => {
                    pedir_senha(e).await?;
                    break;
                }
                "conectado" | "montado" => break,
                _ => {}
            }
            if let Some(url) = s["qr"]["url"].as_str() {
                if url != ultimo {
                    ultimo = url.to_string();
                    mostrar_qr(url);
                }
            }
            if qr.is_finished() && !["aguardando-senha", "conectado", "montado"].contains(&status(e).as_str()) {
                return match qr.await? {
                    Err(x) => Err(anyhow!(traduz(&x))),
                    Ok(()) => Err(anyhow!("The QR login stopped. Try again, or use --phone.")),
                };
            }
        }
    }
    // wait until the channel and the index are ready
    for _ in 0..200 {
        if ["conectado", "montado"].contains(&status(e).as_str()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let s = e.state();
    println!(
        "\nSigned in as {}. Channel: {}.",
        s["user"]["name"].as_str().filter(|n| !n.is_empty()).or(s["user"]["phone"].as_str()).unwrap_or("?"),
        s["channel"]["title"].as_str().unwrap_or("?")
    );
    println!("Now start the drive: teledisk-server run   (or: sudo systemctl enable --now teledisk@$USER)");
    Ok(())
}

async fn esperar_sinal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

async fn run(e: &Arc<Engine>) -> Result<()> {
    if !e.state()["hasApi"].as_bool().unwrap_or(false) {
        bail!("Not signed in. Run: teledisk-server login");
    }
    // resume() keeps retrying while there is no network; stop cleanly on a signal meanwhile
    let ok = tokio::select! {
        ok = e.resume() => ok,
        _ = esperar_sinal() => return Ok(()),
    };
    if !ok {
        bail!("Not signed in (the saved login is missing or was ended on Telegram). Run: teledisk-server login");
    }
    esperar_sinal().await;
    e.log("Stopping: unmounting and saving the index...".into());
    let _ = tokio::time::timeout(Duration::from_secs(60), e.shutdown()).await;
    Ok(())
}

fn mostrar_status(e: &Engine) {
    let s = e.state();
    let c = e.config.lock().unwrap().clone();
    let si = |b: bool| if b { "yes" } else { "no" };
    println!("Data folder:   {}", e.data_dir().display());
    println!("API key:       {}", if s["hasApi"].as_bool() == Some(true) { format!("saved (api_id {})", c.api_id.clone().unwrap_or_default()) } else { "missing (run login)".into() });
    println!("Session:       {}", si(e.data_dir().join("session.dat").exists()));
    println!("Channel:       {}", c.channel.as_ref().map(|c| c.title.clone()).unwrap_or_else(|| "-".into()));
    println!("Mount folder:  {}", s["pastaMontagem"].as_str().unwrap_or(""));
    println!("Auto-mount:    {}", si(c.auto_mount != Some(false)));
    println!("Upload mode:   {}", if c.modo_envio.as_deref() == Some("cache") { format!("with disk cache ({} GB)", c.cache_size_gb.unwrap_or(10)) } else { "direct (no disk cache)".into() });
    println!("Telegram port: {}", c.tg_porta.map(|p| p.to_string()).unwrap_or_else(|| "443 (auto)".into()));
    println!("rclone:        {}", if s["rclone"].as_bool() == Some(true) { "found" } else { "NOT FOUND (install rclone)" });
    if cfg!(target_os = "linux") {
        println!("FUSE:          {}", if s["fuse"].as_bool() == Some(true) { "ok" } else { "NOT FOUND (install fuse3)" });
    }
    let st = s["stats"].clone();
    println!("Index:         {} files, {} folders", st["files"], st["dirs"]);
}

fn set(e: &Engine, chave: &str, valor: &str) -> Result<()> {
    {
        let mut c = e.config.lock().unwrap();
        match chave {
            "mount" => c.pasta_montagem = if valor.is_empty() { None } else { Some(valor.to_string()) },
            "auto-mount" => c.auto_mount = Some(matches!(valor, "on" | "yes" | "true" | "1")),
            "mode" => {
                c.modo_envio = Some(match valor {
                    "cache" => "cache",
                    "direct" => "direto",
                    _ => bail!("mode is direct or cache"),
                }
                .into())
            }
            "cache-gb" => c.cache_size_gb = Some(valor.parse().map_err(|_| anyhow!("cache-gb needs a number"))?),
            "tg-port" => {
                c.tg_porta = match valor {
                    "auto" | "443" | "" => None,
                    v => Some(v.parse().map_err(|_| anyhow!("tg-port is 80, 5222 or auto"))?),
                }
            }
            _ => bail!("Unknown setting {chave:?}. See: teledisk-server help"),
        }
    }
    e.save_config();
    println!("Saved. Restart the service for it to take effect (sudo systemctl restart teledisk@$USER).");
    Ok(())
}

async fn sync(e: &Arc<Engine>) -> Result<()> {
    if !tokio::time::timeout(Duration::from_secs(120), e.resume()).await.unwrap_or(false) {
        bail!("Not signed in. Run: teledisk-server login");
    }
    e.sincronizar();
    tokio::time::sleep(Duration::from_secs(1)).await;
    while e.state()["sync"]["rodando"].as_bool() == Some(true) {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(120), e.backup()).await;
    e.shutdown().await;
    Ok(())
}

#[tokio::main]
async fn main() {
    if let Err(x) = principal().await {
        eprintln!("Error: {x}");
        std::process::exit(1);
    }
}

async fn principal() -> Result<()> {
    let a = args()?;
    let cmd: Vec<&str> = a.cmd.iter().map(|s| s.as_str()).collect();
    match cmd.first().copied() {
        None | Some("help") => {
            println!("{AJUDA}");
            return Ok(());
        }
        Some("version") => {
            println!("teledisk-server {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        _ => {}
    }
    std::fs::create_dir_all(&a.data)?;
    // servers rarely have a desktop keychain, and `login` (SSH session) and `run` (systemd) would see
    // different ones: the local secrets are sealed with a key file readable only by this user instead
    std::env::set_var("TELEDISK_SEM_CHAVEIRO", "1");
    let e = Engine::new(a.data.clone(), a.rclone.clone(), env!("CARGO_PKG_VERSION"))?;
    // the log: to the terminal / journal, and to app.log in the data folder
    let arq = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(a.data.join("app.log"))?);
    let _ = writeln!(arq.lock().unwrap(), "--- Starting teledisk-server v{} ({}) data={}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, a.data.display());
    let mostrar = cmd.first() == Some(&"run") || cmd.first() == Some(&"sync");
    *e.log_externo.lock().unwrap() = Some(Box::new(move |l: &str| {
        let _ = writeln!(arq.lock().unwrap(), "{l}");
        if mostrar {
            println!("{l}");
        }
    }));
    match cmd.as_slice() {
        ["login"] | ["login", "--qr"] => com_montagem_desligada(&e, false).await,
        ["login", "--phone"] => com_montagem_desligada(&e, true).await,
        ["run"] => run(&e).await,
        ["status"] => {
            mostrar_status(&e);
            Ok(())
        }
        ["set", chave, valor] => set(&e, chave, valor),
        ["set", "mount"] => set(&e, "mount", ""),
        ["sync"] => sync(&e).await,
        ["logout"] => {
            if !tokio::time::timeout(Duration::from_secs(60), e.resume()).await.unwrap_or(false) {
                bail!("Not signed in.");
            }
            e.sair().await?;
            println!("Signed out. The files stay in your Telegram channel.");
            Ok(())
        }
        _ => bail!("Unknown command. See: teledisk-server help"),
    }
}

/// Signing in must not mount the drive (the service does that): mounting is switched off meanwhile.
async fn com_montagem_desligada(e: &Arc<Engine>, telefone: bool) -> Result<()> {
    let antes = e.config.lock().unwrap().auto_mount;
    e.config.lock().unwrap().auto_mount = Some(false);
    let r = login(e, telefone).await;
    e.config.lock().unwrap().auto_mount = antes;
    e.save_config();
    let _ = tokio::time::timeout(Duration::from_secs(60), e.shutdown()).await;
    r
}
