package app.teledisk.android

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.net.ConnectivityManager
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.widget.Toast
import org.json.JSONObject
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/**
 * Automatic updates from the GitHub Releases page, like the desktop app's `atualizador.rs`:
 * checks shortly after start and then every 6 hours, downloads `TeleDisk-Android.apk` (on Wi-Fi
 * or another unmetered network; on mobile data only when asked), checks its size and SHA-256,
 * and installs it with the system's PackageInstaller. Android only accepts the new APK if it is
 * signed with the same key as the installed one.
 */
object Atualizador {
    private const val API = "https://api.github.com/repos/Hashem6060/TeleDisk/releases/latest"
    private const val PAGINA = "https://github.com/Hashem6060/TeleDisk/releases/latest"
    private const val ARQUIVO = "TeleDisk-Android.apk"
    private const val CANAL = "atualizacao"
    private const val NOTIFICACAO = 2

    /** parado | verificando | atual | baixando | pronto | disponivel | erro (same as the desktop). */
    @Volatile private var estado = "parado"
    @Volatile private var nova: String? = null
    @Volatile private var progresso = 0
    @Volatile private var erro: String? = null
    @Volatile private var url = PAGINA
    @Volatile private var apk: File? = null

    private val fila = Executors.newSingleThreadScheduledExecutor()
    private lateinit var app: Context
    private val versao get() = BuildConfig.VERSION_NAME

    fun iniciar(ctx: Context) {
        app = ctx.applicationContext
        // a downloaded update was installed (or is outdated): start clean
        pasta().deleteRecursively()
        fila.scheduleWithFixedDelay({ verificar(false) }, 30, 6 * 60 * 60, TimeUnit.SECONDS)
    }

    /** What the window shows (`state.atualizacao`). */
    fun json(): JSONObject = JSONObject()
        .put("estado", estado).put("nova", nova ?: JSONObject.NULL).put("progresso", progresso)
        .put("erro", erro ?: JSONObject.NULL).put("url", url).put("atual", versao).put("portatil", false)

    /** "Check for updates" (and the automatic checks); [baixar]: download even on mobile data. */
    fun verificarAgora(baixar: Boolean) {
        fila.execute { verificar(baixar) }
    }

    private fun verificar(baixar: Boolean) {
        if (estado == "baixando" || estado == "pronto") return
        estado = "verificando"
        erro = null
        try {
            val r = JSONObject(ler(API))
            val tag = r.getString("tag_name")
            url = r.optString("html_url", PAGINA)
            if (comparar(tag, versao) <= 0) {
                estado = "atual"
                nova = null
                return
            }
            nova = tag.trimStart('v', 'V')
            val assets = r.optJSONArray("assets")
            val asset = (0 until (assets?.length() ?: 0)).map { assets!!.getJSONObject(it) }.firstOrNull { it.optString("name") == ARQUIVO }
            if (asset == null) {
                estado = "disponivel"
                return
            }
            if (!baixar && medida()) {
                // mobile data: the Download button starts it
                estado = "disponivel"
                return
            }
            apk = baixar(asset)
            estado = "pronto"
            progresso = 100
            avisar()
        } catch (e: Exception) {
            erro = e.message ?: e.javaClass.simpleName
            estado = "erro"
        }
    }

    private fun medida(): Boolean =
        app.getSystemService(ConnectivityManager::class.java)?.isActiveNetworkMetered ?: true

    private fun conectar(endereco: String): HttpURLConnection =
        (URL(endereco).openConnection() as HttpURLConnection).apply {
            connectTimeout = 20_000
            readTimeout = 60_000
            setRequestProperty("User-Agent", "TeleDisk-Android-updater/$versao")
            setRequestProperty("Accept", "application/vnd.github+json")
        }

    private fun ler(endereco: String): String {
        val c = conectar(endereco)
        try {
            if (c.responseCode !in 200..299) throw Exception("GitHub answered ${c.responseCode}")
            return c.inputStream.bufferedReader().use { it.readText() }
        } finally {
            c.disconnect()
        }
    }

    private fun pasta() = File(app.cacheDir, "update")

    private fun baixar(asset: JSONObject): File {
        val tamanho = asset.optLong("size", 0)
        val digest = asset.optString("digest").removePrefix("sha256:").lowercase().takeIf { it.length == 64 }
        val dir = pasta()
        dir.deleteRecursively()
        dir.mkdirs()
        val parcial = File(dir, "$ARQUIVO.part")
        estado = "baixando"
        progresso = 0
        val h = MessageDigest.getInstance("SHA-256")
        var feito = 0L
        val c = conectar(asset.getString("browser_download_url"))
        c.setRequestProperty("Accept", "application/octet-stream")
        try {
            if (c.responseCode !in 200..299) throw Exception("the download failed (${c.responseCode})")
            c.inputStream.use { ent ->
                parcial.outputStream().use { sai ->
                    val buf = ByteArray(64 * 1024)
                    while (true) {
                        val n = ent.read(buf)
                        if (n < 0) break
                        h.update(buf, 0, n)
                        sai.write(buf, 0, n)
                        feito += n
                        if (tamanho > 0) progresso = (feito * 100 / tamanho).toInt().coerceAtMost(99)
                    }
                }
            }
        } finally {
            c.disconnect()
        }
        if (tamanho > 0 && feito != tamanho) throw Exception("the download is incomplete ($feito of $tamanho bytes)")
        val hex = h.digest().joinToString("") { "%02x".format(it) }
        if (digest != null && digest != hex) throw Exception("the downloaded file is damaged (checksum mismatch)")
        val final = File(dir, ARQUIVO)
        if (!parcial.renameTo(final)) throw Exception("could not save the update")
        return final
    }

