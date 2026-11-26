package io.github.chaingenhash.phonecam.control

import android.content.Context
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Handler
import android.os.Looper
import android.util.Log
import java.util.concurrent.Executor

/**
 * Advertises `_phonecam._tcp` on [port] with TXT `v=1`, `id=<phone_id>`,
 * `name=<model>` via NsdManager, and re-registers when the default network
 * (or its addresses) changes. All state lives on the main thread.
 */
class Advertiser(
    ctx: Context,
    private val port: Int,
    private val phoneId: String,
    private val name: String,
) {
    private val nsd = ctx.getSystemService(NsdManager::class.java)
    private val cm = ctx.getSystemService(ConnectivityManager::class.java)
    private val main = Handler(Looper.getMainLooper())
    private val onMain = Executor { main.post(it) }

    private var active = false
    /** Registered or registering; null when nothing is registered. */
    private var current: NsdManager.RegistrationListener? = null
    private var unregistering = false
    private var lastAddrs: Set<String>? = null

    private val reRegister = Runnable { restart() }
    private val retry = Runnable { if (active && current == null) register() }

    private val netCallback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            main.post { schedule("network available") }
        }

        override fun onLinkPropertiesChanged(network: Network, lp: LinkProperties) {
            val addrs = lp.linkAddresses.map { it.address.hostAddress ?: "" }.toSet()
            main.post {
                if (addrs != lastAddrs) {
                    lastAddrs = addrs
                    schedule("addresses $addrs")
                }
            }
        }
    }

    fun start() {
        main.post {
            if (active) return@post
            active = true
            // onAvailable fires right away when a network exists and triggers the first registration.
            cm.registerDefaultNetworkCallback(netCallback, main)
        }
    }

    fun stop() {
        main.post { stopNow() }
    }

    private fun stopNow() {
        if (!active) return
        active = false
        main.removeCallbacks(reRegister)
        main.removeCallbacks(retry)
        try { cm.unregisterNetworkCallback(netCallback) } catch (_: IllegalArgumentException) {}
        current?.let { l -> if (!unregistering) unregister(l) }
    }

    private fun schedule(why: String) {
        if (!active) return
        Log.i(TAG, "nsd: re-register soon ($why)")
        main.removeCallbacks(reRegister)
        main.postDelayed(reRegister, DEBOUNCE_MS)
    }

    /** Unregister, then register again once the unregistration completes. */
    private fun restart() {
        if (!active) return
        val l = current
        if (l == null) register() else if (!unregistering) unregister(l)
    }

    private fun register() {
        if (!active || current != null) return
        val info = NsdServiceInfo().apply {
            serviceName = "phonecam $name"
            serviceType = SERVICE_TYPE
            port = this@Advertiser.port
            setAttribute("v", "1")
            setAttribute("id", phoneId)
            setAttribute("name", name)
        }
        val l = object : NsdManager.RegistrationListener {
            override fun onServiceRegistered(info: NsdServiceInfo) {
                Log.i(TAG, "nsd: registered '${info.serviceName}' $SERVICE_TYPE port $port")
            }

            override fun onRegistrationFailed(info: NsdServiceInfo, errorCode: Int) {
                Log.w(TAG, "nsd: registration failed ($errorCode); retrying")
                if (current === this) current = null
                main.removeCallbacks(retry)
                main.postDelayed(retry, RETRY_MS)
            }

            override fun onServiceUnregistered(info: NsdServiceInfo) = unregistered(this)

            override fun onUnregistrationFailed(info: NsdServiceInfo, errorCode: Int) {
                Log.w(TAG, "nsd: unregistration failed ($errorCode)")
                unregistered(this)
            }
        }
        current = l
        try {
            nsd.registerService(info, NsdManager.PROTOCOL_DNS_SD, onMain, l)
        } catch (e: RuntimeException) {
            Log.w(TAG, "nsd: registerService threw: $e")
            current = null
            main.postDelayed(retry, RETRY_MS)
        }
    }

    private fun unregister(l: NsdManager.RegistrationListener) {
        unregistering = true
        try {
            nsd.unregisterService(l)
        } catch (e: RuntimeException) { // e.g. "listener not registered" after a failed registration
            Log.w(TAG, "nsd: unregisterService threw: $e")
            unregistered(l)
        }
    }

    private fun unregistered(l: NsdManager.RegistrationListener) {
        if (current !== l) return
        current = null
        unregistering = false
        if (active) register()
    }

    companion object {
        const val SERVICE_TYPE = "_phonecam._tcp"
        private const val TAG = "phonecam"
        private const val DEBOUNCE_MS = 1_000L
        private const val RETRY_MS = 5_000L
    }
}
