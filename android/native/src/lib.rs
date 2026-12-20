//! TeleDisk on Android: one engine per app process, driven from Kotlin through JNI
//! (class `app.teledisk.android.Nativo`). The app's screens sign in and show the state; the
//! documents provider talks to the engine's local WebDAV server (`servidor()` gives port and token),
//! exactly like rclone does on the desktop.
//!
//! Every call takes and returns JSON strings, so the Kotlin side needs no other bindings.

use anyhow::{anyhow, Result};
use jni::objects::{JClass, JString};
use jni::sys::jstring;
use jni::JNIEnv;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use teledisk_core::engine::{traduz, Engine};

static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static ENGINE: OnceLock<Arc<Engine>> = OnceLock::new();

fn rt() -> &'static tokio::runtime::Runtime {
    RT.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().thread_name("teledisk").build().expect("tokio runtime"))
}

fn engine() -> Result<&'static Arc<Engine>> {
    ENGINE.get().ok_or_else(|| anyhow!("TeleDisk is not started yet."))
}

/// Creates the engine (once per process) and signs in with the saved login in the background.
fn iniciar(dados: &str, versao: &str) -> Result<Value> {
    if ENGINE.get().is_none() {
        let e = rt().block_on(async { Engine::new(PathBuf::from(dados), PathBuf::from("rclone"), versao) })?;
        if ENGINE.set(Arc::clone(&e)).is_ok() {
            rt().spawn(async move {
                e.resume().await;
            });
        }
    }
    Ok(engine()?.state())
}

/// The login and account calls of the app's screens (same names as the desktop window's `window.api`).
fn chamar(nome: &str, args: &Value) -> Result<Value> {
    let e = Arc::clone(engine()?);
    let s = |i: usize| args.get(i).and_then(|v| v.as_str()).unwrap_or_default().to_string();
    rt().block_on(async move {
        match nome {
            "estado" => Ok(e.state()),
            "salvarChaveApi" => e.salvar_chave_api(&s(0), &s(1)).map(|_| Value::Bool(true)),
            "enviarCodigo" => e.enviar_codigo(&s(0)).await,
            "entrar" => e.entrar(&s(0)).await,
            "senha" => e.senha(&s(0)).await,
            "qrIniciar" => {
                let e2 = Arc::clone(&e);
                tokio::spawn(async move {
                    if let Err(x) = e2.qr_iniciar().await {
                        e2.log(format!("QR sign-in: {}", traduz(&x)));
                    }
                });
                Ok(Value::Bool(true))
            }
            "qrCancelar" => {
                e.qr_cancelar();
                Ok(Value::Null)
            }
            "pararReconexao" => {
                e.parar_reconexao();
                Ok(Value::Null)
            }
            "voltarLogin" => {
                e.voltar_login();
                Ok(Value::Null)
            }
            "cifraDesbloquear" => e.cifra_desbloquear(&s(0)),
            "sair" => e.sair().await.map(|_| Value::Null),
            "parar" => {
                e.shutdown().await;
                Ok(Value::Null)
            }
            _ => Err(anyhow!("unknown call {nome}")),
        }
    })
}

/// Port and token of the local WebDAV server, or null while not signed in.
fn servidor() -> Value {
    match ENGINE.get().and_then(|e| e.webdav_local()) {
        Some((port, token)) => json!({ "port": port, "token": token }),
        None => Value::Null,
    }
}

fn texto(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s).map(|x| x.into()).unwrap_or_default()
}

fn devolver(env: &mut JNIEnv, r: Result<Value>) -> jstring {
    let v = match r {
        Ok(v) => json!({ "ok": true, "valor": v }),
        Err(x) => json!({ "ok": false, "erro": traduz(&x) }),
    };
    env.new_string(v.to_string()).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_app_teledisk_android_Nativo_iniciar<'a>(mut env: JNIEnv<'a>, _: JClass<'a>, dados: JString<'a>, versao: JString<'a>) -> jstring {
    let (d, v) = (texto(&mut env, &dados), texto(&mut env, &versao));
    let r = iniciar(&d, &v);
    devolver(&mut env, r)
}

#[no_mangle]
pub extern "system" fn Java_app_teledisk_android_Nativo_chamar<'a>(mut env: JNIEnv<'a>, _: JClass<'a>, nome: JString<'a>, args: JString<'a>) -> jstring {
    let (n, a) = (texto(&mut env, &nome), texto(&mut env, &args));
    let a: Value = serde_json::from_str(&a).unwrap_or(Value::Array(vec![]));
    let r = chamar(&n, &a);
    devolver(&mut env, r)
}

#[no_mangle]
pub extern "system" fn Java_app_teledisk_android_Nativo_servidor<'a>(env: JNIEnv<'a>, _: JClass<'a>) -> jstring {
    let v = servidor().to_string();
    env.new_string(v).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}
