package com.taromesh.client.core

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** 版本比较 / 强制更新判定回归测试（规则与 Rust `version_compare` 一致）。 */
class UpdateManagerTest {
    @Test
    fun compareVersionsMatchesRustRules() {
        assertEquals(0, UpdateManager.compareVersions("0.1.2", "0.1.2"))
        assertEquals(-1, UpdateManager.compareVersions("0.1.2", "0.1.3"))
        assertEquals(1, UpdateManager.compareVersions("0.2.0", "0.1.9"))
        assertEquals(1, UpdateManager.compareVersions("1.0.0", "1.0.0-rc.1"))
        assertEquals(-1, UpdateManager.compareVersions("1.0.0-rc.1", "1.0.0-rc.2"))
        assertEquals(0, UpdateManager.compareVersions("0.1.2+build5", "0.1.2"))
    }

    @Test
    fun mandatoryUpdateFollowsMinVersion() {
        assertTrue(UpdateManager.isMandatoryVersion("0.1.2", "0.1.3"))
        assertFalse(UpdateManager.isMandatoryVersion("0.1.2", "0.1.2"))
        assertFalse(UpdateManager.isMandatoryVersion("0.1.2", ""))
        assertFalse(UpdateManager.isMandatoryVersion("0.1.2", null))

        // 属性化：覆盖多组当前/最低版本组合。
        val cases = listOf(
            "0.1.1" to "0.1.2",
            "0.1.2" to "0.2.0",
            "1.9.9" to "2.0.0",
            "0.1.2" to "0.1.1",
            "0.2.0" to "0.1.9",
        )
        for ((current, min) in cases) {
            assertEquals(
                UpdateManager.compareVersions(current, min) < 0,
                UpdateManager.isMandatoryVersion(current, min),
            )
        }
    }
}
