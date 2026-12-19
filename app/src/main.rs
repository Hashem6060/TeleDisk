//! TeleDisk desktop app (Tauri): window + tray around `teledisk-core`.
//! The window is the same HTML/CSS/JS as the Electron version; `ui/api.js` maps its `window.api`
//! onto one command, `chamar` (call), handled here.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod atualizador;

use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_opener::OpenerExt as _;
use atualizador::Atualizador;
use teledisk_core::contas;
use teledisk_core::engine::{traduz, Engine};

const REPO_URL: &str = "https://github.com/Hashem6060/TeleDisk";

/// One Telegram account with its own drive.
struct Conta {
    id: String,
    engine: Arc<Engine>,
}

struct App {
    /// Data folder of the main account; the others are in `accounts/` inside it.
    base: PathBuf,
    rclone: PathBuf,
    contas: Mutex<Vec<Conta>>,
    /// The account the window shows.
    ativa: Mutex<String>,
    portable: bool,
    saindo: Mutex<bool>,
    atual: Arc<Atualizador>,
    /// "Restart and update": open TeleDisk again after the update is installed
    reiniciar: AtomicBool,
}

impl App {
    /// The engine of the account the window shows.
    fn engine(&self) -> Arc<Engine> {
        let id = self.ativa.lock().unwrap().clone();
        let c = self.contas.lock().unwrap();
        Arc::clone(&c.iter().find(|c| c.id == id).unwrap_or(&c[0]).engine)
    }

    fn engines(&self) -> Vec<Arc<Engine>> {
        self.contas.lock().unwrap().iter().map(|c| Arc::clone(&c.engine)).collect()
    }

    /// Every account with who is signed in and where its drive is (for the account picker).
    fn lista(&self) -> Value {
        let ativa = self.ativa.lock().unwrap().clone();
        let contas: Vec<(String, Arc<Engine>)> = self.contas.lock().unwrap().iter().map(|c| (c.id.clone(), Arc::clone(&c.engine))).collect();
        let mut v: Vec<Value> = contas
            .iter()
            .map(|(id, e)| {
                let mut r = e.resumo();
                r["id"] = json!(id);
                r["ativa"] = json!(*id == ativa);
                r
            })
            .collect();
        // the same Telegram account twice: both drives would show the same files
        let uids: Vec<Option<String>> = v.iter().map(|r| r["uid"].as_str().map(String::from)).collect();
        for (i, r) in v.iter_mut().enumerate() {
            let rep = uids[i].as_ref().is_some_and(|u| uids.iter().enumerate().any(|(j, o)| j != i && o.as_ref() == Some(u)));
            r["repetida"] = json!(rep);
        }
        Value::Array(v)
    }
}

/// The engine state plus the update state (in a development build there are no updates: null)
/// and the account list.
fn com_extras(mut s: Value, a: &App) -> Value {
    if !cfg!(debug_assertions) {
        s["atualizacao"] = a.atual.json();
    }
    s["conta"] = json!(a.ativa.lock().unwrap().clone());
    s["contas"] = a.lista();
    s
}

