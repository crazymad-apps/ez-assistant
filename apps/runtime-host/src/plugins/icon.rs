//! 插件图标静态格式与安全校验；与企业中心 `icons.ts` 保持同等拒绝规则。

use super::{PackageError, Result};

pub(crate) const ICON_MAX_BYTES: usize = 256 * 1024;

const PNG_MAGIC: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

const FORBIDDEN_SVG_ELEMENTS: &[&str] = &[
    "script",
    "foreignobject",
    "iframe",
    "object",
    "embed",
    "applet",
    "base",
    "meta",
    "link",
    "audio",
    "video",
    "canvas",
    "form",
    "input",
    "button",
    "textarea",
    "select",
    "animate",
    "animatetransform",
    "animatemotion",
    "set",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum IconFormat {
    Png,
    Webp,
    Svg,
}

/// 根据路径扩展名识别受支持的图标格式（仅允许 `.png` / `.webp` / `.svg`）。
pub(crate) fn icon_format(path: &str) -> Option<IconFormat> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".png") {
        Some(IconFormat::Png)
    } else if lower.ends_with(".webp") {
        Some(IconFormat::Webp)
    } else if lower.ends_with(".svg") {
        Some(IconFormat::Svg)
    } else {
        None
    }
}

/// 校验插件图标扩展名、体积上限、位图魔数或 SVG 静态安全规则。
pub(crate) fn validate_icon(path: &str, bytes: &[u8]) -> Result<IconFormat> {
    let format = icon_format(path).ok_or(PackageError::Invalid)?;
    if bytes.is_empty() {
        return Err(PackageError::Invalid);
    }
    if bytes.len() > ICON_MAX_BYTES {
        return Err(PackageError::TooLarge);
    }
    match format {
        IconFormat::Png => {
            if bytes.len() < PNG_MAGIC.len() || bytes[..PNG_MAGIC.len()] != PNG_MAGIC {
                return Err(PackageError::Invalid);
            }
        }
        IconFormat::Webp => {
            if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
                return Err(PackageError::Invalid);
            }
        }
        IconFormat::Svg => validate_svg(bytes)?,
    }
    Ok(format)
}

fn validate_svg(bytes: &[u8]) -> Result<()> {
    if bytes.contains(&0) {
        return Err(PackageError::Invalid);
    }
    let raw = std::str::from_utf8(bytes).map_err(|_| PackageError::Invalid)?;
    if has_forbidden_declaration(raw) || !has_svg_root(raw) {
        return Err(PackageError::Invalid);
    }
    let decoded = decode_xml_entities(raw);
    for text in [raw, decoded.as_str()] {
        if has_forbidden_element(text)
            || has_event_attribute(text)
            || has_forbidden_css_construct(text)
            || has_unsafe_reference_attribute(text)
            || has_unsafe_css_url(text)
        {
            return Err(PackageError::Invalid);
        }
    }
    let collapsed: String = decoded
        .chars()
        .filter(|ch| (*ch as u32) > 0x20)
        .collect::<String>()
        .to_ascii_lowercase();
    let decoded_lower = decoded.to_ascii_lowercase();
    for proto in ["javascript:", "vbscript:", "data:"] {
        if has_protocol_token(&decoded_lower, proto) || collapsed.contains(proto) {
            return Err(PackageError::Invalid);
        }
    }
    Ok(())
}

fn has_svg_root(text: &str) -> bool {
    let mut cursor = text.strip_prefix('\u{feff}').unwrap_or(text);
    loop {
        cursor = cursor.trim_start();
        if let Some(rest) = cursor.strip_prefix("<?xml") {
            let Some(end) = rest.find("?>") else {
                return false;
            };
            cursor = &rest[end + 2..];
            continue;
        }
        if let Some(rest) = cursor.strip_prefix("<!--") {
            let Some(end) = rest.find("-->") else {
                return false;
            };
            cursor = &rest[end + 3..];
            continue;
        }
        break;
    }
    let lower = cursor.to_ascii_lowercase();
    let starts_with_svg = lower.starts_with("<svg")
        && lower
            .as_bytes()
            .get(4)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/');
    if !starts_with_svg {
        return false;
    }
    // 检查存在合法闭合标签 `</svg>`（允许闭合标签名后有空白）。
    let mut rest = lower.as_str();
    while let Some(pos) = rest.find("</svg") {
        let after = &rest[pos + 5..];
        if after.trim_start().starts_with('>') {
            return true;
        }
        rest = after;
    }
    false
}

