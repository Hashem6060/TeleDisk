package app.teledisk.android

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

/** Answer of an engine call: the value, or the error text to show. */
class Resposta(val ok: Boolean, val valor: Any?, val erro: String?)

/** The engine of this app process (one per process, started by [TeleDiskApp]). */
object Motor {
    @Volatile private var iniciado = false

    @Synchronized
    fun iniciar(ctx: Context) {
        if (iniciado) return
        val dados = File(ctx.filesDir, "teledisk")
        Nativo.iniciar(dados.absolutePath, BuildConfig.VERSION_NAME)
        iniciado = true
    }

    /** Runs a call; blocking (call it off the main thread). */
    fun chamar(nome: String, vararg args: String): Resposta {
        val r = JSONObject(Nativo.chamar(nome, JSONArray(args.toList()).toString()))
        return if (r.optBoolean("ok")) Resposta(true, r.opt("valor"), null) else Resposta(false, null, r.optString("erro", "Error"))
    }

    fun estado(): JSONObject? = chamar("estado").valor as? JSONObject

    /** Port and token of the local server, or null while TeleDisk is not signed in yet. */
    fun servidor(): Pair<Int, String>? {
        val t = Nativo.servidor()
        if (t == "null") return null
        val o = JSONObject(t)
        return o.getInt("port") to o.getString("token")
    }

    /** Waits up to [ms] for the local server (the provider can be asked right after the phone starts). */
    fun esperarServidor(ms: Long): Pair<Int, String>? {
        val fim = System.currentTimeMillis() + ms
        while (true) {
            servidor()?.let { return it }
            if (System.currentTimeMillis() >= fim) return null
            Thread.sleep(250)
        }
    }
}