fn arg_str(args: &[Value], i: usize) -> String {
    args.get(i).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

async fn despachar(app: &AppHandle, a: &App, nome: &str, args: &[Value]) -> anyhow::Result<Value> {
    let e = &a.engine();
    let nada = Ok(Value::Null);
    match nome {
        "estado" => Ok(com_extras(e.state(), a)),
        "contas" => Ok(a.lista()),
        "contaTrocar" => {
            let id = arg_str(args, 0);
            if !a.contas.lock().unwrap().iter().any(|c| c.id == id) {
                anyhow::bail!("That account does not exist anymore.");
            }
            *a.ativa.lock().unwrap() = id.clone();
            contas::gravar_ativa(&a.base, &id);
            Ok(com_extras(a.engine().state(), a))
        }
        "contaAdicionar" => {
            let id = contas::novo_id(&a.base);
            let nova = abrir_conta(app, &a.base, &id, &a.rclone)?;
            let outras = a.engines();
            if let Err(x) = contas::preparar(&nova, &id, &outras, Some(e)).await {
                nova.log(format!("Could not copy the settings to the new account: {}", traduz(&x)));
            }
            a.contas.lock().unwrap().push(Conta { id: id.clone(), engine: Arc::clone(&nova) });
            *a.ativa.lock().unwrap() = id.clone();
            contas::gravar_ativa(&a.base, &id);
            nova.log("New account added: sign in with another Telegram account.".into());
            let n2 = Arc::clone(&nova);
            tauri::async_runtime::spawn(async move {
                n2.resume().await;
            });
            Ok(com_extras(nova.state(), a))
        }
        "contaRemover" => {
            let id = arg_str(args, 0);
            if !contas::id_valido(&id) {
                anyhow::bail!("The first account cannot be removed. Use Sign out in Settings instead.");
            }
            let alvo = {
                let mut c = a.contas.lock().unwrap();
                let i = c.iter().position(|c| c.id == id).ok_or_else(|| anyhow::anyhow!("That account does not exist anymore."))?;
                c.remove(i).engine
            };
            if a.ativa.lock().unwrap().as_str() == id {
                *a.ativa.lock().unwrap() = contas::PRINCIPAL.into();
            }
            // ends the session on Telegram, unmounts and saves the index; the files stay in the channel
            if let Err(x) = alvo.sair().await {
                alvo.log(format!("Sign out: {}", traduz(&x)));
            }
            alvo.log_externo.lock().unwrap().take(); // closes app.log so the folder can be deleted
            contas::apagar(&a.base, &id)?;
            Ok(com_extras(a.engine().state(), a))
        }
        "enviarCodigo" => e.enviar_codigo(&arg_str(args, 0)).await,
        "entrar" => e.entrar(&arg_str(args, 0)).await,
        "senha" => e.senha(&arg_str(args, 0)).await,
        "qrIniciar" => {
            let (e2, app2) = (Arc::clone(e), app.clone());
            tauri::async_runtime::spawn(async move {
                if let Err(x) = e2.qr_iniciar().await {
                    let _ = app2.emit("erro", traduz(&x));
                }
            });
            Ok(Value::Bool(true))
        }
        "qrCancelar" => {
            e.qr_cancelar();
            nada
        }
        "pararReconexao" => {
            e.parar_reconexao();
            nada
        }
        "voltarLogin" => {
            e.voltar_login();
            nada
        }
        "salvarChaveApi" => e.salvar_chave_api(&arg_str(args, 0), &arg_str(args, 1)).map(|_| Value::Bool(true)),
        "montar" => {
            let alvo = arg_str(args, 0);
            e.montar(if alvo.is_empty() { None } else { Some(alvo) }).await
        }
        "mudarUnidade" => {
            let o = args.first().cloned().unwrap_or(Value::Null);
            let campo = |k: &str| o.get(k).and_then(|v| v.as_str()).map(String::from);
            e.mudar_unidade(campo("letter"), campo("nome")).await
        }
        "desmontar" => {
            e.desmontar().await;
            nada
        }
        "letras" => Ok(json!(e.letras().await)),
        "abrirUnidade" => {
            if let Some(p) = e.mounter.caminho() {
                app.opener().open_path(p, None::<&str>)?;
            }
            nada
        }
        "instalarWinfsp" => {
            let msi = app.path().resource_dir()?.join("vendor").join("winfsp.msi");
            if cfg!(windows) && msi.exists() {
                let ok = tokio::process::Command::new("msiexec").args(["/i"]).arg(&msi).args(["/passive", "/norestart"]).status().await?.success();
                if !ok {
                    anyhow::bail!("WinFsp was not installed. Try again and click \"Yes\" when Windows asks for permission.");
                }
                // it was in limited mode: remount in full mode
                if e.mounter.modo() == Some(teledisk_core::mount::Modo::NetUse) {
                    let l = e.mounter.alvo();
                    e.desmontar().await;
                    e.montar(l).await?;
                }
            } else {
                app.opener().open_url("https://winfsp.dev/rel/", None::<&str>)?;
            }
            Ok(Value::Bool(true))
        }
        "backup" => e.backup().await.map(|_| Value::Bool(true)),
        "buscarMudancas" => e.buscar_mudancas().await.map(Value::Bool),
        "conversas" => e.conversas().await,
        "salvarSync" => Ok(e.salvar_sync(args.first().unwrap_or(&Value::Null))),
        "sincronizar" => Ok(Value::Bool(e.sincronizar())),
        "reativarPasta" => e.reativar_pasta(&arg_str(args, 0)),
        "sair" => e.sair().await.map(|_| Value::Null),
        "abrirLink" => {
            app.opener().open_url(REPO_URL, None::<&str>)?;
            nada
        }
        "abrirDados" => {
            app.opener().open_path(e.data_dir().to_string_lossy(), None::<&str>)?;
            nada
        }
        "abrirTelegramApi" => {
            app.opener().open_url("https://my.telegram.org/apps", None::<&str>)?;
            nada
        }
        "atualizacaoVerificar" => {
            let at = Arc::clone(&a.atual);
            tauri::async_runtime::spawn(async move { at.verificar().await });
            nada
        }
        "atualizacaoInstalar" => {
            if !a.atual.tem_pronta() {
                anyhow::bail!("There is no downloaded update to install.");
            }
            a.reiniciar.store(true, Ordering::SeqCst);
            sair_app(app);
            nada
        }
        "limparPrevias" => nada,
        "atualizacaoAbrir" => {
            app.opener().open_url(format!("{REPO_URL}/releases/latest"), None::<&str>)?;
            nada
        }
        "opcoes" => {
            let c = e.config.lock().unwrap().clone();
            Ok(json!({
                "autoMount": c.auto_mount != Some(false),
                "autoStart": app.autolaunch().is_enabled().unwrap_or(false),
                "cacheSizeGB": c.cache_size_gb.unwrap_or(10),
                "miniaturas": false,
                "modoEnvio": if c.modo_envio.as_deref() == Some("cache") { "cache" } else { "direto" },
                "cachePreviasMB": 0,
                "pastaCache": e.state()["pastaCache"],
                "pastaCachePadrao": c.pasta_cache.is_none(),
                "portable": a.portable,
            }))
        }
        "salvarOpcoes" => {
            let o = args.first().cloned().unwrap_or(Value::Null);
            if let Some(v) = o.get("autoStart").and_then(|v| v.as_bool()) {
                let al = app.autolaunch();
                let _ = if v { al.enable() } else { al.disable() };
            }
            if e.salvar_opcoes(&o) {
                if e.enviando() {
                    return Ok(json!({ "remontar": "depois" }));
                }
                let alvo = e.mounter.alvo();
                e.desmontar().await;
                e.montar(alvo).await?;
                return Ok(json!({ "remontar": "feito" }));
            }
            Ok(Value::Bool(true))
        }
        "escolherPastaCache" => anyhow::bail!("Choosing another cache folder is not in this version yet."),
        "cifraLigar" => e.cifra_ligar(&arg_str(args, 0)).await,
        "cifraDesligar" => Ok(e.cifra_desligar()),
        "cifraDesbloquear" => e.cifra_desbloquear(&arg_str(args, 0)),
        "cifraTrocar" => e.cifra_trocar(&arg_str(args, 0), &arg_str(args, 1)),
        _ => anyhow::bail!("unknown call: {nome}"),
    }
}

#[tauri::command]
async fn chamar(app: AppHandle, a: State<'_, App>, nome: String, args: Vec<Value>) -> Result<Value, ()> {
    Ok(match despachar(&app, &a, &nome, &args).await {
        Ok(v) => json!({ "ok": true, "data": v }),
        Err(x) => {
            let m = traduz(&x);
            a.engine().log(format!("Error: {m}"));
            json!({ "ok": false, "error": m })
        }
    })
}

/// Shows the window, creating it if needed. Closing it destroys the web view (the app stays in the
/// tray using only the engine's memory); opening it again builds a fresh one.
fn mostrar_janela(app: &AppHandle) {
    let w = match app.get_webview_window("main") {
        Some(w) => w,
        None => {
            let Some(cfg) = app.config().app.windows.iter().find(|w| w.label == "main") else { return };
            match tauri::WebviewWindowBuilder::from_config(app, cfg).and_then(|b| b.build()) {
                Ok(w) => w,
                Err(_) => return,
            }
        }
    };
    let _ = w.show();
    let _ = w.unminimize();
    let _ = w.set_focus();
}

/// Unmounts, saves the index to Telegram and quits.
fn sair_app(app: &AppHandle) {
    let a = app.state::<App>();
    {
        let mut s = a.saindo.lock().unwrap();
        if *s {
            return;
        }
        *s = true;
    }
    let (engines, app2, at) = (a.engines(), app.clone(), Arc::clone(&a.atual));
    let reiniciar = a.reiniciar.load(Ordering::SeqCst);
    tauri::async_runtime::spawn(async move {
        // every account at the same time: each unmounts its drive and saves its index
        let todas = futures_util::future::join_all(engines.iter().map(|e| e.shutdown()));
        let _ = tokio::time::timeout(std::time::Duration::from_secs(60), todas).await;
        // a downloaded update installs now (after this process exits)
        at.aplicar(reiniciar);
        app2.exit(0);
    });
}

/// Opens one account: its engine, its log file, and its state going to the window (only the
/// account the window shows sends its whole state; the others only refresh the account list).
fn abrir_conta(h: &AppHandle, base: &std::path::Path, id: &str, rclone: &std::path::Path) -> anyhow::Result<Arc<Engine>> {
    let data = contas::pasta(base, id);
    std::fs::create_dir_all(&data)?;
    let engine = Engine::new(data.clone(), rclone.to_path_buf(), env!("CARGO_PKG_VERSION"))?;
    // log file (also what the Log screen shows)
    let arq = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(data.join("app.log"))?);
    let _ = writeln!(arq.lock().unwrap(), "--- Starting v{} ({}) data={}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, data.display());
    *engine.log_externo.lock().unwrap() = Some(Box::new(move |l: &str| {
        let _ = writeln!(arq.lock().unwrap(), "{l}");
    }));
    // the log only goes when it changed (it is the biggest part)
    let ultimo_log = Mutex::new(u64::MAX);
    let (h2, id) = (h.clone(), id.to_string());
    engine.ao_mudar_estado(move |s| {
        let Some(a) = h2.try_state::<App>() else { return };
        if *a.ativa.lock().unwrap() != id {
            let _ = h2.emit("contas", a.lista());
            return;
        }
        let mut s = com_extras(s, &a);
        let v = s["logVer"].as_u64().unwrap_or(0);
        let mut u = ultimo_log.lock().unwrap();
        if *u == v {
            if let Some(o) = s.as_object_mut() {
                o.remove("log");
            }
        }
        *u = v;
        let _ = h2.emit("estado", s);
    });
    Ok(engine)
}

/// Where rclone is: bundled next to the app, or installed on the system (PATH).
fn achar_rclone(app: &AppHandle) -> PathBuf {
    let nome = if cfg!(windows) { "rclone.exe" } else { "rclone" };
    let mut cands = vec![];
    if let Ok(r) = app.path().resource_dir() {
        cands.push(r.join("vendor").join(nome));
    }
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
        cands.push(d.join(nome));
        cands.push(d.join("vendor").join(nome));
    }
    if let Some(p) = std::env::var_os("PATH") {
        cands.extend(std::env::split_paths(&p).map(|d| d.join(nome)));
    }
    cands.into_iter().find(|p| p.exists()).unwrap_or_else(|| PathBuf::from(nome))
}

