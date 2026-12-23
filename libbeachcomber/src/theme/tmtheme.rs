//! Pure-Rust, malformed-input-safe TextMate (`.tmTheme`) XML plist importer.
//!
//! Extracts global `background`, `foreground`, `selection`, and `lineHighlight`
//! colours plus standard TextMate scopes (`string`, `constant.numeric`,
//! `constant.language`, `keyword`, `comment`, `invalid` / `markup.deleted`,
//! `markup.inserted`, `markup.changed`, `entity.name.function` /
//! `support.function`) into a canonical [`ThemeSpec`], inferring
//! [`Appearance::Light`] vs [`Appearance::Dark`] from background luminance.

use crate::term::Colour;
use crate::theme::importer::ThemeImporter;
use crate::theme::{
    Appearance, ColorToken, ThemeFg, ThemeJson, ThemeLog, ThemeMeta, ThemePills, ThemeSpec,
    ThemeSurface, blend_rgb, is_light_rgb,
};

const MAX_PLIST_DEPTH: usize = 32;

/// Importer for TextMate / `bat` XML plist themes (`*.tmTheme`).
#[derive(Debug, Default, Clone, Copy)]
pub struct TmThemeImporter;

impl ThemeImporter for TmThemeImporter {
    fn id(&self) -> &'static str {
        "tmtheme"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["tmtheme"]
    }

    fn parse(&self, name_hint: &str, content: &str) -> Result<ThemeSpec, String> {
        let root = parse_plist_root(content)?;
        let PlistValue::Dict(entries) = root else {
            return Err("tmTheme root plist element must be a <dict>".to_string());
        };

        let meta_name = dict_get_str(&entries, "name")
            .map(str::to_string)
            .or_else(|| (!name_hint.is_empty()).then(|| name_hint.to_string()));
        let author = dict_get_str(&entries, "author").map(str::to_string);
        let description = dict_get_str(&entries, "comment")
            .or_else(|| dict_get_str(&entries, "description"))
            .map(str::to_string);

        let settings = match dict_get(&entries, "settings") {
            Some(PlistValue::Array(items)) => items,
            _ => return Err("tmTheme is missing a <key>settings</key> <array>".to_string()),
        };

        let mut background: Option<(u8, u8, u8)> = None;
        let mut foreground: Option<(u8, u8, u8)> = None;
        let mut selection_raw: Option<String> = None;
        let mut line_highlight_raw: Option<String> = None;

        // First pass: extract global settings (entry with no/empty `scope`).
        for item in settings {
            let PlistValue::Dict(rule) = item else {
                continue;
            };
            let has_scope = dict_get_str(rule, "scope")
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);
            if has_scope {
                continue;
            }
            if let Some(PlistValue::Dict(global)) = dict_get(rule, "settings") {
                if background.is_none() {
                    background =
                        dict_get_str(global, "background").and_then(|h| parse_tm_hex(h, None));
                }
                if foreground.is_none() {
                    foreground = dict_get_str(global, "foreground")
                        .and_then(|h| parse_tm_hex(h, background));
                }
                if selection_raw.is_none() {
                    selection_raw = dict_get_str(global, "selection").map(str::to_string);
                }
                if line_highlight_raw.is_none() {
                    line_highlight_raw = dict_get_str(global, "lineHighlight").map(str::to_string);
                }
            }
        }

        let selection = selection_raw
            .as_deref()
            .and_then(|h| parse_tm_hex(h, background));
        let line_highlight = line_highlight_raw
            .as_deref()
            .and_then(|h| parse_tm_hex(h, background));

        // Second pass: collect scoped foreground colours (exact match beats prefix match).
        let mut scopes = ScopePalette::default();
        for item in settings {
            let PlistValue::Dict(rule) = item else {
                continue;
            };
            let Some(scope_str) = dict_get_str(rule, "scope") else {
                continue;
            };
            let Some(PlistValue::Dict(rule_settings)) = dict_get(rule, "settings") else {
                continue;
            };
            let Some(fg_rgb) =
                dict_get_str(rule_settings, "foreground").and_then(|h| parse_tm_hex(h, background))
            else {
                continue;
            };

            for selector in scope_str
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                scopes.consider(selector, fg_rgb);
            }
        }

        let appearance = background.map(|(r, g, b)| {
            if is_light_rgb(r, g, b) {
                Appearance::Light
            } else {
                Appearance::Dark
            }
        });
        let light = appearance == Some(Appearance::Light);

        let rgb_tok = |(r, g, b): (u8, u8, u8)| ColorToken::Color(Colour::Rgb(r, g, b));

        let accent = scopes
            .function
            .val()
            .or_else(|| scopes.keyword.val())
            .or_else(|| scopes.string.val());
        let template = scopes.keyword.val().or_else(|| scopes.number.val());
        let active = scopes.inserted.val().or_else(|| scopes.string.val());
        let warn = scopes.changed.val().or_else(|| scopes.number.val());
        let error = scopes
            .invalid
            .val()
            .or_else(|| scopes.deleted.val())
            .or_else(|| scopes.keyword.val());
        let tainted = scopes.number.val().or_else(|| scopes.changed.val());
        let comment = scopes.comment.val();

        let lift_tint = if light { (40, 60, 90) } else { (140, 160, 200) };
        let header_surf =
            background.map(|bg| blend_rgb(bg, lift_tint, if light { 0.08 } else { 0.12 }));
        let subtree_surf =
            background.map(|bg| blend_rgb(bg, lift_tint, if light { 0.04 } else { 0.06 }));
        let error_surf = background
            .zip(error)
            .map(|(bg, err)| blend_rgb(bg, err, if light { 0.12 } else { 0.16 }));
        let stripe_surf = line_highlight.or_else(|| {
            background.map(|bg| blend_rgb(bg, lift_tint, if light { 0.04 } else { 0.05 }))
        });

        Ok(ThemeSpec {
            meta: ThemeMeta {
                name: meta_name,
                author,
                appearance,
                description,
            },
            fg: ThemeFg {
                text: foreground.map(rgb_tok),
                muted: comment.map(rgb_tok),
                accent: accent.map(rgb_tok),
                product: accent.map(rgb_tok),
                facet: accent.map(rgb_tok),
                template: template.map(rgb_tok),
                active: active.map(rgb_tok),
                warn: warn.map(rgb_tok),
                error: error.map(rgb_tok),
                tainted: tainted.map(rgb_tok),
            },
            json: ThemeJson {
                key: comment.map(rgb_tok),
                string: scopes.string.val().map(rgb_tok),
                number: scopes.number.val().map(rgb_tok),
                literal: scopes
                    .constant_lang
                    .val()
                    .or_else(|| scopes.keyword.val())
                    .map(rgb_tok),
            },
            log: ThemeLog {
                fatal: error.map(rgb_tok),
                error: error.map(rgb_tok),
                warn: warn.map(rgb_tok),
                info: accent.map(rgb_tok),
                debug: comment.map(rgb_tok),
            },
            surface: ThemeSurface {
                header: header_surf.map(rgb_tok),
                selected: selection.map(rgb_tok),
                subtree: subtree_surf.map(rgb_tok),
                error: error_surf.map(rgb_tok),
                stripe: stripe_surf.map(rgb_tok),
            },
            pill: ThemePills::default(),
        })
    }
}

