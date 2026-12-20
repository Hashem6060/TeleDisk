package app.teledisk.android

import android.net.Uri
import android.util.Xml
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody
import okhttp3.RequestBody.Companion.asRequestBody
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import org.xmlpull.v1.XmlPullParser
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.text.SimpleDateFormat
import java.util.Locale
import java.util.TimeZone
import java.util.concurrent.TimeUnit

/** One file or folder of the drive. [caminho] is its path in the drive ("/" is the root). */
data class Item(val caminho: String, val nome: String, val pasta: Boolean, val tamanho: Long, val modificado: Long)

/**
 * Client of the engine's local WebDAV server (127.0.0.1, random port, Bearer token): the same
 * server rclone uses on the desktop, so files behave exactly as in the drive there.
 */
object Dav {
    private val http = OkHttpClient.Builder()
        .connectTimeout(10, TimeUnit.SECONDS)
        .readTimeout(5, TimeUnit.MINUTES) // a file still coming from Telegram can take a while
        .writeTimeout(5, TimeUnit.MINUTES)
        .callTimeout(0, TimeUnit.MILLISECONDS)
        .build()

    private fun servidor(): Pair<Int, String> =
        Motor.esperarServidor(20_000) ?: throw IOException("TeleDisk is not signed in. Open the TeleDisk app.")

    /** Percent-encodes each part of the path. */
    fun url(port: Int, caminho: String): String {
        val partes = caminho.split('/').filter { it.isNotEmpty() }.joinToString("/") { Uri.encode(it) }
        return "http://127.0.0.1:$port/$partes"
    }

    private fun pedido(caminho: String, metodo: String, corpo: RequestBody? = null, extra: Map<String, String> = emptyMap()): Response {
        val (port, token) = servidor()
        val b = Request.Builder().url(url(port, caminho)).header("Authorization", "Bearer $token").method(metodo, corpo)
        for ((k, v) in extra) b.header(k, v)
        return http.newCall(b.build()).execute()
    }

    private fun exigir(r: Response, oque: String) {
        if (!r.isSuccessful) {
            val txt = r.body?.string()?.take(200).orEmpty()
            r.close()
            throw IOException("$oque failed (HTTP ${r.code}) $txt".trim())
        }
    }

    private val corpoPropfind =
        """<?xml version="1.0" encoding="utf-8"?><D:propfind xmlns:D="DAV:"><D:allprop/></D:propfind>"""
            .toRequestBody("application/xml".toMediaType())

    /** The item itself (depth 0) or its children (depth 1, without the item). */
    fun listar(caminho: String, profundidade: Int): List<Item> {
        val r = pedido(caminho, "PROPFIND", corpoPropfind, mapOf("Depth" to profundidade.toString()))
        if (r.code == 404) {
            r.close()
            throw java.io.FileNotFoundException(caminho)
        }
        exigir(r, "Listing $caminho")
        val itens = r.body!!.byteStream().use { ler(it) }
        val proprio = normalizar(caminho)
        return if (profundidade == 0) itens.take(1) else itens.filter { it.caminho != proprio }
    }

    fun item(caminho: String): Item = listar(caminho, 0).firstOrNull() ?: throw java.io.FileNotFoundException(caminho)

    /** Reads from [inicio] to the end (the stream must be closed). */
    fun abrir(caminho: String, inicio: Long): Response {
        val r = pedido(caminho, "GET", null, if (inicio > 0) mapOf("Range" to "bytes=$inicio-") else emptyMap())
        exigir(r, "Reading $caminho")
        return r
    }

    fun enviar(caminho: String, arquivo: File) {
        pedido(caminho, "PUT", arquivo.asRequestBody("application/octet-stream".toMediaType())).use { exigir(it, "Saving $caminho") }
    }

    fun criarVazio(caminho: String) {
        pedido(caminho, "PUT", ByteArray(0).toRequestBody(null)).use { exigir(it, "Creating $caminho") }
    }

    fun criarPasta(caminho: String) {
        pedido(caminho, "MKCOL").use { exigir(it, "Creating folder $caminho") }
    }

    fun apagar(caminho: String) {
        pedido(caminho, "DELETE").use { if (it.code != 404) exigir(it, "Deleting $caminho") }
    }

    /** MOVE or COPY to [destino] (never over an existing item). */
    fun moverOuCopiar(caminho: String, destino: String, mover: Boolean) {
        val (port, _) = servidor()
        pedido(caminho, if (mover) "MOVE" else "COPY", null, mapOf("Destination" to url(port, destino), "Overwrite" to "F"))
            .use { exigir(it, (if (mover) "Moving " else "Copying ") + caminho) }
    }

    fun existe(caminho: String): Boolean = try {
        listar(caminho, 0).isNotEmpty()
    } catch (e: java.io.FileNotFoundException) {
        false
    }

    fun normalizar(caminho: String): String {
        val c = "/" + caminho.split('/').filter { it.isNotEmpty() }.joinToString("/")
        return c
    }

    private val formatoData = ThreadLocal.withInitial {
        SimpleDateFormat("EEE, dd MMM yyyy HH:mm:ss zzz", Locale.US).apply { timeZone = TimeZone.getTimeZone("GMT") }
    }

    /** Parses a PROPFIND answer (multistatus). */
    private fun ler(entrada: InputStream): List<Item> {
        val p = Xml.newPullParser()
        p.setFeature(XmlPullParser.FEATURE_PROCESS_NAMESPACES, true)
        p.setInput(entrada, "utf-8")
        val itens = ArrayList<Item>()
        var href: String? = null
        var pasta = false
        var tamanho = 0L
        var modificado = 0L
        var texto = StringBuilder()
        while (true) {
            when (p.next()) {
                XmlPullParser.END_DOCUMENT -> return itens
                XmlPullParser.START_TAG -> {
                    texto = StringBuilder()
                    when (p.name) {
                        "response" -> { href = null; pasta = false; tamanho = 0; modificado = 0 }
                        "collection" -> pasta = true
                    }
                }
                XmlPullParser.TEXT -> texto.append(p.text)
                XmlPullParser.END_TAG -> when (p.name) {
                    "href" -> href = texto.toString().trim()
                    "getcontentlength" -> tamanho = texto.toString().trim().toLongOrNull() ?: 0
                    "getlastmodified" -> modificado = try { formatoData.get()!!.parse(texto.toString().trim())?.time ?: 0 } catch (e: Exception) { 0 }
                    "response" -> href?.let { h ->
                        val caminho = normalizar(Uri.decode(Uri.parse(h).encodedPath ?: h))
                        val nome = caminho.substringAfterLast('/').ifEmpty { "TeleDisk" }
                        itens.add(Item(caminho, nome, pasta, tamanho, modificado))
                    }
                }
            }
        }
    }
}
