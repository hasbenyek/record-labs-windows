package com.recordlabs.rust

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.ImageFormat
import android.graphics.Paint
import android.graphics.PorterDuff
import android.graphics.PorterDuffXfermode
import android.graphics.RectF
import android.graphics.SurfaceTexture
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.media.Image
import android.media.ImageReader
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.util.Size
import android.util.TypedValue
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.Surface
import android.view.TextureView
import android.view.View
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import java.util.EnumMap
import java.util.concurrent.atomic.AtomicBoolean

class QrScannerActivity : AppCompatActivity() {
    private lateinit var textureView: TextureView
    private lateinit var overlayContainer: FrameLayout
    private lateinit var torchBtn: TextView
    private lateinit var hintText: TextView

    private var cameraDevice: CameraDevice? = null
    private var captureSession: CameraCaptureSession? = null
    private var previewBuilder: CaptureRequest.Builder? = null
    private var imageReader: ImageReader? = null
    private var cameraThread: HandlerThread? = null
    private var cameraHandler: Handler? = null
    private var cameraId: String? = null
    private var previewSize: Size = Size(1280, 720)
    private var hasFlash: Boolean = false
    private var torchEnabled: Boolean = false
    private val foundQr = AtomicBoolean(false)
    private var lastFrameAnalyzeMs: Long = 0L

    private val qrReader = QRCodeReader()
    private val decodeHints: Map<DecodeHintType, Any> = EnumMap<DecodeHintType, Any>(DecodeHintType::class.java).apply {
        put(DecodeHintType.TRY_HARDER, java.lang.Boolean.TRUE)
        put(DecodeHintType.CHARACTER_SET, "UTF-8")
    }

    private val cameraPermLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { granted ->
        if (granted) {
            hintText.text = "Point at the QR code shown on the new device's Login screen"
            maybeOpenCamera()
        } else {
            hintText.text = "Camera permission is required to scan QR codes. You can still type the 12-character code manually."
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        window.statusBarColor = Color.TRANSPARENT
        window.navigationBarColor = Color.TRANSPARENT
        WindowInsetsControllerCompat(window, window.decorView).apply {
            isAppearanceLightStatusBars = false
            isAppearanceLightNavigationBars = false
        }

        val root = FrameLayout(this).apply {
            setBackgroundColor(Color.BLACK)
        }

        textureView = TextureView(this).apply {
            layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
            )
            surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                override fun onSurfaceTextureAvailable(surface: SurfaceTexture, width: Int, height: Int) {
                    maybeOpenCamera()
                }
                override fun onSurfaceTextureSizeChanged(surface: SurfaceTexture, width: Int, height: Int) {}
                override fun onSurfaceTextureDestroyed(surface: SurfaceTexture): Boolean = true
                override fun onSurfaceTextureUpdated(surface: SurfaceTexture) {}
            }
        }
        root.addView(textureView)

