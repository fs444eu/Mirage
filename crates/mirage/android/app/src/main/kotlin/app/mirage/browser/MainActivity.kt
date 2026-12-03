package app.mirage.browser

import android.content.Intent
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.ColorFilter
import android.graphics.Paint
import android.graphics.PixelFormat
import android.graphics.Rect
import android.graphics.drawable.Drawable
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.Process
import android.view.PixelCopy
import android.view.View
import android.webkit.CookieManager
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebStorage
import android.webkit.WebView
import android.webkit.WebViewClient
import android.webkit.WebViewDatabase
import androidx.webkit.ScriptHandler
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import java.io.ByteArrayInputStream
import androidx.core.graphics.ColorUtils
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : WryActivity() {
    private lateinit var web: WebView
    private lateinit var root: View
    private val bars = BarsDrawable()
    private var stealth: ScriptHandler? = null
    private var tabsButton: ScriptHandler? = null
    /** Tracker domains blocked; read on the WebView's network threads. */
    @Volatile private var trackers: List<String> = emptyList()
    private val main = Handler(Looper.getMainLooper())
    private val prefs by lazy { getSharedPreferences("mirage", MODE_PRIVATE) }
    private val sampler = object : Runnable {
        override fun run() {
            sample()
            main.postDelayed(this, SAMPLE_MS)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // wry keeps one WebView per process. If Android rebuilds this window while the process
        // lives on, the new window may get no page: start over cleanly instead of showing black.
        if (++windows > 1) {
            main.postDelayed({
                if (!::web.isInitialized && !isFinishing) restart()
            }, 1500)
        }
    }

    /**
     * Back on Mirage's home page (nothing left to go back to) puts Mirage in the background like a
     * browser, instead of finishing the window: a new window in the same process gets no page.
     */
    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        moveTaskToBack(true)
    }

    private fun restart() {
        startActivity(
            Intent(this, MainActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK)
        )
        Process.killProcess(Process.myPid())
    }

    override fun onWebViewCreate(webView: WebView) {
        // No form autofill and no saved passwords: nothing typed is kept by the WebView.
        webView.settings.saveFormData = false
        webView.isSaveEnabled = false
        // wry turns these on; a private browser keeps them off.
        webView.settings.setGeolocationEnabled(false)
        webView.settings.javaScriptCanOpenWindowsAutomatically = false
        web = webView
        // Nothing from the last run survives, except cookies and site storage when kept.
        wipe()
        // wry sets its WebViewClient right after this call: wrap it once it is there.
        main.post { WebViewCompat.getWebViewClient(webView).let { if (it !is Guard) webView.webViewClient = Guard(it) } }

        // On Mirage's home page a long press belongs to the press-and-slide gesture: the
        // WebView's own long press (selection, menus) would cancel the touch. Sites keep theirs.
        webView.setOnLongClickListener { (it as WebView).url?.startsWith(HOME) == true }
        webView.isHapticFeedbackEnabled = false

        // The app is drawn edge to edge: keep pages clear of the status bar, the navigation
        // bar, the camera cutout and the keyboard, so their own headers and footers fit.
        root = findViewById(android.R.id.content)
        val night = resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK ==
            Configuration.UI_MODE_NIGHT_YES
        bars.setColors(if (night) Color.BLACK else HOME_LIGHT, if (night) Color.BLACK else HOME_LIGHT)
        root.background = bars
        ViewCompat.setOnApplyWindowInsetsListener(root) { v, insets ->
            val i = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or
                    WindowInsetsCompat.Type.displayCutout() or
                    WindowInsetsCompat.Type.ime()
            )
            v.setPadding(i.left, i.top, i.right, i.bottom)
            bars.setInsets(i.left, i.top, i.right, i.bottom)
            WindowInsetsCompat.CONSUMED
        }
        ViewCompat.requestApplyInsets(root)
        applyIcons()
        main.post(sampler)
    }

    /**
     * Called from Rust (mobile.rs) with the protection switches: the stealth script to run at
     * document start in every frame, and the tracker domains to block, comma-separated.
     * An empty string turns that protection off. Pages loaded from now on follow the new setting.
     * buttonScript draws the floating "back to tabs" button on sites, in the current look.
     */
    @Suppress("unused")
    fun configure(stealthScript: String, trackerDomains: String, buttonScript: String) {
        stealth?.remove()
        stealth = null
        tabsButton?.remove()
        tabsButton = null
        if (::web.isInitialized && WebViewFeature.isFeatureSupported(WebViewFeature.DOCUMENT_START_SCRIPT)) {
            if (stealthScript.isNotEmpty()) {
                stealth = WebViewCompat.addDocumentStartJavaScript(web, stealthScript, setOf("*"))
            }
            if (buttonScript.isNotEmpty()) {
                tabsButton = WebViewCompat.addDocumentStartJavaScript(web, buttonScript, setOf("*"))
            }
        }
        trackers = if (trackerDomains.isEmpty()) emptyList() else trackerDomains.split(',')
    }

    /** Called from Rust: the look of Mirage's pages, "expressive" (Material 3 Expressive) or "classic". */
    @Suppress("unused")
    fun look(): String = prefs.getString(LOOK, EXPRESSIVE) ?: EXPRESSIVE

    @Suppress("unused")
    fun setLook(look: String) {
        prefs.edit().putString(LOOK, look).apply()
    }

    /**
     * Called from Rust: the phone's Material You colour roles, from the wallpaper, as JSON
     * {"light": {"primary": "#rrggbb", ...}, "dark": {...}}; "" before Android 12.
     * Android 14+ names the roles itself; 12-13 give tonal palettes, mapped as Material does.
     */
    @Suppress("unused")
    fun palette(): String {
        if (Build.VERSION.SDK_INT < 31) return ""
        fun color(name: String): String? {
            val id = resources.getIdentifier(name, "color", "android")
            if (id == 0) return null
            return String.format("#%06X", getColor(id) and 0xFFFFFF)
        }
        fun scheme(mode: String, tones: Map<String, String>): String =
            ROLES.mapNotNull { role ->
                val value = (if (Build.VERSION.SDK_INT >= 34) color("system_${role}_$mode") else null)
                    ?: tones[role]?.let { color("system_$it") }
                value?.let { "\"$role\":\"$it\"" }
            }.joinToString(",", "{", "}")
        return "{\"light\":${scheme("light", LIGHT_TONES)},\"dark\":${scheme("dark", DARK_TONES)}}"
    }

    /** Called from Rust: the "keep cookies" switch, stored across runs. */
    @Suppress("unused")
    fun keepCookies(): Boolean = prefs.getBoolean(KEEP, false)

    @Suppress("unused")
    fun setKeepCookies(keep: Boolean) {
        prefs.edit().putBoolean(KEEP, keep).apply()
        CookieManager.getInstance().flush()
    }

    /**
     * Erases cache, history, form data and saved HTTP logins; cookies and site storage
     * (localStorage, IndexedDB...) too, unless they are kept. Called at start and by
     * "erase everything".
     */
    fun wipe() {
        if (!::web.isInitialized) return
        web.clearCache(true)
        web.clearFormData()
        web.clearHistory()
        WebViewDatabase.getInstance(this).clearHttpAuthUsernamePassword()
        val cookies = CookieManager.getInstance()
        if (!keepCookies()) {
            cookies.removeAllCookies(null)
            WebStorage.getInstance().deleteAllData()
        }
        cookies.flush()
    }

    private fun isTracker(host: String?): Boolean {
        val h = host?.lowercase()?.trimEnd('.') ?: return false
        return trackers.any { h == it || h.endsWith(".$it") }
    }

    /** wry's WebViewClient, with tracker requests answered by an empty 403 first. */
    private inner class Guard(private val inner: WebViewClient) : WebViewClient() {
        override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? {
            if (!request.isForMainFrame && isTracker(request.url.host)) {
                return WebResourceResponse("text/plain", "utf-8", 403, "Blocked", emptyMap(), ByteArrayInputStream(ByteArray(0)))
            }
            return inner.shouldInterceptRequest(view, request)
        }

        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest) =
            inner.shouldOverrideUrlLoading(view, request)

        override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) =
            inner.onPageStarted(view, url, favicon)

        override fun onPageFinished(view: WebView, url: String) = inner.onPageFinished(view, url)

        override fun onReceivedError(view: WebView, request: WebResourceRequest, error: WebResourceError) =
            inner.onReceivedError(view, request, error)
    }

    override fun onResume() {
        super.onResume()
        if (::web.isInitialized) {
            main.removeCallbacks(sampler)
            main.post(sampler)
        }
    }

    override fun onPause() {
        super.onPause()
        main.removeCallbacks(sampler)
        // Kept cookies reach the disk before Android may kill the process.
        CookieManager.getInstance().flush()
    }

    /**
     * The bars take the colours of the page's own top and bottom edge, so they blend in.
     * Read from the pixels on screen (PixelCopy), never from the page: nothing runs in it.
     */
    private fun sample() {
        if (!::web.isInitialized || web.width < 4 || web.height < 4 || !web.isAttachedToWindow) return
        val at = IntArray(2)
        web.getLocationInWindow(at)
        val (x, y) = at
        val top = Rect(x, y, x + web.width, y + 1)
        val bottom = Rect(x, y + web.height - 1, x + web.width, y + web.height)
        edge(top) { t -> edge(bottom) { b -> if (bars.setColors(t, b)) applyIcons() } }
    }

    private fun edge(rect: Rect, done: (Int) -> Unit) {
        val strip = Bitmap.createBitmap(STRIP, 1, Bitmap.Config.ARGB_8888)
        try {
            PixelCopy.request(window, rect, strip, { result ->
                if (result == PixelCopy.SUCCESS) done(dominant(strip))
                strip.recycle()
            }, main)
        } catch (_: IllegalArgumentException) {
            strip.recycle()      // the window has no surface yet
        }
    }

    /** The most common colour of a 1-px strip: a page's background, not a logo on it. */
    private fun dominant(strip: Bitmap): Int {
        val px = IntArray(strip.width)
        strip.getPixels(px, 0, strip.width, 0, 0, strip.width, 1)
        return px.groupBy { it or 0xFF000000.toInt() }.maxByOrNull { it.value.size }?.key ?: Color.BLACK
    }

    /** Dark icons on a light bar, light icons on a dark one. */
    private fun applyIcons() {
        WindowCompat.getInsetsController(window, root).apply {
            isAppearanceLightStatusBars = ColorUtils.calculateLuminance(bars.topColor) > 0.5
            isAppearanceLightNavigationBars = ColorUtils.calculateLuminance(bars.bottomColor) > 0.5
        }
    }

    /** Paints the inset frame around the page: the top colour above and at the sides, the bottom one below. */
    private class BarsDrawable : Drawable() {
        var topColor = Color.BLACK
            private set
        var bottomColor = Color.BLACK
            private set
        private var left = 0
        private var top = 0
        private var right = 0
        private var bottom = 0
        private val paint = Paint()

        fun setInsets(l: Int, t: Int, r: Int, b: Int) {
            left = l; top = t; right = r; bottom = b
            invalidateSelf()
        }

        /** True when a colour changed. */
        fun setColors(t: Int, b: Int): Boolean {
            if (t == topColor && b == bottomColor) return false
            topColor = t; bottomColor = b
            invalidateSelf()
            return true
        }

        override fun draw(canvas: Canvas) {
            val r = bounds
            paint.color = topColor
            canvas.drawRect(r.left.toFloat(), r.top.toFloat(), r.right.toFloat(), (r.top + top).toFloat(), paint)
            canvas.drawRect(r.left.toFloat(), (r.top + top).toFloat(), (r.left + left).toFloat(), (r.bottom - bottom).toFloat(), paint)
            canvas.drawRect((r.right - right).toFloat(), (r.top + top).toFloat(), r.right.toFloat(), (r.bottom - bottom).toFloat(), paint)
            paint.color = bottomColor
            canvas.drawRect(r.left.toFloat(), (r.bottom - bottom).toFloat(), r.right.toFloat(), r.bottom.toFloat(), paint)
        }

        override fun setAlpha(alpha: Int) {}
        override fun setColorFilter(colorFilter: ColorFilter?) {}
        @Deprecated("Deprecated in Java")
        override fun getOpacity() = PixelFormat.OPAQUE
    }

    private companion object {
        /** Mirage windows created in this process. */
        var windows = 0
        const val HOME = "https://mirage.home/"
        const val KEEP = "keep_cookies"
        const val LOOK = "look"
        const val EXPRESSIVE = "expressive"
        /** The colour roles ui.html uses (as --md-<role>). */
        val ROLES = listOf(
            "primary", "on_primary", "primary_container", "on_primary_container",
            "secondary_container", "on_secondary_container", "tertiary_container", "on_tertiary_container",
            "surface", "surface_container_low", "surface_container", "surface_container_high",
            "surface_container_highest", "on_surface", "on_surface_variant", "outline_variant",
            "error", "error_container", "on_error_container",
        )
        /** Android 12-13: the roles from the tonal palettes (accent1-3, neutral1-2). */
        val LIGHT_TONES = mapOf(
            "primary" to "accent1_600", "on_primary" to "accent1_0",
            "primary_container" to "accent1_100", "on_primary_container" to "accent1_900",
            "secondary_container" to "accent2_100", "on_secondary_container" to "accent2_900",
            "tertiary_container" to "accent3_100", "on_tertiary_container" to "accent3_900",
            "surface" to "neutral1_10", "surface_container_low" to "neutral1_50", "surface_container" to "neutral1_50",
            "surface_container_high" to "neutral1_100", "surface_container_highest" to "neutral1_100",
            "on_surface" to "neutral1_900", "on_surface_variant" to "neutral2_700", "outline_variant" to "neutral2_200",
        )
        val DARK_TONES = mapOf(
            "primary" to "accent1_200", "on_primary" to "accent1_800",
            "primary_container" to "accent1_700", "on_primary_container" to "accent1_100",
            "secondary_container" to "accent2_700", "on_secondary_container" to "accent2_100",
            "tertiary_container" to "accent3_700", "on_tertiary_container" to "accent3_100",
            "surface" to "neutral1_900", "surface_container_low" to "neutral1_900", "surface_container" to "neutral1_800",
            "surface_container_high" to "neutral1_800", "surface_container_highest" to "neutral1_700",
            "on_surface" to "neutral1_100", "on_surface_variant" to "neutral2_200", "outline_variant" to "neutral2_700",
        )
        const val SAMPLE_MS = 400L
        const val STRIP = 48
        val HOME_LIGHT = Color.rgb(0xF3, 0xF4, 0xF6)
    }
}
