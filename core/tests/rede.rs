//! Talks to Telegram's real servers with a fake API key (no account involved).
//! Run with: cargo test --test rede -- --ignored
use std::sync::Arc;
use teledisk_core::engine::traduz;
use teledisk_core::sessao::Sessao;
use teledisk_core::tg::Tg;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs internet"]
async fn telegram_rejects_a_fake_api_key() {
    let tg = Tg::conectar(12345, "0123456789abcdef0123456789abcdef", Arc::new(Sessao::memoria()));
    let cancel = Arc::new(tokio::sync::Notify::new());
    let r = tokio::time::timeout(std::time::Duration::from_secs(60), tg.qr_login(|_, _| {}, cancel)).await.expect("Telegram answered in time");
    let e = r.expect_err("a fake key must be rejected");
    println!("raw: {e}\nshown: {}", traduz(&e));
    assert!(traduz(&e).contains("Telegram rejected this API key"), "{e}");
    // not logged in: the session check says so (false), it does not error
    assert!(!tg.sessao_valida().await.unwrap());
}