        val viewfinder = ViewfinderOverlay(this).apply {
            layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
            )
        }
        root.addView(viewfinder)

        overlayContainer = FrameLayout(this).apply {
            layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
            )
        }
        root.addView(overlayContainer)

        val dp = resources.displayMetrics.density

        val topBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding((16 * dp).toInt(), (14 * dp).toInt(), (16 * dp).toInt(), (12 * dp).toInt())
            layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.TOP
            )
        }

        val closeBtn = makePillButton("Close") {
            finish()
        }
        val titleLabel = TextView(this).apply {
            text = "Scan QR Code"
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 17f)
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            gravity = Gravity.CENTER
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        }
        torchBtn = makePillButton("Flash Off") {
            toggleTorch()
        }.apply {
            visibility = View.INVISIBLE
        }

        topBar.addView(closeBtn)
        topBar.addView(titleLabel)
        topBar.addView(torchBtn)
        overlayContainer.addView(topBar)

        val bottomCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding((20 * dp).toInt(), (16 * dp).toInt(), (20 * dp).toInt(), (16 * dp).toInt())
            background = GradientDrawable().apply {
                setColor(Color.argb(215, 22, 23, 28))
                cornerRadius = 18 * dp
                setStroke((1 * dp).toInt(), Color.argb(46, 255, 255, 255))
            }
            layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL
            ).apply {
                leftMargin = (20 * dp).toInt()
                rightMargin = (20 * dp).toInt()
                bottomMargin = (34 * dp).toInt()
            }
        }
        val heading = TextView(this).apply {
            text = "Link New Device"
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 15.5f)
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            gravity = Gravity.CENTER
        }
        hintText = TextView(this).apply {
            text = "Point at the QR code shown on the new device's Login screen"
            setTextColor(Color.argb(205, 255, 255, 255))
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
            gravity = Gravity.CENTER
            setPadding(0, (6 * dp).toInt(), 0, 0)
        }
        bottomCard.addView(heading)
        bottomCard.addView(hintText)
        overlayContainer.addView(bottomCard)

        ViewCompat.setOnApplyWindowInsetsListener(overlayContainer) { v, insets ->
            val bars = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
            )
            v.setPadding(bars.left, bars.top, bars.right, bars.bottom)
            insets
        }

        setContentView(root)

        if (ContextCompat.checkSelfPermission(this, Manifest.permission.CAMERA)
            != PackageManager.PERMISSION_GRANTED
        ) {
            cameraPermLauncher.launch(Manifest.permission.CAMERA)
        }
    }

    private fun makePillButton(label: String, onClick: () -> Unit): TextView {
        val dp = resources.displayMetrics.density
        return TextView(this).apply {
            text = label
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f)
            typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
            setPadding((14 * dp).toInt(), (8 * dp).toInt(), (14 * dp).toInt(), (8 * dp).toInt())
            background = GradientDrawable().apply {
                setColor(Color.argb(170, 28, 30, 36))
                cornerRadius = 999f
                setStroke((1 * dp).toInt(), Color.argb(60, 255, 255, 255))
            }
            setOnClickListener { onClick() }
        }
    }

    override fun onResume() {
        super.onResume()
        startCameraThread()
        if (textureView.isAvailable) {
            maybeOpenCamera()
        }
    }

    override fun onPause() {
        closeCamera()
        stopCameraThread()
        super.onPause()
    }

    private fun startCameraThread() {
        if (cameraThread == null) {
            cameraThread = HandlerThread("RecordLabsQrCam").apply { start() }
            cameraHandler = Handler(cameraThread!!.looper)
        }
    }

    private fun stopCameraThread() {
        cameraThread?.quitSafely()
        try {
            cameraThread?.join(500)
        } catch (_: InterruptedException) {
        }
        cameraThread = null
        cameraHandler = null
    }

    @SuppressLint("MissingPermission")
    private fun maybeOpenCamera() {
        if (foundQr.get() || cameraDevice != null) return
        if (!textureView.isAvailable) return
        if (ContextCompat.checkSelfPermission(this, Manifest.permission.CAMERA)
            != PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        try {
            val cm = getSystemService(Context.CAMERA_SERVICE) as? CameraManager ?: return
            var chosenId: String? = null
            for (id in cm.cameraIdList) {
                val chars = cm.getCameraCharacteristics(id)
                val facing = chars.get(CameraCharacteristics.LENS_FACING)
                if (facing == CameraCharacteristics.LENS_FACING_BACK) {
                    chosenId = id
                    hasFlash = chars.get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true
                    val map = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
                    val choices = map?.getOutputSizes(SurfaceTexture::class.java)
                    if (choices != null && choices.isNotEmpty()) {
                        previewSize = choices
                            .filter { it.width <= 1920 && it.height <= 1080 }
                            .maxByOrNull { it.width * it.height } ?: choices[0]
                    }
                    break
                }
            }
            if (chosenId == null) chosenId = cm.cameraIdList.firstOrNull()
            val cid = chosenId ?: run {
                hintText.text = "No camera found on this device"
                return
            }
            cameraId = cid
            torchBtn.visibility = if (hasFlash) View.VISIBLE else View.INVISIBLE
            cm.openCamera(cid, object : CameraDevice.StateCallback() {
                override fun onOpened(camera: CameraDevice) {
                    cameraDevice = camera
                    startPreviewSession(camera)
                }

                override fun onDisconnected(camera: CameraDevice) {
                    camera.close()
                    cameraDevice = null
                }

                override fun onError(camera: CameraDevice, error: Int) {
                    camera.close()
                    cameraDevice = null
                    runOnUiThread {
                        hintText.text = "Unable to start camera preview"
                    }
                }
            }, cameraHandler)
        } catch (_: Throwable) {
            hintText.text = "Unable to open camera"
        }
    }

    private fun startPreviewSession(camera: CameraDevice) {
        try {
            val st = textureView.surfaceTexture ?: return
            st.setDefaultBufferSize(previewSize.width, previewSize.height)
            val previewSurface = Surface(st)

            val reader = ImageReader.newInstance(640, 480, ImageFormat.YUV_420_888, 2)
            imageReader = reader
            reader.setOnImageAvailableListener({ r ->
                val img = try {
                    r.acquireLatestImage()
                } catch (_: Throwable) {
                    null
                }
                if (img != null) {
                    try {
                        analyzeImage(img)
                    } finally {
                        img.close()
                    }
                }
            }, cameraHandler)

            val builder = camera.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW).apply {
                addTarget(previewSurface)
                addTarget(reader.surface)
                set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE)
                set(CaptureRequest.CONTROL_AE_MODE, CaptureRequest.CONTROL_AE_MODE_ON)
                if (torchEnabled && hasFlash) {
                    set(CaptureRequest.FLASH_MODE, CaptureRequest.FLASH_MODE_TORCH)
                }
            }
            previewBuilder = builder

            camera.createCaptureSession(
                listOf(previewSurface, reader.surface),
                object : CameraCaptureSession.StateCallback() {
                    override fun onConfigured(session: CameraCaptureSession) {
                        if (cameraDevice == null) return
                        captureSession = session
                        try {
                            session.setRepeatingRequest(builder.build(), null, cameraHandler)
                        } catch (_: Throwable) {
                        }
                    }

                    override fun onConfigureFailed(session: CameraCaptureSession) {}
                },
                cameraHandler
            )
        } catch (_: Throwable) {
        }
    }

    private fun toggleTorch() {
        if (!hasFlash) return
        val session = captureSession ?: return
        val builder = previewBuilder ?: return
        torchEnabled = !torchEnabled
        try {
            builder.set(
                CaptureRequest.FLASH_MODE,
                if (torchEnabled) CaptureRequest.FLASH_MODE_TORCH else CaptureRequest.FLASH_MODE_OFF
            )
            session.setRepeatingRequest(builder.build(), null, cameraHandler)
            torchBtn.text = if (torchEnabled) "Flash On" else "Flash Off"
        } catch (_: Throwable) {
        }
    }

    private fun closeCamera() {
        try {
            captureSession?.close()
        } catch (_: Throwable) {
        }
        captureSession = null
        try {
            cameraDevice?.close()
        } catch (_: Throwable) {
        }
        cameraDevice = null
        try {
            imageReader?.close()
        } catch (_: Throwable) {
        }
        imageReader = null
    }

    private fun analyzeImage(image: Image) {
        if (foundQr.get()) return
        val now = System.currentTimeMillis()
        if (now - lastFrameAnalyzeMs < 90L) return
        lastFrameAnalyzeMs = now

        val plane = image.planes.firstOrNull() ?: return
        val w = image.width
        val h = image.height
        val buf = plane.buffer
        val rowStride = plane.rowStride
        val pixelStride = plane.pixelStride

        val yPacked = ByteArray(w * h)
        if (pixelStride == 1 && rowStride == w) {
            buf.get(yPacked, 0, w * h)
        } else {
            val rowBuf = ByteArray(rowStride)
            for (row in 0 until h) {
                val rem = buf.remaining().coerceAtMost(rowStride)
                if (rem <= 0) break
                buf.get(rowBuf, 0, rem)
                var col = 0
                while (col < w && col * pixelStride < rem) {
                    yPacked[row * w + col] = rowBuf[col * pixelStride]
                    col++
                }
            }
        }

        val decoded = tryDecode(yPacked, w, h)
            ?: run {
                val rotated = ByteArray(w * h)
                for (r in 0 until h) {
                    val srcOff = r * w
                    for (c in 0 until w) {
                        rotated[c * h + (h - 1 - r)] = yPacked[srcOff + c]
                    }
                }
                tryDecode(rotated, h, w)
            }

        if (decoded != null && isValidPairingPayload(decoded)) {
            if (foundQr.compareAndSet(false, true)) {
                runOnUiThread {
                    window.decorView.performHapticFeedback(HapticFeedbackConstants.CONTEXT_CLICK)
                    RustBridge.nativeOnQrScanned(decoded)
                    finish()
                }
            }
        }
    }

    private fun tryDecode(yData: ByteArray, w: Int, h: Int): String? {
        return try {
            val src = PlanarYUVLuminanceSource(yData, w, h, 0, 0, w, h, false)
            val bitmap = BinaryBitmap(HybridBinarizer(src))
            qrReader.reset()
            qrReader.decode(bitmap, decodeHints).text
        } catch (_: Throwable) {
            null
        }
    }

    private fun isValidPairingPayload(raw: String): Boolean {
        val cleaned = raw.trim()
            .removePrefix("rl-pair://v1/")
            .removePrefix("RL-PAIR://V1/")
            .replace("-", "")
            .replace(" ", "")
        return cleaned.length == 12 && cleaned.all { it.isLetterOrDigit() }
    }

    private class ViewfinderOverlay(context: Context) : View(context) {
        private val maskPaint = Paint().apply {
            color = Color.argb(145, 0, 0, 0)
            style = Paint.Style.FILL
        }
        private val clearPaint = Paint().apply {
            xfermode = PorterDuffXfermode(PorterDuff.Mode.CLEAR)
            isAntiAlias = true
        }
        private val cornerPaint = Paint().apply {
            color = Color.rgb(74, 144, 255)
            style = Paint.Style.STROKE
            strokeCap = Paint.Cap.ROUND
            isAntiAlias = true
        }

        init {
            setLayerType(LAYER_TYPE_SOFTWARE, null)
        }

        override fun onDraw(canvas: Canvas) {
            super.onDraw(canvas)
            val dp = resources.displayMetrics.density
            val boxSide = (width.coerceAtMost(height) * 0.68f).coerceIn(180 * dp, 300 * dp)
            val left = (width - boxSide) * 0.5f
            val top = (height - boxSide) * 0.44f
            val rect = RectF(left, top, left + boxSide, top + boxSide)
            val rad = 22 * dp

            canvas.drawRect(0f, 0f, width.toFloat(), height.toFloat(), maskPaint)
            canvas.drawRoundRect(rect, rad, rad, clearPaint)

            cornerPaint.strokeWidth = 4 * dp
            val len = 28 * dp
            // Top-left
            canvas.drawLine(left, top + len, left, top + rad * 0.4f, cornerPaint)
            canvas.drawLine(left + rad * 0.4f, top, left + len, top, cornerPaint)
            // Top-right
            canvas.drawLine(rect.right - len, top, rect.right - rad * 0.4f, top, cornerPaint)
            canvas.drawLine(rect.right, top + rad * 0.4f, rect.right, top + len, cornerPaint)
            // Bottom-left
            canvas.drawLine(left, rect.bottom - len, left, rect.bottom - rad * 0.4f, cornerPaint)
            canvas.drawLine(left + rad * 0.4f, rect.bottom, left + len, rect.bottom, cornerPaint)
            // Bottom-right
            canvas.drawLine(rect.right - len, rect.bottom, rect.right - rad * 0.4f, rect.bottom, cornerPaint)
            canvas.drawLine(rect.right, rect.bottom - rad * 0.4f, rect.right, rect.bottom - len, cornerPaint)
        }
    }
}
