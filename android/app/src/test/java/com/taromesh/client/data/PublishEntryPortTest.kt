package com.taromesh.client.data

import org.junit.Assert.assertEquals
import org.junit.Test

class PublishEntryPortTest {
    /** GUI 只能让服务器分配入口端口；编辑既有服务必须原样带回，API 仍可显式指定。 */
    @Test
    fun publishFormNeverChangesEntryPort() {
        for (proto in listOf("tcp", "udp", "TCP", "UDP")) {
            assertEquals(0, publishEntryPortForUi(proto, null))
            assertEquals(0, publishEntryPortForUi(proto, 0))
            for (port in listOf(1, 80, 20000, 65535)) {
                assertEquals(port, publishEntryPortForUi(proto, port))
            }
            assertEquals(0, publishEntryPortForUi(proto, -1))
            assertEquals(0, publishEntryPortForUi(proto, 65536))
        }
        for (proto in listOf("http", "https", "ws", "wss", "HTTP")) {
            assertEquals(0, publishEntryPortForUi(proto, 20000))
        }
    }
}
