package app.teledisk.android

import android.database.Cursor
import android.database.MatrixCursor
import android.os.CancellationSignal
import android.os.Handler
import android.os.HandlerThread
import android.os.ParcelFileDescriptor
import android.os.ProxyFileDescriptorCallback
import android.os.storage.StorageManager
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document
import android.provider.DocumentsContract.Root
import android.provider.DocumentsProvider
import android.system.ErrnoException
import android.system.OsConstants
import android.webkit.MimeTypeMap
import okhttp3.Response
import java.io.File
import java.io.FileNotFoundException
import java.io.InputStream

/**
 * TeleDisk in Android's Files app and in every app's file picker, next to Google Drive.
 * Document ids are paths in the drive ("/" is the root). Reads stream from Telegram with seeking
 * (videos play at once); writes go to a temporary file and are uploaded when the app closes it.
 */
class TeleDiskProvider : DocumentsProvider() {

    override fun onCreate(): Boolean = true

    // ---------- roots and listings ----------

    override fun queryRoots(projection: Array<out String>?): Cursor {
        val c = MatrixCursor(projection ?: RAIZ)
        val estado = runCatching { Motor.estado() }.getOrNull()
        val user = estado?.optJSONObject("user")
        val quem = user?.optString("name")?.ifEmpty { null } ?: user?.optString("phone")?.ifEmpty { null }
        c.newRow().apply {
            add(Root.COLUMN_ROOT_ID, "teledisk")
            add(Root.COLUMN_DOCUMENT_ID, "/")
            add(Root.COLUMN_TITLE, "TeleDisk")
            add(Root.COLUMN_SUMMARY, quem ?: "Open the TeleDisk app to sign in")
            add(Root.COLUMN_ICON, R.mipmap.ic_launcher)
            add(Root.COLUMN_FLAGS, Root.FLAG_SUPPORTS_CREATE or Root.FLAG_SUPPORTS_IS_CHILD)
            add(Root.COLUMN_MIME_TYPES, "*/*")
        }
        return c
    }

    override fun queryDocument(documentId: String, projection: Array<out String>?): Cursor {
        val c = MatrixCursor(projection ?: DOC)
        val id = Dav.normalizar(documentId)
        if (id == "/") {
            linha(c, Item("/", "TeleDisk", true, 0, 0))
        } else {
            linha(c, falhaComoArquivo { Dav.item(id) })
        }
        return c
    }

    override fun queryChildDocuments(parentDocumentId: String, projection: Array<out String>?, sortOrder: String?): Cursor {
        val c = MatrixCursor(projection ?: DOC)
        val pai = Dav.normalizar(parentDocumentId)
        for (i in falhaComoArquivo { Dav.listar(pai, 1) }) linha(c, i)
        // the Files app refreshes this listing when it changes
        c.setNotificationUri(context!!.contentResolver, DocumentsContract.buildChildDocumentsUri(AUTORIDADE, pai))
        return c
    }

    override fun isChildDocument(parentDocumentId: String, documentId: String): Boolean {
        val pai = Dav.normalizar(parentDocumentId)
        val id = Dav.normalizar(documentId)
        return pai == "/" || id.startsWith("$pai/")
    }

    override fun getDocumentType(documentId: String): String {
        val id = Dav.normalizar(documentId)
        return if (id == "/") Document.MIME_TYPE_DIR else tipo(falhaComoArquivo { Dav.item(id) })
    }

    private fun linha(c: MatrixCursor, i: Item) {
        val flags = if (i.pasta) {
            Document.FLAG_DIR_SUPPORTS_CREATE or
                (if (i.caminho != "/") Document.FLAG_SUPPORTS_DELETE or Document.FLAG_SUPPORTS_RENAME or Document.FLAG_SUPPORTS_MOVE or Document.FLAG_SUPPORTS_COPY else 0)
        } else {
            Document.FLAG_SUPPORTS_WRITE or Document.FLAG_SUPPORTS_DELETE or Document.FLAG_SUPPORTS_RENAME or
                Document.FLAG_SUPPORTS_MOVE or Document.FLAG_SUPPORTS_COPY
        }
        c.newRow().apply {
            add(Document.COLUMN_DOCUMENT_ID, i.caminho)
            add(Document.COLUMN_DISPLAY_NAME, i.nome)
            add(Document.COLUMN_MIME_TYPE, tipo(i))
            add(Document.COLUMN_SIZE, if (i.pasta) null else i.tamanho)
            add(Document.COLUMN_LAST_MODIFIED, if (i.modificado > 0) i.modificado else null)
            add(Document.COLUMN_FLAGS, flags)
        }
    }