#[derive(Default)]
struct ScopeSlot {
    exact: Option<(u8, u8, u8)>,
    prefix: Option<(u8, u8, u8)>,
}

impl ScopeSlot {
    fn record(&mut self, selector: &str, target: &str, rgb: (u8, u8, u8)) {
        if selector == target {
            if self.exact.is_none() {
                self.exact = Some(rgb);
            }
        } else if selector
            .strip_prefix(target)
            .is_some_and(|rest| rest.starts_with('.'))
            && self.prefix.is_none()
        {
            self.prefix = Some(rgb);
        }
    }

    fn val(&self) -> Option<(u8, u8, u8)> {
        self.exact.or(self.prefix)
    }
}

#[derive(Default)]
struct ScopePalette {
    comment: ScopeSlot,
    string: ScopeSlot,
    number: ScopeSlot,
    constant_lang: ScopeSlot,
    keyword: ScopeSlot,
    function: ScopeSlot,
    invalid: ScopeSlot,
    deleted: ScopeSlot,
    inserted: ScopeSlot,
    changed: ScopeSlot,
}

impl ScopePalette {
    fn consider(&mut self, selector: &str, rgb: (u8, u8, u8)) {
        // Ignore compound descendant selectors with spaces if we want top-level matches,
        // or inspect the last token in a descendant selector.
        let leaf = selector.split_whitespace().last().unwrap_or(selector);
        self.comment.record(leaf, "comment", rgb);
        self.string.record(leaf, "string", rgb);
        self.number.record(leaf, "constant.numeric", rgb);
        self.constant_lang.record(leaf, "constant.language", rgb);
        self.keyword.record(leaf, "keyword", rgb);
        self.function.record(leaf, "entity.name.function", rgb);
        self.function.record(leaf, "support.function", rgb);
        self.invalid.record(leaf, "invalid", rgb);
        self.deleted.record(leaf, "markup.deleted", rgb);
        self.inserted.record(leaf, "markup.inserted", rgb);
        self.changed.record(leaf, "markup.changed", rgb);
    }
}

