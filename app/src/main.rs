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
use teledisk_core::engine::{traduz, Engine};

const REPO_URL: &str = "https://github.com/Hashem6060/TeleDisk";

struct App {
    engine: Arc<Engine>,
    portable: bool,
    saindo: Mutex<bool>,
    atual: Arc<Atualizador>,
    /// "Restart and update": open TeleDisk again after the update is installed
    reiniciar: AtomicBool,
}

/// The engine state plus the update state (in a development build there are no updates: null).
fn com_atualizacao(mut s: Value, atual: &Atualizador) -> Value {
    if !cfg!(debug_assertions) {
        s["atualizacao"] = atual.json();
    }
    s
}

fn arg_str(args: &[Value], i: usize) -> String {
    args.get(i).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

async fn despachar(app: &AppHandle, a: &App, nome: &str, args: &[Value]) -> anyhow::Result<Value> {
    let e = &a.engine;
    let nada = Ok(Value::Null);
    match nome {
        "estado" => Ok(com_atualizacao(e.state(), &a.atual)),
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
            a.engine.log(format!("Error: {m}"));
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
    let (e, app2, at) = (Arc::clone(&a.engine), app.clone(), Arc::clone(&a.atual));
    let reiniciar = a.reiniciar.load(Ordering::SeqCst);
    tauri::async_runtime::spawn(async move {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(60), e.shutdown()).await;
        // a downloaded update installs now (after this process exits)
        at.aplicar(reiniciar);
        app2.exit(0);
    });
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
            let engine = Engine::new(data.clone(), achar_rclone(&h), env!("CARGO_PKG_VERSION"))?;
            // log file (also what the Log screen shows)
            let arq = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(data.join("app.log"))?);
            let _ = writeln!(arq.lock().unwrap(), "--- Starting v{} ({}) data={}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, data.display());
            *engine.log_externo.lock().unwrap() = Some(Box::new(move |l: &str| {
                let _ = writeln!(arq.lock().unwrap(), "{l}");
            }));
            // automatic updates (state changes go to the window with the engine state)
            let (e1, e2) = (Arc::clone(&engine), Arc::clone(&engine));
            let atual = Atualizador::new(env!("CARGO_PKG_VERSION"), portable, &data, move |l| e1.log(l), move || e2.emit());
            // state to the window; the log only goes when it changed (it is the biggest part)
            let ultimo_log = Mutex::new(u64::MAX);
            let h2 = h.clone();
            let at2 = Arc::clone(&atual);
            engine.ao_mudar_estado(move |s| {
                let mut s = com_atualizacao(s, &at2);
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
            if !cfg!(debug_assertions) {
                atual.iniciar();
            }
            app.manage(App { engine: Arc::clone(&engine), portable, saindo: Mutex::new(false), atual, reiniciar: AtomicBool::new(false) });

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
            tauri::async_runtime::spawn(async move {
                engine.resume().await;
            });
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
