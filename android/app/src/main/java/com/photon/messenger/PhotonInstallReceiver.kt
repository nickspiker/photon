package com.photon.messenger

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller

/** Result sink for the self-update PackageInstaller session (PhotonActivity.installApkSession). STATUS_PENDING_USER_ACTION carries the system confirm dialog — the one-time bootstrap that makes photon its own installer-of-record (and any OEM that refuses unattended installs); SUCCESS usually arrives after the OS has already swapped the package and restarted us, so it's log-only. */
class PhotonInstallReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (val status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                PhotonLog.i("Update", "install needs the one-time user confirm (installer-of-record bootstrap)")
                @Suppress("DEPRECATION")
                val confirm = intent.getParcelableExtra<Intent>(Intent.EXTRA_INTENT)
                if (confirm != null) {
                    confirm.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    // Android does not let an app with no screen showing open one, and says nothing when it refuses: the confirm is also left as a notification the person can tap.
                    PhotonSelfUpdate.notifyConfirm(context, confirm)
                    try {
                        context.startActivity(confirm)
                    } catch (e: Exception) {
                        PhotonLog.e("Update", "the confirm could not be opened from here (${e.message}); the notification carries it")
                    }
                }
            }
            PackageInstaller.STATUS_SUCCESS -> {
                PhotonLog.i("Update", "self-update installed")
                PhotonSelfUpdate.clearConfirm(context)
                PhotonUpdateReceiver.bringBack(context)
            }
            else -> {
                val message = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE) ?: ""
                PhotonLog.e("Update", "install failed: status=$status $message")
                // A scanner refusal (Play Protect: STATUS_FAILURE_BLOCKED, or the session aborted with INSTALL_FAILED_VERIFICATION_FAILURE) is the one failure the human can fix in a minute, so it is the one they are told about.
                if (status == PackageInstaller.STATUS_FAILURE_BLOCKED || message.contains("VERIFICATION", ignoreCase = true)) {
                    PhotonSelfUpdate.notifyBlocked(context, if (message.isNotEmpty()) message else "status $status")
                }
            }
        }
    }
}