/// Parse `#RGB`, `#RRGGBB`, or `#RRGGBBAA` (blending alpha against `bg` when present).
fn parse_tm_hex(raw: &str, bg: Option<(u8, u8, u8)>) -> Option<(u8, u8, u8)> {
    let hex = raw.trim().strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        3 => {
            let expand = |i: usize| -> Option<u8> {
                let v = u8::from_str_radix(&hex[i..i + 1], 16).ok()?;
                Some(v * 0x11)
            };
            Some((expand(0)?, expand(1)?, expand(2)?))
        }
        6 => {
            let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
            Some((byte(0)?, byte(2)?, byte(4)?))
        }
        8 => {
            let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
            let fg = (byte(0)?, byte(2)?, byte(4)?);
            let alpha = f32::from(byte(6)?) / 255.0;
            Some(match bg {
                Some(base) => blend_rgb(base, fg, alpha),
                None => fg,
            })
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Minimal, bounded-depth XML plist parser (zero external dependencies)
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum PlistValue {
    Dict(Vec<(String, PlistValue)>),
    Array(Vec<PlistValue>),
    String(String),
    Other,
}

fn dict_get<'a>(entries: &'a [(String, PlistValue)], key: &str) -> Option<&'a PlistValue> {
    entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn dict_get_str<'a>(entries: &'a [(String, PlistValue)], key: &str) -> Option<&'a str> {
    match dict_get(entries, key) {
        Some(PlistValue::String(s)) => Some(s.as_str()),
        _ => None,
    }
}

struct XmlCursor<'a> {
    src: &'a str,
    pos: usize,
}