    /** A notification, so the update is seen even with the app closed. */
    private fun avisar() {
        val nm = app.getSystemService(NotificationManager::class.java) ?: return
        nm.createNotificationChannel(NotificationChannel(CANAL, "Updates", NotificationManager.IMPORTANCE_DEFAULT).apply {
            description = "A new version of TeleDisk is ready to install"
        })
        val abrir = PendingIntent.getActivity(app, 1, Intent(app, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val n = Notification.Builder(app, CANAL)
            .setSmallIcon(android.R.drawable.stat_sys_download_done)
            .setContentTitle("TeleDisk ${nova ?: ""} is ready")
            .setContentText("Tap to open TeleDisk and install the update")
            .setContentIntent(abrir)
            .setAutoCancel(true)
            .build()
        runCatching { nm.notify(NOTIFICACAO, n) }
    }

    /**
     * "Install update" (blocking: call it off the main thread): hands the downloaded APK to Android's installer. The first time, Android
     * asks to allow TeleDisk to install apps; after that it asks to confirm each update (or, on
     * Android 12 and later, may update without asking).
     */
    fun instalar(ctx: Context) {
        val arq = apk
        if (estado != "pronto" || arq == null || !arq.exists()) throw Exception("There is no downloaded update to install.")
        if (!ctx.packageManager.canRequestPackageInstalls()) {
            ctx.startActivity(
                Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${ctx.packageName}"))
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            )
            Handler(Looper.getMainLooper()).post {
                Toast.makeText(ctx, "Allow TeleDisk to install updates, then tap Install update again.", Toast.LENGTH_LONG).show()
            }
            return
        }
        val pi = ctx.packageManager.packageInstaller
        val p = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL).apply {
            setAppPackageName(ctx.packageName)
            setSize(arq.length())
            if (Build.VERSION.SDK_INT >= 31) setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED)
        }
        val id = pi.createSession(p)
        try {
            pi.openSession(id).use { s ->
                s.openWrite(ARQUIVO, 0, arq.length()).use { sai ->
                    arq.inputStream().use { it.copyTo(sai) }
                    s.fsync(sai)
                }
                val retorno = PendingIntent.getBroadcast(
                    ctx, id, Intent(ctx, Instalacao::class.java).setPackage(ctx.packageName),
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE,
                )
                s.commit(retorno.intentSender)
            }
        } catch (e: Exception) {
            runCatching { pi.abandonSession(id) }
            throw e
        }
        app.getSystemService(NotificationManager::class.java)?.cancel(NOTIFICACAO)
    }

    internal fun falhou(msg: String) {
        erro = msg
        estado = "erro"
        apk?.delete()
        apk = null
    }

    /** Compares "1.2.3" versions (a leading "v" is ignored): > 0 if [a] is newer. */
    fun comparar(a: String, b: String): Int {
        fun p(s: String) = s.trimStart('v', 'V').split('.', '-', '+').take(3).map { it.toLongOrNull() ?: 0 } + listOf(0L, 0L, 0L)
        val x = p(a)
        val y = p(b)
        for (i in 0 until 3) if (x[i] != y[i]) return x[i].compareTo(y[i])
        return 0
    }
}

/** The installer's answer: shows its confirmation screen, or the error. */
class Instalacao : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        when (val st = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                @Suppress("DEPRECATION")
                val confirmar = if (Build.VERSION.SDK_INT >= 33) intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent::class.java)
                else intent.getParcelableExtra(Intent.EXTRA_INTENT)
                confirmar?.let { runCatching { ctx.startActivity(it.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) } }
            }
            PackageInstaller.STATUS_SUCCESS -> {}
            PackageInstaller.STATUS_FAILURE_ABORTED -> {} // the user said no: the update stays ready
            else -> {
                val msg = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE) ?: "error $st"
                Atualizador.falhou("the update could not be installed: $msg")
            }
        }
    }
}

/** After an update the process is restarted: if signed in, keep the drive available again. */
class Atualizado : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_MY_PACKAGE_REPLACED) return
        if (File(ctx.filesDir, "teledisk/session.dat").exists()) runCatching { MotorService.ligar(ctx) }
    }
}
