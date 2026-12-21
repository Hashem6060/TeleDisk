package app.teledisk.android

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.DocumentsContract
import android.webkit.JavascriptInterface
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Toast
import androidx.webkit.WebViewAssetLoader
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.Executors

/**
 * The app's window: the desktop app's own screens (app/ui: HTML, CSS, JS) in a web view, with a
 * phone layout (web/android.css). `web/api.js` gives the page the same `window.api` as on the
 * desktop; its calls come here through [Ponte] and go to the engine.
 */
class MainActivity : Activity() {
    private lateinit var web: WebView
    private val ui = Handler(Looper.getMainLooper())
    private val trabalho = Executors.newCachedThreadPool()

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val carregador = WebViewAssetLoader.Builder()
            .addPathHandler("/assets/", WebViewAssetLoader.AssetsPathHandler(this))
            .build()
        web = WebView(this).apply {
            setBackgroundColor(0xFF000000.toInt())
            settings.javaScriptEnabled = true
            settings.domStorageEnabled = true
            settings.allowFileAccess = false
            settings.allowContentAccess = false
            webChromeClient = WebChromeClient() // confirm() dialogs
            webViewClient = object : WebViewClient() {
                override fun shouldInterceptRequest(view: WebView, req: WebResourceRequest): WebResourceResponse? =
                    carregador.shouldInterceptRequest(req.url)

                // the page never navigates away: links open in the browser
                override fun shouldOverrideUrlLoading(view: WebView, req: WebResourceRequest): Boolean {
                    if (req.url.host != INICIO.host) abrirLink(req.url.toString())
                    return req.url.host != INICIO.host
                }
            }
            addJavascriptInterface(Ponte(), "TeleDisk")
        }
        setContentView(web)
        web.loadUrl(INICIO.toString())
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        }
    }

    override fun onDestroy() {
        web.destroy()
        super.onDestroy()
    }

    /** What the page calls (window.TeleDisk). Runs off the main thread; answers come back through JS. */
    inner class Ponte {
        @JavascriptInterface
        fun chamar(id: String, nome: String, args: String) {
            trabalho.execute {
                val r = executar(nome, args)
                ui.post { web.evaluateJavascript("window.__tdResposta(${JSONObject.quote(id)}, $r)", null) }
            }
        }

        @JavascriptInterface
        fun copiar(texto: String) {
            ui.post {
                val cm = getSystemService(ClipboardManager::class.java)
                cm.setPrimaryClip(ClipData.newPlainText("TeleDisk", texto))
            }
        }
    }

    /** One call of the page; answers the engine's JSON ({ok, valor | erro}). */
    private fun executar(nome: String, args: String): String {
        val local = when (nome) {
            "abrirUnidade" -> { ui.post { abrirArquivos() }; true }
            "abrirMeusArquivos" -> { ui.post { abrirMeusArquivos() }; true }
            "abrirLink" -> { ui.post { abrirLink(REPO) }; true }
            "abrirTelegramApi" -> { ui.post { abrirLink("https://my.telegram.org/apps") }; true }
            // updates: "Download" (shown on mobile data) downloads in the app, then "Install update"
            "atualizacaoAbrir" -> { Atualizador.verificarAgora(true); true }
            "atualizacaoVerificar" -> { Atualizador.verificarAgora(false); true }
            "atualizacaoInstalar" -> runCatching { Atualizador.instalar(this) }.exceptionOrNull()?.let {
                return JSONObject().put("ok", false).put("erro", it.message ?: "Error").toString()
            } ?: true
            "abrirDados", "escolherPastaCache", "instalarWinfsp" -> true
            else -> null
        }
        if (local != null) return JSONObject().put("ok", true).put("valor", JSONObject.NULL).toString()
        val r = runCatching { Nativo.chamar(nome, JSONArray(args).toString()) }
            .getOrElse { JSONObject().put("ok", false).put("erro", it.message ?: "Error").toString() }
        when (nome) {
            // signed in: keep TeleDisk running for the Files app and My Files
            "estado" -> {
                val o = runCatching { JSONObject(r) }.getOrNull()
                val v = o?.optJSONObject("valor") ?: return r
                val s = v.optString("status")
                if (s == "conectado" || s == "montado") MotorService.ligar(this)
                return o.put("valor", v.put("atualizacao", Atualizador.json())).toString()
            }
            "sair" -> MotorService.desligar(this)
        }
        return r
    }

    private fun abrirArquivos() {
        val raiz = DocumentsContract.buildRootUri(TeleDiskProvider.AUTORIDADE, "teledisk")
        val tentativas = listOf(
            Intent(Intent.ACTION_VIEW).setDataAndType(raiz, DocumentsContract.Root.MIME_TYPE_ITEM),
            Intent(Intent.ACTION_VIEW, DocumentsContract.buildDocumentUri(TeleDiskProvider.AUTORIDADE, "/")).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION),
            Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
                .putExtra(DocumentsContract.EXTRA_INITIAL_URI, raiz),
        )
        for (i in tentativas) {
            try {
                startActivity(i)
                return
            } catch (_: ActivityNotFoundException) {
            } catch (_: SecurityException) {
            }
        }
        Toast.makeText(this, "Open the Files app and choose TeleDisk in its menu.", Toast.LENGTH_LONG).show()
    }

    /** Samsung's My Files, where TeleDisk is added once as network storage (FTP). */
    private fun abrirMeusArquivos() {
        val i = packageManager.getLaunchIntentForPackage("com.sec.android.app.myfiles")
        if (i != null) startActivity(i)
        else Toast.makeText(this, "My Files was not found. On phones without it, use \"Open in Files\".", Toast.LENGTH_LONG).show()
    }

    private fun abrirLink(url: String) {
        runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url))) }
    }

    companion object {
        private const val REPO = "https://github.com/Hashem6060/TeleDisk"
        private val INICIO: Uri = Uri.parse("https://appassets.androidplatform.net/assets/ui/index.html")
    }
}