    // ---------- reading and writing ----------

    override fun openDocument(documentId: String, mode: String, signal: CancellationSignal?): ParcelFileDescriptor {
        val id = Dav.normalizar(documentId)
        if (mode == "r") {
            val i = falhaComoArquivo { Dav.item(id) }
            if (i.pasta) throw FileNotFoundException("$id is a folder")
            val sm = context!!.getSystemService(StorageManager::class.java)
            val t = HandlerThread("leitura").apply { start() }
            return sm.openProxyFileDescriptor(ParcelFileDescriptor.MODE_READ_ONLY, Leitor(id, i.tamanho, t), Handler(t.looper))
        }
        // writing: into a temporary file, uploaded when the app closes it
        val tmp = File.createTempFile("envio", null, context!!.cacheDir)
        val acrescenta = mode.contains('r') || mode.contains('a')
        if (acrescenta && Dav.existe(id)) {
            Dav.abrir(id, 0).use { r -> tmp.outputStream().use { o -> r.body!!.byteStream().copyTo(o) } }
        }
        val t = HandlerThread("envio").apply { start() }
        return ParcelFileDescriptor.open(tmp, ParcelFileDescriptor.parseMode(mode), Handler(t.looper)) { erro ->
            Thread {
                try {
                    if (erro == null) {
                        Dav.enviar(id, tmp)
                        mudou(id)
                    }
                } catch (e: Exception) {
                    android.util.Log.e("TeleDisk", "upload of $id failed", e)
                } finally {
                    tmp.delete()
                    t.quitSafely()
                }
            }.start()
        }
    }

    /** Serves reads with HTTP ranges: one open stream that continues while reads are in order, reopened on a seek. */
    private class Leitor(val caminho: String, val tamanho: Long, val thread: HandlerThread) : ProxyFileDescriptorCallback() {
        private var resposta: Response? = null
        private var fluxo: InputStream? = null
        private var pos = -1L

        override fun onGetSize(): Long = tamanho

        override fun onRead(offset: Long, size: Int, data: ByteArray): Int {
            if (offset >= tamanho) return 0
            try {
                if (fluxo == null || offset != pos) {
                    // a short jump forward is cheaper to skip than to reopen
                    if (fluxo != null && offset > pos && offset - pos < 512 * 1024) {
                        fluxo!!.skipNBytesCompat(offset - pos)
                    } else {
                        fechar()
                        val r = Dav.abrir(caminho, offset)
                        resposta = r
                        fluxo = r.body!!.byteStream()
                    }
                    pos = offset
                }
                var lidos = 0
                while (lidos < size) {
                    val n = fluxo!!.read(data, lidos, size - lidos)
                    if (n < 0) break
                    lidos += n
                }
                pos += lidos
                return lidos
            } catch (e: Exception) {
                android.util.Log.e("TeleDisk", "read of $caminho failed", e)
                fechar()
                throw ErrnoException("onRead", OsConstants.EIO)
            }
        }

        override fun onRelease() {
            fechar()
            thread.quitSafely()
        }

        private fun fechar() {
            runCatching { resposta?.close() }
            resposta = null
            fluxo = null
            pos = -1
        }

        private fun InputStream.skipNBytesCompat(n: Long) {
            var falta = n
            val buf = ByteArray(64 * 1024)
            while (falta > 0) {
                val r = read(buf, 0, minOf(buf.size.toLong(), falta).toInt())
                if (r < 0) throw java.io.EOFException()
                falta -= r
            }
        }
    }

