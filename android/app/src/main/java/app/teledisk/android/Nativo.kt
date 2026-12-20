package app.teledisk.android

/** The Rust engine (android/native): every call takes and returns JSON text. */
object Nativo {
    init {
        System.loadLibrary("teledisk_android")
    }

    /** Starts the engine once per process; signs in with the saved login in the background. */
    @JvmStatic external fun iniciar(dados: String, versao: String): String

    /** Login and account calls ("estado", "salvarChaveApi", "enviarCodigo", "entrar", "senha", "sair", ...). */
    @JvmStatic external fun chamar(nome: String, args: String): String

    /** {"port", "token"} of the engine's local WebDAV server, or "null" while not signed in. */
    @JvmStatic external fun servidor(): String
}