fn has_forbidden_declaration(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'<' && bytes[i + 1] == b'!' {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let tail = &bytes[j..];
            for kw in [b"doctype".as_slice(), b"entity", b"element", b"attlist"] {
                if let Some(after) = tail.strip_prefix(kw)
                    && after.first().is_none_or(|b| !is_ident_byte(*b))
                {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn has_forbidden_element(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let start = j;
            while j < bytes.len() && (is_ident_byte(bytes[j]) || bytes[j] == b':') {
                j += 1;
            }
            if j > start {
                let raw_name = &lower[start..j];
                let local = raw_name.rsplit(':').next().unwrap_or(raw_name);
                if FORBIDDEN_SVG_ELEMENTS.contains(&local) {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn has_event_attribute(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i + 2 < bytes.len() {
        let boundary = i == 0 || bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b'/';
        if boundary && bytes[i] == b'o' && bytes[i + 1] == b'n' {
            let mut j = i + 2;
            while j < bytes.len() && is_ident_byte(bytes[j]) {
                j += 1;
            }
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn has_forbidden_css_construct(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(pos) = rest.find("@import") {
        let after = &rest[pos + 7..];
        if after.as_bytes().first().is_none_or(|b| !is_ident_byte(*b)) {
            return true;
        }
        rest = after;
    }
    let mut rest = lower.as_str();
    while let Some(pos) = rest.find("expression") {
        let before_ok = pos == 0 || !is_ident_byte(rest.as_bytes()[pos - 1]);
        let after = &rest[pos + 10..];
        if before_ok && after.trim_start().starts_with('(') {
            return true;
        }
        rest = after;
    }
    false
}

fn has_protocol_token(lower: &str, proto: &str) -> bool {
    let name = proto.trim_end_matches(':');
    let mut rest = lower;
    while let Some(pos) = rest.find(name) {
        let before_ok = pos == 0 || !is_ident_byte(rest.as_bytes()[pos - 1]);
        let after = &rest[pos + name.len()..];
        if before_ok && after.trim_start().starts_with(':') {
            return true;
        }
        rest = after;
    }
    false
}

fn has_unsafe_reference_attribute(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let boundary = i == 0 || bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b'/';
        if boundary && bytes[i].is_ascii_alphabetic() {
            let start = i;
            let mut j = i;
            while j < bytes.len() && (is_ident_byte(bytes[j]) || bytes[j] == b':') {
                j += 1;
            }
            let attr = &lower[start..j];
            let local = attr.rsplit(':').next().unwrap_or(attr);
            if local == "href" || local == "src" {
                let mut k = j;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k < bytes.len() && bytes[k] == b'=' {
                    k += 1;
                    while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    let value = if k < bytes.len() && (bytes[k] == b'"' || bytes[k] == b'\'') {
                        let quote = bytes[k];
                        let val_start = k + 1;
                        let Some(rel_end) = bytes[val_start..].iter().position(|b| *b == quote)
                        else {
                            return true;
                        };
                        text.get(val_start..val_start + rel_end)
                    } else {
                        let val_start = k;
                        let mut end = val_start;
                        while end < bytes.len()
                            && !bytes[end].is_ascii_whitespace()
                            && bytes[end] != b'>'
                        {
                            end += 1;
                        }
                        text.get(val_start..end)
                    };
                    if value.is_none_or(|v| !v.trim().starts_with('#')) {
                        return true;
                    }
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }
    false
}

fn has_unsafe_css_url(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0;
    while i + 3 < bytes.len() {
        let before_ok = i == 0 || !is_ident_byte(bytes[i - 1]);
        if before_ok && &bytes[i..i + 3] == b"url" {
            let mut j = i + 3;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'(' {
                let mut k = j + 1;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                let value = if k < bytes.len() && (bytes[k] == b'"' || bytes[k] == b'\'') {
                    let quote = bytes[k];
                    let val_start = k + 1;
                    let Some(rel_end) = bytes[val_start..].iter().position(|b| *b == quote) else {
                        return true;
                    };
                    text.get(val_start..val_start + rel_end)
                } else {
                    let val_start = k;
                    let Some(rel_end) = bytes[val_start..].iter().position(|b| *b == b')') else {
                        return true;
                    };
                    text.get(val_start..val_start + rel_end)
                };
                if value.is_none_or(|v| !v.trim().starts_with('#')) {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn decode_xml_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        let Some(semi) = after_amp.find(';') else {
            out.push('&');
            rest = after_amp;
            continue;
        };
        let entity = &after_amp[..semi];
        let decoded = if let Some(hex) = entity
            .strip_prefix("#x")
            .or_else(|| entity.strip_prefix("#X"))
        {
            u32::from_str_radix(hex, 16)
                .ok()
                .filter(|code| *code > 0)
                .and_then(char::from_u32)
        } else if let Some(dec) = entity.strip_prefix('#') {
            dec.parse::<u32>()
                .ok()
                .filter(|code| *code > 0)
                .and_then(char::from_u32)
        } else {
            match entity.to_ascii_lowercase().as_str() {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "colon" => Some(':'),
                "tab" => Some('\t'),
                "newline" => Some('\n'),
                _ => None,
            }
        };
        if let Some(ch) = decoded {
            out.push(ch);
            rest = &after_amp[semi + 1..];
        } else {
            out.push('&');
            rest = after_amp;
        }
    }
    out.push_str(rest);
    out
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}
