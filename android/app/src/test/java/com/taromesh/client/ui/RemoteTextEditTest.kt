package com.taromesh.client.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class RemoteTextEditTest {
    @Test fun appends_only_the_new_suffix() {
        assertEquals(
            listOf(RemoteTextEdit.Insert("mo")),
            remoteTextEdits("Hello ", "Hello mo"),
        )
    }

    @Test fun deletes_backspaces_for_removed_text() {
        assertEquals(
            listOf(RemoteTextEdit.Backspace, RemoteTextEdit.Backspace),
            remoteTextEdits("abc", "a"),
        )
    }

    @Test fun replaces_middle_by_backspacing_to_prefix_then_inserting_rest() {
        assertEquals(
            listOf(
                RemoteTextEdit.Backspace,
                RemoteTextEdit.Backspace,
                RemoteTextEdit.Backspace,
                RemoteTextEdit.Insert("XY"),
            ),
            remoteTextEdits("a123", "aXY"),
        )
    }

    @Test fun identical_text_is_noop() {
        assertEquals(emptyList<RemoteTextEdit>(), remoteTextEdits("你好", "你好"))
    }
}
