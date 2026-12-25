package com.taromesh.client.rdp

import org.junit.Assert.assertEquals
import org.junit.Test

class RdpVideoProfileTest {
    @Test fun originalResolutionKeepsHostQualityAndFps() {
        assertEquals(
            RdpVideoProfile(maxWidth = 0, quality = 82, fps = 24),
            rdpVideoProfile(maxWidth = 0, hostQuality = 82, hostFps = 24),
        )
    }

    @Test fun manualResolutionOnlyChangesMaxWidth() {
        assertEquals(
            RdpVideoProfile(maxWidth = 1920, quality = 82, fps = 24),
            rdpVideoProfile(maxWidth = 1920, hostQuality = 82, hostFps = 24),
        )
    }

    @Test fun missingHostProfileFallsBackAndValuesAreClamped() {
        assertEquals(
            RdpVideoProfile(maxWidth = 7680, quality = 70, fps = 12),
            rdpVideoProfile(maxWidth = 99999, hostQuality = 0, hostFps = 0),
        )
        assertEquals(
            RdpVideoProfile(maxWidth = 1600, quality = 100, fps = 60),
            rdpVideoProfile(maxWidth = 1600, hostQuality = 200, hostFps = 999),
        )
        assertEquals(
            RdpVideoProfile(maxWidth = 0, quality = 70, fps = 12),
            rdpVideoProfile(maxWidth = -1, hostQuality = -5, hostFps = -5),
        )
    }
}