    // ---------- create, delete, rename, move, copy ----------

    override fun createDocument(parentDocumentId: String, mimeType: String, displayName: String): String {
        val pai = Dav.normalizar(parentDocumentId)
        val caminho = livre(pai, limpo(displayName))
        falhaComoArquivo {
            if (mimeType == Document.MIME_TYPE_DIR) Dav.criarPasta(caminho) else Dav.criarVazio(caminho)
        }
        mudou(caminho)
        return caminho
    }

    override fun deleteDocument(documentId: String) {
        val id = Dav.normalizar(documentId)
        falhaComoArquivo { Dav.apagar(id) }
        mudou(id)
    }

    override fun removeDocument(documentId: String, parentDocumentId: String) = deleteDocument(documentId)

    override fun renameDocument(documentId: String, displayName: String): String {
        val id = Dav.normalizar(documentId)
        val novo = livre(pai(id), limpo(displayName))
        falhaComoArquivo { Dav.moverOuCopiar(id, novo, true) }
        mudou(id)
        mudou(novo)
        return novo
    }

    override fun moveDocument(sourceDocumentId: String, sourceParentDocumentId: String, targetParentDocumentId: String): String {
        val id = Dav.normalizar(sourceDocumentId)
        val novo = livre(Dav.normalizar(targetParentDocumentId), id.substringAfterLast('/'))
        falhaComoArquivo { Dav.moverOuCopiar(id, novo, true) }
        mudou(id)
        mudou(novo)
        return novo
    }

    override fun copyDocument(sourceDocumentId: String, targetParentDocumentId: String): String {
        val id = Dav.normalizar(sourceDocumentId)
        val novo = livre(Dav.normalizar(targetParentDocumentId), id.substringAfterLast('/'))
        falhaComoArquivo { Dav.moverOuCopiar(id, novo, false) }
        mudou(novo)
        return novo
    }

    // ---------- helpers ----------

    /** A free path in [pai] for [nome]: "name (1).ext" when it is taken. */
    private fun livre(pai: String, nome: String): String {
        val base = if (pai == "/") "" else pai
        var c = "$base/$nome"
        var n = 1
        val ponto = nome.lastIndexOf('.')
        val (raiz, ext) = if (ponto > 0) nome.substring(0, ponto) to nome.substring(ponto) else nome to ""
        while (Dav.existe(c)) {
            c = "$base/$raiz ($n)$ext"
            n++
        }
        return c
    }

    private fun limpo(nome: String): String = nome.replace('/', '_').trim().ifEmpty { "file" }

    private fun pai(caminho: String): String = caminho.substringBeforeLast('/', "").ifEmpty { "/" }

    /** Tells the Files app that the folder holding [caminho] changed. */
    private fun mudou(caminho: String) {
        context?.contentResolver?.notifyChange(DocumentsContract.buildChildDocumentsUri(AUTORIDADE, pai(caminho)), null)
    }

    private fun tipo(i: Item): String {
        if (i.pasta) return Document.MIME_TYPE_DIR
        val ext = i.nome.substringAfterLast('.', "").lowercase()
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "application/octet-stream"
    }

    /** Errors reach the Files app as FileNotFoundException (the only checked error it reports). */
    private inline fun <T> falhaComoArquivo(f: () -> T): T = try {
        f()
    } catch (e: FileNotFoundException) {
        throw e
    } catch (e: Exception) {
        throw FileNotFoundException(e.message ?: e.toString())
    }

    companion object {
        const val AUTORIDADE = "app.teledisk.android.documents"

        private val RAIZ = arrayOf(
            Root.COLUMN_ROOT_ID, Root.COLUMN_DOCUMENT_ID, Root.COLUMN_TITLE, Root.COLUMN_SUMMARY,
            Root.COLUMN_ICON, Root.COLUMN_FLAGS, Root.COLUMN_MIME_TYPES,
        )
        private val DOC = arrayOf(
            Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE,
            Document.COLUMN_SIZE, Document.COLUMN_LAST_MODIFIED, Document.COLUMN_FLAGS,
        )
    }
}
