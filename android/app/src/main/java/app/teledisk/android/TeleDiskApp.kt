package app.teledisk.android

import android.app.Application

/** Starts the engine whenever Android starts this app's process: for the screens, the service or the Files app. */
class TeleDiskApp : Application() {
    override fun onCreate() {
        super.onCreate()
        Motor.iniciar(this)
        Atualizador.iniciar(this)
    }
}
