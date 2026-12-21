package app.teledisk.android

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder

/**
 * Keeps the app's process (and so the engine) alive while signed in, so TeleDisk stays in the
 * Files app and uploads finish. Android requires a visible notification for this.
 */
class MotorService : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == PARAR) {
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
            return START_NOT_STICKY
        }
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(NotificationChannel(CANAL, "TeleDisk running", NotificationManager.IMPORTANCE_LOW).apply {
            description = "Shown while TeleDisk keeps your drive available"
            setShowBadge(false)
        })
        val abrir = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val n = Notification.Builder(this, CANAL)
            .setSmallIcon(android.R.drawable.stat_sys_upload_done)
            .setContentTitle("TeleDisk")
            .setContentText("Your drive is available in the Files app")
            .setContentIntent(abrir)
            .setOngoing(true)
            .build()
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(1, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        } else {
            startForeground(1, n)
        }
        return START_STICKY
    }

    companion object {
        private const val CANAL = "motor"
        private const val PARAR = "parar"

        @Volatile private var ligado = false

        /** Starts the service (once: the window asks every time it reads the state). */
        fun ligar(ctx: Context) {
            if (ligado) return
            ligado = true
            ctx.startForegroundService(Intent(ctx, MotorService::class.java))
        }

        fun desligar(ctx: Context) {
            ligado = false
            ctx.startService(Intent(ctx, MotorService::class.java).setAction(PARAR))
        }
    }
}
