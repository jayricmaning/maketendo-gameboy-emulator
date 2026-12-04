package com.dmg.emulator

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.Typeface
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import kotlin.math.hypot
import kotlin.math.min

class DmgShellView(context: Context) : View(context) {

    var onMenuTapped: ((anchorX: Float, anchorY: Float) -> Unit)? = null
    var onEmptyScreenTapped: (() -> Unit)? = null
    var onButtonsChanged: ((mask: Int) -> Unit)? = null

    var romTitle: String = "No Cartridge"
        set(value) {
            field = value
            invalidate()
        }

    var isPoweredOn: Boolean = false
        set(value) {
            field = value
            invalidate()
        }

    private var activeMask: Int = 0

    private val lcdBitmap: Bitmap = Bitmap.createBitmap(160, 144, Bitmap.Config.ARGB_8888)
    private val lcdSrcRect = Rect(0, 0, 160, 144)
    private val lcdDstRect = RectF()
    private val menuRect = RectF()

    // Control geometry computed in onSizeChanged
    private val shellRect = RectF()
    private val bezelRect = RectF()
    private val bezelPath = Path()
    private val bodyPath = Path()

    private var dpadCx = 0f
    private var dpadCy = 0f
    private var dpadArmLen = 0f
    private var dpadArmThick = 0f

    private var btnAx = 0f
    private var btnAy = 0f
    private var btnBx = 0f
    private var btnBy = 0f
    private var abRadius = 0f

    private var selectCx = 0f
    private var selectCy = 0f
    private var startCx = 0f
    private var startCy = 0f
    private var pillW = 0f
    private var pillH = 0f