fn main() {
    // one runtime for Tauri and the engine
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    tauri::async_runtime::set(rt.handle().clone());
    let _guard = rt.enter();
    let oculto = std::env::args().any(|a| a == "--hidden");

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| mostrar_janela(app)))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--hidden"])))
        .invoke_handler(tauri::generate_handler![chamar])
        .setup(move |app| {
            let h = app.handle().clone();
            // portable: a "portable" file next to the program keeps the data beside it
            let exe_dir = std::env::current_exe()?.parent().map(|d| d.to_path_buf()).unwrap_or_default();
            let portable = exe_dir.join("portable").exists();
            let data = if portable { exe_dir.join("TeleDisk-data") } else { h.path().app_data_dir()? };
            std::fs::create_dir_all(&data)?;
            let rclone = achar_rclone(&h);
            let mut lista = vec![];
            for id in contas::lista(&data) {
                match abrir_conta(&h, &data, &id, &rclone) {
                    Ok(engine) => lista.push(Conta { id, engine }),
                    Err(x) if id == contas::PRINCIPAL => return Err(x.into()),
                    Err(_) => {} // a damaged extra account must not stop the others
                }
            }
            let principal = Arc::clone(&lista[0].engine);
            // automatic updates (state changes go to the window with the engine state)
            let h1 = h.clone();
            let atual = Atualizador::new(
                env!("CARGO_PKG_VERSION"),
                portable,
                &data,
                move |l| principal.log(l),
                move || {
                    if let Some(a) = h1.try_state::<App>() {
                        a.engine().emit();
                    }
                },
            );
            if !cfg!(debug_assertions) {
                atual.iniciar();
            }
            let ativa = contas::ativa(&data);
            let engines: Vec<Arc<Engine>> = lista.iter().map(|c| Arc::clone(&c.engine)).collect();
            app.manage(App {
                base: data,
                rclone,
                contas: Mutex::new(lista),
                ativa: Mutex::new(ativa),
                portable,
                saindo: Mutex::new(false),
                atual,
                reiniciar: AtomicBool::new(false),
            });

            let abrir = MenuItem::with_id(app, "abrir", "Open TeleDisk", true, None::<&str>)?;
            let sair = MenuItem::with_id(app, "sair", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&abrir, &sair])?;
            let icone = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?;
            TrayIconBuilder::with_id("tray")
                .icon(icone)
                .tooltip("TeleDisk")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, ev| match ev.id().as_ref() {
                    "abrir" => mostrar_janela(app),
                    "sair" => sair_app(app),
                    _ => {}
                })
                .on_tray_icon_event(|t, ev| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                        mostrar_janela(t.app_handle());
                    }
                })
                .build(app)?;

            if !oculto {
                mostrar_janela(&h);
            }
            // every account signs in and mounts its drive
            for e in engines {
                tauri::async_runtime::spawn(async move {
                    e.resume().await;
                });
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building TeleDisk")
        .run(|app, ev| {
            if let tauri::RunEvent::ExitRequested { api, code, .. } = ev {
                // the last window closing does not quit (the drive keeps working from the tray);
                // quitting from the tray finishes the shutdown first
                if code.is_none() && !*app.state::<App>().saindo.lock().unwrap() {
                    api.prevent_exit();
                }
            }
        });
}