#[derive(Debug)]
enum Token<'a> {
    Open(&'a str),
    SelfClosing(&'a str),
    Close(&'a str),
}

impl<'a> XmlCursor<'a> {
    fn new(src: &'a str) -> Self {
        // Strip optional UTF-8 BOM.
        let src = src.strip_prefix('\u{feff}').unwrap_or(src);
        Self { src, pos: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn skip_ws_and_misc(&mut self) -> Result<(), String> {
        loop {
            let trimmed_len = self.rest().len() - self.rest().trim_start().len();
            self.pos += trimmed_len;
            let rest = self.rest();
            if rest.starts_with("<!--") {
                let end = rest
                    .find("-->")
                    .ok_or_else(|| "unterminated XML comment".to_string())?;
                self.pos += end + 3;
            } else if rest.starts_with("<?") {
                let end = rest
                    .find("?>")
                    .ok_or_else(|| "unterminated XML processing instruction".to_string())?;
                self.pos += end + 2;
            } else if rest.starts_with("<!") {
                // DOCTYPE or CDATA-like declaration; scan to matching '>'.
                let end = rest
                    .find('>')
                    .ok_or_else(|| "unterminated XML declaration".to_string())?;
                self.pos += end + 1;
            } else {
                return Ok(());
            }
        }
    }

    fn next_tag(&mut self) -> Result<Option<Token<'a>>, String> {
        self.skip_ws_and_misc()?;
        let rest = self.rest();
        if rest.is_empty() {
            return Ok(None);
        }
        if !rest.starts_with('<') {
            return Err("expected '<' in XML plist".to_string());
        }
        let close_offset = find_tag_end(rest).ok_or_else(|| "unterminated XML tag".to_string())?;
        let inner = &rest[1..close_offset];
        self.pos += close_offset + 1;

        let inner_trimmed = inner.trim();
        if inner_trimmed.is_empty() {
            return Err("empty XML tag '<>'".to_string());
        }

        if let Some(name) = inner_trimmed.strip_prefix('/') {
            let name = name.trim();
            if name.is_empty() {
                return Err("empty closing XML tag".to_string());
            }
            return Ok(Some(Token::Close(name)));
        }

        let (self_closing, body) = match inner_trimmed.strip_suffix('/') {
            Some(b) => (true, b.trim()),
            None => (false, inner_trimmed),
        };
        let name = body
            .split(|c: char| c.is_ascii_whitespace())
            .next()
            .unwrap_or("");
        if name.is_empty() {
            return Err("missing XML tag name".to_string());
        }

        if self_closing {
            Ok(Some(Token::SelfClosing(name)))
        } else {
            Ok(Some(Token::Open(name)))
        }
    }

    /// Read text content up to the matching closing tag `</tag_name>`.
    fn read_text_until_close(&mut self, tag_name: &str) -> Result<String, String> {
        let mut out = String::new();
        loop {
            let rest = self.rest();
            let Some(lt) = rest.find('<') else {
                return Err(format!("unclosed <{tag_name}> tag"));
            };
            out.push_str(&rest[..lt]);
            self.pos += lt;

            let after_lt = self.rest();
            if after_lt.starts_with("<!--") {
                let end = after_lt
                    .find("-->")
                    .ok_or_else(|| "unterminated XML comment".to_string())?;
                self.pos += end + 3;
                continue;
            }
            if after_lt.starts_with("<![CDATA[") {
                let end = after_lt
                    .find("]]>")
                    .ok_or_else(|| "unterminated CDATA section".to_string())?;
                out.push_str(&after_lt[9..end]);
                self.pos += end + 3;
                continue;
            }

            let close_offset =
                find_tag_end(after_lt).ok_or_else(|| "unterminated closing tag".to_string())?;
            let inner = after_lt[1..close_offset].trim();
            self.pos += close_offset + 1;
            if let Some(closing) = inner.strip_prefix('/')
                && closing.trim() == tag_name
            {
                return Ok(unescape_xml(&out));
            }
            return Err(format!("expected </{tag_name}>, found <{inner}>"));
        }
    }
}

/// Find the closing `>` of a tag while respecting quoted attribute values.
fn find_tag_end(tag: &str) -> Option<usize> {
    let mut quote: Option<u8> = None;
    for (i, &b) in tag.as_bytes().iter().enumerate().skip(1) {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
    }
    None
}

fn unescape_xml(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        let Some(semi) = rest.find(';') else {
            out.push('&');
            break;
        };
        let entity = &rest[..semi];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                if let Some(ch) = u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
                {
                    out.push(ch);
                } else {
                    out.push('&');
                    out.push_str(entity);
                    out.push(';');
                }
            }
            _ if entity.starts_with('#') => {
                if let Some(ch) = entity[1..].parse::<u32>().ok().and_then(char::from_u32) {
                    out.push(ch);
                } else {
                    out.push('&');
                    out.push_str(entity);
                    out.push(';');
                }
            }
            _ => {
                out.push('&');
                out.push_str(entity);
                out.push(';');
            }
        }
        rest = &rest[semi + 1..];
    }
    out.push_str(rest);
    out
}

fn parse_plist_root(content: &str) -> Result<PlistValue, String> {
    let mut cur = XmlCursor::new(content);
    let first = cur
        .next_tag()?
        .ok_or_else(|| "empty tmTheme file".to_string())?;
    let val = match first {
        Token::Open("plist") => {
            let next = cur
                .next_tag()?
                .ok_or_else(|| "empty <plist> element".to_string())?;
            let v = parse_value(&mut cur, next, 0)?;
            // Consume closing </plist> if present (validate well-formedness).
            match cur.next_tag()? {
                Some(Token::Close("plist")) => v,
                other => return Err(format!("expected </plist>, found {other:?}")),
            }
        }
        other => parse_value(&mut cur, other, 0)?,
    };
    Ok(val)
}

