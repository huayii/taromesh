//! 极简 INI 解析。

use std::collections::BTreeMap;

/// 解析结果：分节 → 键值。
pub type Sections = BTreeMap<String, BTreeMap<String, String>>;

/// 解析 INI 文本。
pub fn parse(text: &str) -> anyhow::Result<Sections> {
    let mut sections: Sections = BTreeMap::new();
    let mut current = String::new();
    for (index, raw) in text.lines().enumerate() {
        let line_number = index + 1;
        // 去掉 BOM（Windows 记事本存 UTF-8 会带）。
        let line = raw.trim().trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[') {
            let Some(name) = name.strip_suffix(']') else {
                anyhow::bail!("第 {line_number} 行：分节头缺少 ']'：{line}");
            };
            current = name.trim().to_owned();
            sections.entry(current.clone()).or_default();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            anyhow::bail!("第 {line_number} 行：不是 key=value：{line}");
        };
        let key = key.trim();
        if key.is_empty() {
            anyhow::bail!("第 {line_number} 行：键名为空");
        }
        let value = strip_inline_comment(value).trim().to_owned();
        sections
            .entry(current.clone())
            .or_default()
            .insert(key.to_owned(), value);
    }
    Ok(sections)
}

/// 去掉行尾注释：只有 `#`/`;` 前是空白（或行首）时才算注释。
fn strip_inline_comment(value: &str) -> &str {
    let bytes = value.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if (*byte == b'#' || *byte == b';')
            && (index == 0 || bytes[index - 1].is_ascii_whitespace())
        {
            return &value[..index];
        }
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sections_keys_and_comments() {
        let text = r#"
# 顶部注释
[Gui]
loglevel=info  # 行尾注释
node_id=

[Service]
signal=ws://198.18.18.5:8081/ws
; 分号也是注释
mode=server
"#;
        let sections = parse(text).expect("解析");
        assert_eq!(sections["Gui"]["loglevel"], "info");
        assert_eq!(sections["Gui"]["node_id"], "");
        assert_eq!(sections["Service"]["signal"], "ws://198.18.18.5:8081/ws");
        assert_eq!(sections["Service"]["mode"], "server");
    }

    /// 值里的 `#` 不是注释（只有前面是空白时才算）——口令、片段都可能带它。
    #[test]
    fn hash_inside_a_value_is_kept() {
        let sections = parse("pw=abc#def\npw2=abc #def\n").expect("解析");
        assert_eq!(sections[""]["pw"], "abc#def");
        assert_eq!(sections[""]["pw2"], "abc");
    }

    /// 语法错误必须带行号报出来，不能静默用默认值。
    #[test]
    fn malformed_lines_are_reported() {
        let error = parse("[Gui]\nnot a pair\n").expect_err("应报错");
        assert!(error.to_string().contains("第 2 行"), "{error}");
        let error = parse("[Gui\n").expect_err("应报错");
        assert!(error.to_string().contains("第 1 行"), "{error}");
    }

    /// BOM 开头也能解析（Windows 记事本存出来的 UTF-8 会带 BOM）。
    #[test]
    fn bom_is_ignored() {
        let sections = parse("\u{feff}[Gui]\nnode_id=a\n").expect("解析");
        assert_eq!(sections["Gui"]["node_id"], "a");
    }
}
