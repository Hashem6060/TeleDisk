package app.teledisk.android

import android.Manifest
import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Typeface
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.DocumentsContract
import android.text.InputType
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import org.json.JSONObject
import java.util.concurrent.Executors

/**
 * The app's one screen: the Telegram API key, sign-in (phone, code, 2FA password), and once
 * signed in the account, the files count and a button to open TeleDisk in the Files app.
 * The screen is rebuilt only when the engine's status changes, so typing is never interrupted.
 */
class MainActivity : Activity() {
    private val fundo = Executors.newSingleThreadExecutor()
    private val ui = Handler(Looper.getMainLooper())
    private lateinit var corpo: LinearLayout
    private lateinit var registro: TextView
    private var tela = ""
    private var ocupado = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        corpo = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        registro = TextView(this).apply {
            typeface = Typeface.MONOSPACE
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f)
            alpha = 0.7f
            setPadding(0, dp(24), 0, 0)
            setTextIsSelectable(true)
        }
        val tudo = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(20), dp(20), dp(20), dp(20))
            addView(corpo)
            addView(registro)
            // the screen opens at the top, not scrolled to the first text field
            isFocusableInTouchMode = true
            descendantFocusability = android.view.ViewGroup.FOCUS_BEFORE_DESCENDANTS
        }
        setContentView(ScrollView(this).apply { addView(tudo) })
        tudo.requestFocus()
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        }
    }

    override fun onResume() {
        super.onResume()
        tela = "" // fresh numbers when coming back
        atualizar()
    }

    override fun onPause() {
        super.onPause()
        ui.removeCallbacksAndMessages(null)
    }

    /** Reads the state every second; redraws the form only when the status changes. */
    private fun atualizar() {
        fundo.execute {
            val e = runCatching { Motor.estado() }.getOrNull()
            ui.post {
                if (e != null) mostrar(e)
                ui.postDelayed({ atualizar() }, 1000)
            }
        }
    }

    private fun mostrar(e: JSONObject) {
        val status = e.optString("status")
        val semCifra = e.optJSONObject("cifra")?.optBoolean("precisaSenha") == true
        val nova = if (!e.optBoolean("hasApi")) "api" else "$status:$semCifra"
        if (status == "conectado" || status == "montado") MotorService.ligar(this)
        val linhas = e.optJSONArray("log")
        if (linhas != null) {
            val ultimas = (maxOf(0, linhas.length() - 12) until linhas.length()).joinToString("\n") { linhas.optString(it) }
            if (registro.text.toString() != ultimas) registro.text = ultimas
        }
        if (nova == tela) return
        tela = nova
        corpo.removeAllViews()
        when {
            nova == "api" -> telaApi()
            status == "reconectando" -> telaConectando()
            status == "aguardando-codigo" -> telaCodigo()
            status == "aguardando-senha" -> telaSenha(e.optString("dicaSenha"))
            status == "conectado" || status == "montado" -> telaConectado(e, semCifra)
            else -> telaTelefone()
        }
    }

    // ---------- screens ----------

    private fun telaApi() {
        titulo("Your Telegram API key")
        texto("TeleDisk uses your own free API key. Get it in about 2 minutes at my.telegram.org › API development tools (any app title works). It stays only on this phone.")
        botao("Open my.telegram.org", secundario = true) { abrirLink("https://my.telegram.org") }
        val id = campo("api_id", InputType.TYPE_CLASS_NUMBER)
        val hash = campo("api_hash", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS)
        botao("Save") { executar("salvarChaveApi", id.text.toString().trim(), hash.text.toString().trim()) }
    }

    private fun telaTelefone() {
        titulo("Sign in to Telegram")
        texto("Enter your phone number with the country code. Telegram sends the code to your Telegram app.")
        val tel = campo("+965 …", InputType.TYPE_CLASS_PHONE)
        botao("Send code") { executar("enviarCodigo", tel.text.toString().trim()) }
    }

    private fun telaCodigo() {
        titulo("Enter the code")
        texto("Telegram sent a login code to your Telegram app (or by SMS).")
        val cod = campo("Code", InputType.TYPE_CLASS_NUMBER)
        botao("Sign in") { executar("entrar", cod.text.toString().trim()) }
        botao("Use another number", secundario = true) { executar("voltarLogin") }
    }

    private fun telaSenha(dica: String) {
        titulo("Two-step verification")
        texto(if (dica.isNotEmpty()) "Enter your Telegram password (hint: $dica)." else "Enter your Telegram password.")
        val pw = campo("Password", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD)
        botao("Sign in") { executar("senha", pw.text.toString()) }
        botao("Back", secundario = true) { executar("voltarLogin") }
    }

    private fun telaConectando() {
        titulo("Connecting…")
        texto("Signing in with the saved login.")
        botao("Sign in with another account", secundario = true) { executar("pararReconexao") }
    }

    private fun telaConectado(e: JSONObject, semCifra: Boolean) {
        val u = e.optJSONObject("user")
        val quem = u?.optString("name")?.ifEmpty { null } ?: u?.optString("phone").orEmpty()
        val st = e.optJSONObject("stats")
        titulo("TeleDisk is ready")
        texto("Signed in as $quem" + (e.optJSONObject("channel")?.let { "\nChannel: ${it.optString("title")}" } ?: "") +
            (st?.let { "\n${it.optInt("files")} files in ${it.optInt("dirs")} folders" } ?: ""))
        texto("Open the Files app: TeleDisk is in its menu, next to Google Drive. It also shows up whenever an app lets you pick or save a file.")
        botao("Open TeleDisk in Files") { abrirArquivos() }
        if (semCifra) {
            titulo("Encrypted files")
            texto("This account has encrypted files. Enter the encryption password to open them on this phone.")
            val pw = campo("Encryption password", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD)
            botao("Unlock") { executar("cifraDesbloquear", pw.text.toString()) }
        }
        botao("Sign out", secundario = true) {
            executar("sair") { MotorService.desligar(this) }
        }
    }

    // ---------- actions ----------

    private fun executar(nome: String, vararg args: String, depois: (() -> Unit)? = null) {
        if (ocupado) return
        ocupado = true
        fundo.execute {
            val r = Motor.chamar(nome, *args)
            ui.post {
                ocupado = false
                if (!r.ok) Toast.makeText(this, r.erro, Toast.LENGTH_LONG).show() else depois?.invoke()
                tela = "" // redraw for the new status
            }
        }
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

    private fun abrirLink(url: String) {
        runCatching { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url))) }
    }

    // ---------- small view helpers ----------

    private fun dp(v: Int) = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, v.toFloat(), resources.displayMetrics).toInt()

    private fun titulo(t: String) = corpo.addView(TextView(this).apply {
        text = t
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 22f)
        typeface = Typeface.DEFAULT_BOLD
        setPadding(0, dp(12), 0, dp(8))
    })

    private fun texto(t: String) = corpo.addView(TextView(this).apply {
        text = t
        setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
        setPadding(0, 0, 0, dp(12))
    })

    private fun campo(dica: String, tipo: Int): EditText = EditText(this).apply {
        hint = dica
        inputType = tipo
        setSingleLine()
        corpo.addView(this)
    }

    private fun botao(t: String, secundario: Boolean = false, f: () -> Unit) = corpo.addView(Button(this).apply {
        text = t
        isAllCaps = false
        if (secundario) alpha = 0.8f
        gravity = Gravity.CENTER
        setOnClickListener { f() }
        layoutParams = LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply { topMargin = dp(6) }
    })
}
