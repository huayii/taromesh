package com.taromesh.client.ui

import androidx.compose.ui.geometry.Offset
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class RdpViewportTest {
    @Test
    fun fitRect_preservesAspectAndCenters_forManySizes() {
        for (vw in listOf(320f, 720f, 1080f, 1600f)) {
            for (vh in listOf(480f, 800f, 1920f, 2560f)) {
                for (iw in listOf(800, 1280, 1920)) {
                    for (ih in listOf(600, 720, 1080)) {
                        val rect = RdpViewport.fit(vw, vh, iw.toFloat(), ih.toFloat())
                        assertEquals(iw.toFloat() / ih.toFloat(), rect.width / rect.height, 0.001f)
                        assertTrue(rect.width <= vw + 0.01f && rect.height <= vh + 0.01f)
                        assertEquals(vw / 2f, rect.center.x, 0.01f)
                        assertEquals(vh / 2f, rect.center.y, 0.01f)
                        assertTrue(rect.width >= vw - 0.02f || rect.height >= vh - 0.02f)
                    }
                }
            }
        }
    }

    @Test
    fun normalized_mapsCornersToZeroAndOne() {
        val base = RdpViewport.fit(1000f, 800f, 1600f, 900f)
        val state = RdpZoomState()
        val topLeft = RdpViewport.normalized(Offset(base.left, base.top), state, base)
        val bottomRight = RdpViewport.normalized(Offset(base.right, base.bottom), state, base)
        assertNotNull(topLeft)
        assertNotNull(bottomRight)
        assertEquals(0f, topLeft!!.x, 0.001f)
        assertEquals(0f, topLeft.y, 0.001f)
        assertEquals(1f, bottomRight!!.x, 0.001f)
        assertEquals(1f, bottomRight.y, 0.001f)
        assertNull(RdpViewport.normalized(Offset(base.left - 5f, base.top), state, base))
    }

    @Test
    fun zoomAt_keepsFocusPointStationary() {
        // 竖屏画面按高度适配：高度方向已铺满视口，放大时焦点纵坐标可保持不动。
        val base = RdpViewport.fit(1000f, 800f, 900f, 1600f)
        val focus = Offset(500f, 430f)
        var state = RdpZoomState()
        val before = RdpViewport.normalized(focus, state, base)!!
        for (factor in listOf(1.2f, 1.5f, 0.8f, 1.7f)) {
            state = RdpViewport.zoomAt(state, factor, focus, base, 1000f, 800f)
            val after = RdpViewport.normalized(focus, state, base)!!
            assertEquals(before.y, after.y, 0.005f)
            assertTrue(state.scale in 1f..RdpViewport.MAX_SCALE)
        }
    }

    @Test
    fun pan_isClampedInsideImage_andZeroWhenUnzoomed() {
        val base = RdpViewport.fit(1000f, 800f, 900f, 1600f)
        val unzoomed = RdpViewport.panBy(RdpZoomState(), Offset(50f, 50f), base, 1000f, 800f)
        assertEquals(Offset.Zero, unzoomed.pan)
        val zoomed = RdpZoomState(scale = 2.5f)
        val farLeft = RdpViewport.panBy(zoomed, Offset(99999f, 99999f), base, 1000f, 800f)
        assertEquals(-base.left, farLeft.pan.x, 0.01f)
        val farRight = RdpViewport.panBy(zoomed, Offset(-99999f, -99999f), base, 1000f, 800f)
        val scaledW = base.width * zoomed.scale
        assertEquals(1000f - base.left - scaledW, farRight.pan.x, 0.01f)
    }
}