fn parse_value<'a>(
    cur: &mut XmlCursor<'a>,
    tok: Token<'a>,
    depth: usize,
) -> Result<PlistValue, String> {
    if depth > MAX_PLIST_DEPTH {
        return Err("tmTheme plist nesting depth exceeded".to_string());
    }
    match tok {
        Token::SelfClosing("dict") => Ok(PlistValue::Dict(Vec::new())),
        Token::SelfClosing("array") => Ok(PlistValue::Array(Vec::new())),
        Token::SelfClosing("string") => Ok(PlistValue::String(String::new())),
        Token::SelfClosing(_) => Ok(PlistValue::Other),
        Token::Open("dict") => {
            let mut entries = Vec::new();
            loop {
                match cur.next_tag()? {
                    Some(Token::Close("dict")) => return Ok(PlistValue::Dict(entries)),
                    Some(Token::Open("key")) => {
                        let key = cur.read_text_until_close("key")?;
                        let val_tok = cur
                            .next_tag()?
                            .ok_or_else(|| format!("missing value for plist key {key:?}"))?;
                        let val = parse_value(cur, val_tok, depth + 1)?;
                        entries.push((key, val));
                    }
                    Some(Token::SelfClosing("key")) => {
                        let val_tok = cur
                            .next_tag()?
                            .ok_or_else(|| "missing value for empty plist key".to_string())?;
                        let val = parse_value(cur, val_tok, depth + 1)?;
                        entries.push((String::new(), val));
                    }
                    Some(other) => {
                        return Err(format!("unexpected tag {other:?} inside <dict>"));
                    }
                    None => return Err("unclosed <dict> in tmTheme".to_string()),
                }
            }
        }
        Token::Open("array") => {
            let mut items = Vec::new();
            loop {
                match cur.next_tag()? {
                    Some(Token::Close("array")) => return Ok(PlistValue::Array(items)),
                    Some(other) => items.push(parse_value(cur, other, depth + 1)?),
                    None => return Err("unclosed <array> in tmTheme".to_string()),
                }
            }
        }
        Token::Open("string") => Ok(PlistValue::String(cur.read_text_until_close("string")?)),
        Token::Open(other @ ("integer" | "real" | "data" | "date" | "true" | "false")) => {
            let _ = cur.read_text_until_close(other)?;
            Ok(PlistValue::Other)
        }
        Token::Open(other) => Err(format!("unexpected plist element <{other}>")),
        Token::Close(name) => Err(format!("unexpected closing tag </{name}>")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONOKAI_TMTHEME: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple Computer//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>name</key>
  <string>Monokai</string>
  <key>author</key>
  <string>Wimer Hazenberg</string>
  <key>settings</key>
  <array>
    <dict>
      <key>settings</key>
      <dict>
        <key>background</key>
        <string>#272822</string>
        <key>foreground</key>
        <string>#F8F8F2</string>
        <key>selection</key>
        <string>#49483E</string>
        <key>lineHighlight</key>
        <string>#3E3D32</string>
      </dict>
    </dict>
    <dict>
      <key>name</key>
      <string>Comment</string>
      <key>scope</key>
      <string>comment</string>
      <key>settings</key>
      <dict>
        <key>foreground</key>
        <string>#75715E</string>
      </dict>
    </dict>
    <dict>
      <key>name</key>
      <string>String</string>
      <key>scope</key>
      <string>string</string>
      <key>settings</key>
      <dict>
        <key>foreground</key>
        <string>#E6DB74</string>
      </dict>
    </dict>
    <dict>
      <key>name</key>
      <string>Number</string>
      <key>scope</key>
      <string>constant.numeric</string>
      <key>settings</key>
      <dict>
        <key>foreground</key>
        <string>#AE81FF</string>
      </dict>
    </dict>
    <dict>
      <key>name</key>
      <string>Keyword</string>
      <key>scope</key>
      <string>keyword</string>
      <key>settings</key>
      <dict>
        <key>foreground</key>
        <string>#F92672</string>
      </dict>
    </dict>
    <dict>
      <key>name</key>
      <string>Function name</string>
      <key>scope</key>
      <string>entity.name.function</string>
      <key>settings</key>
      <dict>
        <key>foreground</key>
        <string>#A6E22E</string>
      </dict>
    </dict>
    <dict>
      <key>name</key>
      <string>Diff inserted</string>
      <key>scope</key>
      <string>markup.inserted</string>
      <key>settings</key>
      <dict>
        <key>foreground</key>
        <string>#A6E22E</string>
      </dict>
    </dict>
    <dict>
      <key>name</key>
      <string>Diff changed</string>
      <key>scope</key>
      <string>markup.changed</string>
      <key>settings</key>
      <dict>
        <key>foreground</key>
        <string>#E6DB74</string>
      </dict>
    </dict>
    <dict>
      <key>name</key>
      <string>Invalid</string>
      <key>scope</key>
      <string>invalid, markup.deleted</string>
      <key>settings</key>
      <dict>
        <key>foreground</key>
        <string>#F92672</string>
      </dict>
    </dict>
  </array>
</dict>
</plist>"#;

    #[test]
    fn tmtheme_parses_monokai_dark_palette() {
        let spec = TmThemeImporter.parse("monokai", MONOKAI_TMTHEME).unwrap();
        assert_eq!(spec.meta.name.as_deref(), Some("Monokai"));
        assert_eq!(spec.meta.author.as_deref(), Some("Wimer Hazenberg"));
        assert_eq!(spec.meta.appearance, Some(Appearance::Dark));
        assert_eq!(spec.fg.text, ColorToken::parse("#f8f8f2").ok());
        assert_eq!(spec.fg.muted, ColorToken::parse("#75715e").ok());
        assert_eq!(spec.fg.accent, ColorToken::parse("#a6e22e").ok());
        assert_eq!(spec.fg.template, ColorToken::parse("#f92672").ok());
        assert_eq!(spec.fg.active, ColorToken::parse("#a6e22e").ok());
        assert_eq!(spec.fg.warn, ColorToken::parse("#e6db74").ok());
        assert_eq!(spec.fg.error, ColorToken::parse("#f92672").ok());
        assert_eq!(spec.json.string, ColorToken::parse("#e6db74").ok());
        assert_eq!(spec.json.number, ColorToken::parse("#ae81ff").ok());
        assert_eq!(spec.surface.selected, ColorToken::parse("#49483e").ok());
        assert_eq!(spec.surface.stripe, ColorToken::parse("#3e3d32").ok());
    }

    #[test]
    fn tmtheme_infers_light_appearance_and_blends_8digit_hex() {
        let solarized_light = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
  <key>name</key>
  <string>Solarized &amp; Light</string>
  <key>settings</key>
  <array>
    <dict>
      <key>settings</key>
      <dict>
        <key>background</key>
        <string>#fdf6e3</string>
        <key>foreground</key>
        <string>#657b83</string>
        <key>selection</key>
        <string>#07364280</string>
      </dict>
    </dict>
  </array>
</dict>
</plist>"#;
        let spec = TmThemeImporter
            .parse("solarized-light", solarized_light)
            .unwrap();
        assert_eq!(spec.meta.name.as_deref(), Some("Solarized & Light"));
        assert_eq!(spec.meta.appearance, Some(Appearance::Light));
        assert!(spec.surface.selected.is_some());
    }

    #[test]
    fn tmtheme_rejects_malformed_truncated_empty_and_deep_xml_safely() {
        let deep = format!(
            "<plist>{}{}</plist>",
            "<array>".repeat(64),
            "</array>".repeat(64)
        );
        for bad in [
            "",
            "   ",
            "not xml at all",
            "<plist><dict>",
            "<plist><dict><key>settings</key><array><dict></plist>",
            "<plist><dict><key>name</key><string>unclosed",
            "<plist><dict><key>name</key><string>x</string></dict></plist>", // missing settings
            "<!-- unterminated comment",
            "<?xml unclosed",
            "<plist><dict><key>a</key></dict></plist>",
            &deep,
        ] {
            assert!(
                TmThemeImporter.parse("bad", bad).is_err(),
                "expected error for malformed input: {bad:?}"
            );
        }
    }
}