    private val lcdPaint = Paint().apply {
        isFilterBitmap = false
        isAntiAlias = false
        isDither = false
    }
    private val fillPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
    }
    private val strokePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
    }
    private val textPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        typeface = Typeface.create(Typeface.SANS_SERIF, Typeface.BOLD)
    }

    init {
        isClickable = true
        clearLcdToOlive()
    }

    fun clearLcdToOlive() {
        lcdBitmap.eraseColor(0xFF9BBC0F.toInt())
        invalidate()
    }

    fun updateLcdPixels(pixels: IntArray) {
        lcdBitmap.setPixels(pixels, 0, 160, 0, 0, 160, 144)
        invalidate()
    }

    fun releaseAllButtons() {
        if (activeMask != 0) {
            activeMask = 0
            onButtonsChanged?.invoke(0)
            invalidate()
        }
    }

    private fun dp(v: Float): Float = v * resources.displayMetrics.density

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        if (w <= 0 || h <= 0) return

        val wf = w.toFloat()
        val hf = h.toFloat()
        val pad = dp(10f)
        val topBarH = dp(44f)

        menuRect.set(wf - dp(96f), dp(6f), wf - pad, topBarH - dp(4f))

        shellRect.set(pad, topBarH, wf - pad, hf - pad)
        val sw = shellRect.width()
        val sh = shellRect.height()

        // Classic DMG-01 shell body with large bottom-right curve
        bodyPath.reset()
        val smallR = dp(14f)
        val bigR = dp(58f)
        bodyPath.addRoundRect(
            shellRect,
            floatArrayOf(
                smallR, smallR,
                smallR, smallR,
                bigR, bigR,
                smallR, smallR
            ),
            Path.Direction.CW
        )

        // Upper screen lens bezel (~45% of shell height)
        val bezelMarginX = sw * 0.065f
        val bezelTop = shellRect.top + dp(20f)
        val maxBezelH = sh * 0.44f
        bezelRect.set(
            shellRect.left + bezelMarginX,
            bezelTop,
            shellRect.right - bezelMarginX,
            bezelTop + maxBezelH
        )

        val brSmall = dp(10f)
        val brCut = dp(34f)
        bezelPath.reset()
        bezelPath.addRoundRect(
            bezelRect,
            floatArrayOf(
                brSmall, brSmall,
                brSmall, brSmall,
                brCut, brCut,
                brSmall, brSmall
            ),
            Path.Direction.CW
        )

        // Fit 160:144 (10:9) LCD inside the bezel leaving left room for BATTERY LED & top header
        val lcdAvailLeft = bezelRect.left + bezelRect.width() * 0.16f
        val lcdAvailRight = bezelRect.right - bezelRect.width() * 0.08f
        val lcdAvailTop = bezelRect.top + dp(24f)
        val lcdAvailBottom = bezelRect.bottom - dp(14f)
        val availW = lcdAvailRight - lcdAvailLeft
        val availH = lcdAvailBottom - lcdAvailTop

        val lcdW: Float
        val lcdH: Float
        if (availW * 144f <= availH * 160f) {
            lcdW = availW
            lcdH = (availW * 144f) / 160f
        } else {
            lcdH = availH
            lcdW = (availH * 160f) / 144f
        }
        val lcdLeft = lcdAvailLeft + (availW - lcdW) * 0.5f
        val lcdTop = lcdAvailTop + (availH - lcdH) * 0.5f
        lcdDstRect.set(lcdLeft, lcdTop, lcdLeft + lcdW, lcdTop + lcdH)

        // Lower controls area
        val controlsTop = bezelRect.bottom + dp(28f)
        val controlsH = shellRect.bottom - controlsTop

        // D-Pad on left
        dpadCx = shellRect.left + sw * 0.27f
        dpadCy = controlsTop + controlsH * 0.36f
        dpadArmLen = min(sw * 0.17f, controlsH * 0.22f)
        dpadArmThick = dpadArmLen * 0.64f

        // Angled B & A buttons on right (-26 deg classic DMG angle)
        val abCenterX = shellRect.left + sw * 0.75f
        val abCenterY = dpadCy
        abRadius = min(sw * 0.082f, controlsH * 0.11f)
        val sep = abRadius * 1.42f
        val cosA = 0.8988f // cos(26 deg)
        val sinA = 0.4384f // sin(26 deg)
        btnBx = abCenterX - sep * cosA
        btnBy = abCenterY + sep * sinA
        btnAx = abCenterX + sep * cosA
        btnAy = abCenterY - sep * sinA

        // Slanted SELECT & START rubber pills in lower-center
        pillW = sw * 0.135f
        pillH = dp(12f)
        val pillY = controlsTop + controlsH * 0.76f
        selectCx = shellRect.left + sw * 0.41f
        selectCy = pillY
        startCx = shellRect.left + sw * 0.57f
        startCy = pillY
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)

        // Background behind handheld shell
        canvas.drawColor(0xFF18191D.toInt())

        drawTopBar(canvas)
        drawShellBody(canvas)
        drawScreenBezelAndLcd(canvas)
        drawBrandLine(canvas)
        drawDpad(canvas)
        drawAbButtons(canvas)
        drawSelectStart(canvas)
        drawSpeakerGrille(canvas)
    }

    private fun drawTopBar(canvas: Canvas) {
        textPaint.color = 0xFFD2D4DC.toInt()
        textPaint.textSize = dp(13f)
        textPaint.textAlign = Paint.Align.LEFT
        val maxTitle = if (romTitle.length > 26) romTitle.take(25) + "…" else romTitle
        canvas.drawText(maxTitle, shellRect.left + dp(4f), menuRect.centerY() + dp(4.5f), textPaint)

        // Menu pill button
        fillPaint.color = 0xFF2B2E36.toInt()
        canvas.drawRoundRect(menuRect, dp(8f), dp(8f), fillPaint)
        strokePaint.color = 0xFF454956.toInt()
        strokePaint.strokeWidth = dp(1f)
        canvas.drawRoundRect(menuRect, dp(8f), dp(8f), strokePaint)

        textPaint.color = 0xFFF2F3F7.toInt()
        textPaint.textSize = dp(12.5f)
        textPaint.textAlign = Paint.Align.CENTER
        canvas.drawText("≡ MENU", menuRect.centerX(), menuRect.centerY() + dp(4.5f), textPaint)
    }

    private fun drawShellBody(canvas: Canvas) {
        // Drop shadow edge
        canvas.save()
        canvas.translate(0f, dp(3f))
        fillPaint.color = 0xFF0C0D10.toInt()
        canvas.drawPath(bodyPath, fillPaint)
        canvas.restore()

        // Classic DMG warm-grey plastic
        fillPaint.color = 0xFFC8C5BC.toInt()
        canvas.drawPath(bodyPath, fillPaint)

        // Subtle plastic highlight rim
        strokePaint.color = 0xFFDCD9D0.toInt()
        strokePaint.strokeWidth = dp(2f)
        canvas.drawPath(bodyPath, strokePaint)

        // Top molded horizontal & vertical power-cap seam lines
        strokePaint.color = 0xFFA4A198.toInt()
        strokePaint.strokeWidth = dp(1.5f)
        val seamY = shellRect.top + dp(11f)
        canvas.drawLine(shellRect.left + dp(4f), seamY, shellRect.right - dp(4f), seamY, strokePaint)
        canvas.drawLine(
            shellRect.left + dp(26f),
            shellRect.top + dp(1f),
            shellRect.left + dp(26f),
            seamY,
            strokePaint
        )
        canvas.drawLine(
            shellRect.right - dp(26f),
            shellRect.top + dp(1f),
            shellRect.right - dp(26f),
            seamY,
            strokePaint
        )
    }

    private fun drawScreenBezelAndLcd(canvas: Canvas) {
        // Dark slate screen lens
        fillPaint.color = 0xFF575965.toInt()
        canvas.drawPath(bezelPath, fillPaint)

        // Burgundy + navy accent stripes & header label
        val stripeY1 = bezelRect.top + dp(9f)
        val stripeY2 = bezelRect.top + dp(12.5f)
        strokePaint.strokeWidth = dp(1.6f)
        strokePaint.color = 0xFF7B214E.toInt()
        canvas.drawLine(bezelRect.left + dp(12f), stripeY1, bezelRect.right - dp(12f), stripeY1, strokePaint)
        strokePaint.color = 0xFF282C6C.toInt()
        canvas.drawLine(bezelRect.left + dp(12f), stripeY2, bezelRect.right - dp(12f), stripeY2, strokePaint)

        // Header text cutout over stripes
        textPaint.textSize = dp(7.5f)
        textPaint.textAlign = Paint.Align.CENTER
        val header = "DOT MATRIX WITH STEREO SOUND"
        val textW = textPaint.measureText(header) + dp(8f)
        fillPaint.color = 0xFF575965.toInt()
        canvas.drawRect(
            bezelRect.centerX() - textW * 0.5f,
            bezelRect.top + dp(4f),
            bezelRect.centerX() + textW * 0.5f,
            bezelRect.top + dp(16f),
            fillPaint
        )
        textPaint.color = 0xFFC8C9D2.toInt()
        canvas.drawText(header, bezelRect.centerX(), bezelRect.top + dp(13f), textPaint)

        // Battery LED on left of LCD
        val ledX = (bezelRect.left + lcdDstRect.left) * 0.5f
        val ledY = lcdDstRect.centerY() - dp(8f)
        if (isPoweredOn) {
            fillPaint.color = 0x44FF2A2A
            canvas.drawCircle(ledX, ledY, dp(8f), fillPaint)
            fillPaint.color = 0xFFFF2A2A.toInt()
        } else {
            fillPaint.color = 0xFF421518.toInt()
        }
        canvas.drawCircle(ledX, ledY, dp(4f), fillPaint)

        textPaint.color = 0xFFC0C2CC.toInt()
        textPaint.textSize = dp(6.8f)
        canvas.drawText("BATTERY", ledX, ledY + dp(13f), textPaint)

        // Recessed olive frame + 160x144 nearest-neighbor LCD
        val inset = dp(3f)
        fillPaint.color = 0xFF6B783C.toInt()
        canvas.drawRect(
            lcdDstRect.left - inset,
            lcdDstRect.top - inset,
            lcdDstRect.right + inset,
            lcdDstRect.bottom + inset,
            fillPaint
        )
        canvas.drawBitmap(lcdBitmap, lcdSrcRect, lcdDstRect, lcdPaint)

        if (!isPoweredOn) {
            // Prompt directly on idle olive LCD screen
            textPaint.color = 0xFF0F380F.toInt()
            textPaint.textSize = dp(12f)
            textPaint.textAlign = Paint.Align.CENTER
            canvas.drawText("TAP SCREEN TO", lcdDstRect.centerX(), lcdDstRect.centerY() - dp(4f), textPaint)
            canvas.drawText("OPEN .GB ROM", lcdDstRect.centerX(), lcdDstRect.centerY() + dp(12f), textPaint)
        }
    }

    private fun drawBrandLine(canvas: Canvas) {
        textPaint.color = 0xFF242862.toInt()
        textPaint.textAlign = Paint.Align.LEFT
        textPaint.textSize = dp(12.5f)
        canvas.drawText(
            "Maketendo  GAME BOY",
            bezelRect.left + dp(2f),
            bezelRect.bottom + dp(18f),
            textPaint
        )
    }

    private fun drawDpad(canvas: Canvas) {
        // Subtle recessed thumb well
        fillPaint.color = 0xFFBCB9B0.toInt()
        canvas.drawCircle(dpadCx, dpadCy, dpadArmLen * 1.18f, fillPaint)

        val halfThick = dpadArmThick * 0.5f

        // Base shadow
        fillPaint.color = 0xFF101114.toInt()
        canvas.drawRoundRect(
            dpadCx - dpadArmLen,
            dpadCy - halfThick + dp(3f),
            dpadCx + dpadArmLen,
            dpadCy + halfThick + dp(3f),
            dp(4f),
            dp(4f),
            fillPaint
        )
        canvas.drawRoundRect(
            dpadCx - halfThick,
            dpadCy - dpadArmLen + dp(3f),
            dpadCx + halfThick,
            dpadCy + dpadArmLen + dp(3f),
            dp(4f),
            dp(4f),
            fillPaint
        )

        // Matte black cross arms
        fillPaint.color = 0xFF23252A.toInt()
        canvas.drawRoundRect(
            dpadCx - dpadArmLen,
            dpadCy - halfThick,
            dpadCx + dpadArmLen,
            dpadCy + halfThick,
            dp(4f),
            dp(4f),
            fillPaint
        )
        canvas.drawRoundRect(
            dpadCx - halfThick,
            dpadCy - dpadArmLen,
            dpadCx + halfThick,
            dpadCy + dpadArmLen,
            dp(4f),
            dp(4f),
            fillPaint
        )

        // Highlight active directional arms when pressed
        fillPaint.color = 0xFF3E424D.toInt()
        val pad = dp(4f)
        if ((activeMask and EmulatorBridge.BTN_LEFT) != 0) {
            canvas.drawRoundRect(
                dpadCx - dpadArmLen + pad,
                dpadCy - halfThick + pad,
                dpadCx - halfThick,
                dpadCy + halfThick - pad,
                dp(3f),
                dp(3f),
                fillPaint
            )
        }
        if ((activeMask and EmulatorBridge.BTN_RIGHT) != 0) {
            canvas.drawRoundRect(
                dpadCx + halfThick,
                dpadCy - halfThick + pad,
                dpadCx + dpadArmLen - pad,
                dpadCy + halfThick - pad,
                dp(3f),
                dp(3f),
                fillPaint
            )
        }
        if ((activeMask and EmulatorBridge.BTN_UP) != 0) {
            canvas.drawRoundRect(
                dpadCx - halfThick + pad,
                dpadCy - dpadArmLen + pad,
                dpadCx + halfThick - pad,
                dpadCy - halfThick,
                dp(3f),
                dp(3f),
                fillPaint
            )
        }
        if ((activeMask and EmulatorBridge.BTN_DOWN) != 0) {
            canvas.drawRoundRect(
                dpadCx - halfThick + pad,
                dpadCy + halfThick,
                dpadCx + halfThick - pad,
                dpadCy + dpadArmLen - pad,
                dp(3f),
                dp(3f),
                fillPaint
            )
        }

        // Center pivot circle
        fillPaint.color = 0xFF191B1F.toInt()
        canvas.drawCircle(dpadCx, dpadCy, halfThick * 0.55f, fillPaint)
    }

    private fun drawAbButtons(canvas: Canvas) {
        // Slanted pill recess behind B & A
        val midX = (btnAx + btnBx) * 0.5f
        val midY = (btnAy + btnBy) * 0.5f
        val dist = hypot(btnAx - btnBx, btnAy - btnBy)
        val recessW = dist + abRadius * 2.5f
        val recessH = abRadius * 2.5f

        canvas.save()
        canvas.rotate(-26f, midX, midY)
        fillPaint.color = 0xFFBCB9B0.toInt()
        canvas.drawRoundRect(
            midX - recessW * 0.5f,
            midY - recessH * 0.5f,
            midX + recessW * 0.5f,
            midY + recessH * 0.5f,
            recessH * 0.5f,
            recessH * 0.5f,
            fillPaint
        )
        canvas.restore()

        drawRoundMagentaButton(canvas, btnBx, btnBy, (activeMask and EmulatorBridge.BTN_B) != 0, "B")
        drawRoundMagentaButton(canvas, btnAx, btnAy, (activeMask and EmulatorBridge.BTN_A) != 0, "A")
    }

    private fun drawRoundMagentaButton(
        canvas: Canvas,
        cx: Float,
        cy: Float,
        pressed: Boolean,
        label: String
    ) {
        val dy = if (pressed) dp(2.2f) else 0f
        if (!pressed) {
            fillPaint.color = 0xFF3E0B24.toInt()
            canvas.drawCircle(cx, cy + dp(3f), abRadius, fillPaint)
        }
        fillPaint.color = if (pressed) 0xFF6B123F.toInt() else 0xFF8E1B54.toInt()
        canvas.drawCircle(cx, cy + dy, abRadius, fillPaint)

        // Subtle concave highlight arc
        fillPaint.color = if (pressed) 0x22FFFFFF else 0x33FFFFFF
        canvas.drawCircle(cx - abRadius * 0.22f, cy + dy - abRadius * 0.22f, abRadius * 0.45f, fillPaint)

        // Angled navy label below button
        canvas.save()
        canvas.rotate(-26f, cx + dp(8f), cy + abRadius + dp(18f))
        textPaint.color = 0xFF242862.toInt()
        textPaint.textSize = dp(12.5f)
        textPaint.textAlign = Paint.Align.CENTER
        canvas.drawText(label, cx + dp(6f), cy + abRadius + dp(18f), textPaint)
        canvas.restore()
    }

    private fun drawSelectStart(canvas: Canvas) {
        drawRubberPill(canvas, selectCx, selectCy, (activeMask and EmulatorBridge.BTN_SELECT) != 0, "SELECT")
        drawRubberPill(canvas, startCx, startCy, (activeMask and EmulatorBridge.BTN_START) != 0, "START")
    }

    private fun drawRubberPill(
        canvas: Canvas,
        cx: Float,
        cy: Float,
        pressed: Boolean,
        label: String
    ) {
        canvas.save()
        canvas.rotate(-26f, cx, cy)

        // Molded recess
        val pad = dp(3.5f)
        fillPaint.color = 0xFFBCB9B0.toInt()
        canvas.drawRoundRect(
            cx - pillW * 0.5f - pad,
            cy - pillH * 0.5f - pad,
            cx + pillW * 0.5f + pad,
            cy + pillH * 0.5f + pad,
            pillH,
            pillH,
            fillPaint
        )

        val dy = if (pressed) dp(1.5f) else 0f
        fillPaint.color = if (pressed) 0xFF42444C.toInt() else 0xFF5E6068.toInt()
        canvas.drawRoundRect(
            cx - pillW * 0.5f,
            cy - pillH * 0.5f + dy,
            cx + pillW * 0.5f,
            cy + pillH * 0.5f + dy,
            pillH * 0.5f,
            pillH * 0.5f,
            fillPaint
        )

        textPaint.color = 0xFF242862.toInt()
        textPaint.textSize = dp(9.5f)
        textPaint.textAlign = Paint.Align.CENTER
        canvas.drawText(label, cx, cy + pillH + dp(11f), textPaint)
        canvas.restore()
    }

    private fun drawSpeakerGrille(canvas: Canvas) {
        val baseX = shellRect.right - dp(72f)
        val baseY = shellRect.bottom - dp(54f)
        val slotLen = dp(38f)
        val slotW = dp(4.5f)
        val spacing = dp(10f)

        canvas.save()
        canvas.rotate(-28f, baseX, baseY)
        fillPaint.color = 0xFF6B6860.toInt()
        for (i in 0 until 6) {
            val sx = baseX + (i - 2) * spacing
            canvas.drawRoundRect(
                sx,
                baseY - slotLen * 0.5f,
                sx + slotW,
                baseY + slotLen * 0.5f,
                slotW * 0.5f,
                slotW * 0.5f,
                fillPaint
            )
        }
        canvas.restore()
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        val action = event.actionMasked
        val upIndex = if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_POINTER_UP) {
            event.actionIndex
        } else {
            -1
        }

        if (action == MotionEvent.ACTION_DOWN) {
            val x = event.x
            val y = event.y
            if (menuRect.contains(x, y)) {
                performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
                onMenuTapped?.invoke(menuRect.left, menuRect.bottom)
                return true
            }
            if (!isPoweredOn && bezelRect.contains(x, y)) {
                performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
                onEmptyScreenTapped?.invoke()
                return true
            }
        }

        if (action == MotionEvent.ACTION_CANCEL) {
            releaseAllButtons()
            return true
        }

        var nextMask = 0
        for (i in 0 until event.pointerCount) {
            if (i == upIndex) continue
            val px = event.getX(i)
            val py = event.getY(i)
            nextMask = nextMask or hitTestControls(px, py)
        }

        if (nextMask != activeMask) {
            val newlyPressed = nextMask and activeMask.inv()
            activeMask = nextMask
            onButtonsChanged?.invoke(activeMask)
            if (newlyPressed != 0) {
                performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
            }
            invalidate()
        }
        return true
    }

    private fun hitTestControls(x: Float, y: Float): Int {
        var mask = 0

        // 8-way radial thumb hit-testing on D-Pad (supports smooth thumb sliding & diagonals)
        val dx = x - dpadCx
        val dy = y - dpadCy
        val dist = hypot(dx, dy)
        if (dist <= dpadArmLen * 1.48f && dist >= dpadArmLen * 0.18f) {
            // sin(22.5 deg) = 0.3827 -> symmetric 45-degree cardinal + diagonal sectors
            val thresh = dist * 0.3827f
            if (dx > thresh) mask = mask or EmulatorBridge.BTN_RIGHT
            if (dx < -thresh) mask = mask or EmulatorBridge.BTN_LEFT
            if (dy > thresh) mask = mask or EmulatorBridge.BTN_DOWN
            if (dy < -thresh) mask = mask or EmulatorBridge.BTN_UP
            return mask
        }

        // B & A buttons (overlapping outer radius allows rolling thumb across B+A simultaneously)
        val abHitRadius = abRadius * 1.38f
        if (hypot(x - btnBx, y - btnBy) <= abHitRadius) {
            mask = mask or EmulatorBridge.BTN_B
        }
        if (hypot(x - btnAx, y - btnAy) <= abHitRadius) {
            mask = mask or EmulatorBridge.BTN_A
        }
        if (mask != 0) return mask

        // SELECT & START pills
        val pillHitR = pillW * 0.65f
        if (hypot(x - selectCx, y - selectCy) <= pillHitR) {
            return EmulatorBridge.BTN_SELECT
        }
        if (hypot(x - startCx, y - startCy) <= pillHitR) {
            return EmulatorBridge.BTN_START
        }

        return 0
    }
}
