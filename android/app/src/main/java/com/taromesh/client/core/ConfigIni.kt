package com.taromesh.client.core

import java.io.File

/**
 * config.ini 的最小读写工具。
 *
 * 与 iOS 的 ConfigBootstrap 等价：只改指定 `[Section]` 下的 `key=` 行，
 * 保留注释、顺序和其余内容。配置是守护进程与 UI 共用的唯一真源，写回后
 * 需要重启后台服务才会生效（账号切换）。
 */
object ConfigIni {

    /**
     * 读取某段的 `enabled=` 开关；空/缺省视为启用，`0/false/no/off` 视为禁用。
     *
     * 与桌面端 `crates/appconfig` 的解析保持一致：功能入口是否显示以
     * config.ini 为准（关闭后后台模块也不会启动）。
     */
    fun isEnabled(file: File, section: String): Boolean {
        val value = read(file, section, "enabled").trim().lowercase()
        return value !in setOf("0", "false", "no", "off", "disabled")
    }

    /**
     * 读取指定段的指定布尔键；空/缺省取默认值。
     *
     * 与桌面端 `crates/appconfig` 的 `bool_or` 保持一致：`[Publish]
     * show_advanced_protocols` 默认关闭，所以这里默认传 false。
     */
    fun readBool(file: File, section: String, key: String, default: Boolean): Boolean {
        val value = read(file, section, key).trim().lowercase()
        return if (value in setOf("", "0", "false", "no", "off", "disabled")) default else true
    }

    fun read(file: File, section: String, key: String): String {
        if (!file.exists()) return ""
        var inSection = false
        for (raw in file.readLines()) {
            val line = raw.trim()
            if (line.startsWith("[")) {
                inSection = line.lowercase() == "[${section.lowercase()}]"
                continue
            }
            if (inSection && line.startsWith("$key=") && !line.startsWith("##")) {
                return line.substringAfter('=').trim()
            }
        }
        return ""
    }

    /** 写入/替换指定键；不存在则插到该段落首行之后。 */
    fun write(file: File, section: String, key: String, value: String) {
        val lines = if (file.exists()) {
            file.readText().split('\n').toMutableList()
        } else {
            mutableListOf()
        }
        var inSection = false
        var sectionIndex = -1
        var replaced = false
        for (index in lines.indices) {
            val line = lines[index].trim()
            if (line.startsWith("[")) {
                inSection = line.lowercase() == "[${section.lowercase()}]"
                if (inSection) sectionIndex = index
                continue
            }
            if (inSection && line.startsWith("$key=") && !line.startsWith("##")) {
                lines[index] = "$key=$value"
                replaced = true
                break
            }
        }
        if (!replaced) {
            if (sectionIndex >= 0) {
                lines.add(sectionIndex + 1, "$key=$value")
            } else {
                if (lines.isNotEmpty() && lines.last().isNotEmpty()) lines.add("")
                lines.add("[${section}]")
                lines.add("$key=$value")
            }
        }
        file.writeText(lines.joinToString("\n"))
    }
}
