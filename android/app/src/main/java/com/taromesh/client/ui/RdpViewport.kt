package com.taromesh.client.ui

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import kotlin.math.min

/** 远程桌面画布缩放/平移状态；scale=1 时 pan 恒为 0（适应窗口）。 */
internal data class RdpZoomState(
    val scale: Float = 1f,
    val pan: Offset = Offset.Zero,
)

/**
 * 远程桌面画面（类似看图）的纯几何计算：适应窗口、双指缩放锚点、平移边界、
 * 屏幕坐标 → 远端归一化坐标。与 Compose/Android 解耦，方便单测。
 */
internal object RdpViewport {
    const val MAX_SCALE = 4f

    fun fit(viewportWidth: Float, viewportHeight: Float, imageWidth: Float, imageHeight: Float): Rect {
        val scale = min(viewportWidth / imageWidth.coerceAtLeast(1f), viewportHeight / imageHeight.coerceAtLeast(1f))
        val width = imageWidth * scale
        val height = imageHeight * scale
        val left = (viewportWidth - width) / 2f
        val top = (viewportHeight - height) / 2f
        return Rect(left, top, left + width, top + height)
    }

    fun clampPan(
        pan: Offset,
        scale: Float,
        base: Rect,
        viewportWidth: Float,
        viewportHeight: Float,
    ): Offset {
        if (scale <= 1.0001f) return Offset.Zero
        fun axis(value: Float, start: Float, size: Float, viewport: Float): Float {
            val scaled = size * scale
            return if (scaled <= viewport + 0.5f) {
                0f
            } else {
                value.coerceIn(viewport - start - scaled, -start)
            }
        }
        return Offset(
            axis(pan.x, base.left, base.width, viewportWidth),
            axis(pan.y, base.top, base.height, viewportHeight),
        )
    }

    fun panBy(
        state: RdpZoomState,
        delta: Offset,
        base: Rect,
        viewportWidth: Float,
        viewportHeight: Float,
    ): RdpZoomState {
        if (state.scale <= 1.0001f) return RdpZoomState()
        return state.copy(
            pan = clampPan(state.pan + delta, state.scale, base, viewportWidth, viewportHeight),
        )
    }

    /** 以屏幕上的 [focus] 为中心缩放 [factor] 倍，焦点下的远端像素保持不动。 */
    fun zoomAt(
        state: RdpZoomState,
        factor: Float,
        focus: Offset,
        base: Rect,
        viewportWidth: Float,
        viewportHeight: Float,
    ): RdpZoomState {
        val newScale = (state.scale * factor).coerceIn(1f, MAX_SCALE)
        if (newScale <= 1.0001f) return RdpZoomState()
        val imagePoint = Offset(
            (focus.x - base.left - state.pan.x) / state.scale,
            (focus.y - base.top - state.pan.y) / state.scale,
        )
        val rawPan = Offset(
            focus.x - base.left - imagePoint.x * newScale,
            focus.y - base.top - imagePoint.y * newScale,
        )
        return RdpZoomState(
            scale = newScale,
            pan = clampPan(rawPan, newScale, base, viewportWidth, viewportHeight),
        )
    }

    /** 屏幕坐标 → 远端归一化坐标 (0..1)；落在画面外返回 null。 */
    fun normalized(point: Offset, state: RdpZoomState, base: Rect): Offset? {
        val left = base.left + state.pan.x
        val top = base.top + state.pan.y
        val width = base.width * state.scale
        val height = base.height * state.scale
        if (point.x < left || point.x > left + width || point.y < top || point.y > top + height) {
            return null
        }
        return Offset(
            ((point.x - left) / width).coerceIn(0f, 1f),
            ((point.y - top) / height).coerceIn(0f, 1f),
        )
    }
}
