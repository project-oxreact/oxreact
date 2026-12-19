// SPDX-License-Identifier: MIT

use std::sync::Arc;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use url::Url;

use super::MAX_MESSAGE;
use crate::loader::{PackLookup, pack_path};

pub(crate) struct PackedMaps {
    origin: url::Origin,
    pack: Arc<PackLookup>,
}

impl PackedMaps {
    pub(crate) fn new(document: &Url, pack: Arc<PackLookup>) -> Self {
        Self {
            origin: document.origin(),
            pack,
        }
    }

    /// Inline a map for the frontend. Compilation, code-cache keys and script
    /// hashes still refer to the exact bytes that the app shipped.
    pub fn inline(&self, script: &str, reference: &str) -> Result<Option<String>, String> {
        let Ok(script) = Url::parse(script) else {
            return Ok(None);
        };
        if reference.is_empty() || script.origin() != self.origin {
            return Ok(None);
        }
        let map_url = script.join(reference).map_err(|e| e.to_string())?;
        let mut remaining = MAX_MESSAGE;
        let mut map = self.read_map(&map_url, &mut remaining)?;
        let base = if map_url.scheme() == "data" {
            &script
        } else {
            &map_url
        };
        let mut missing = None;
        self.normalize(&mut map, base, 0, &mut remaining, &mut missing)?;
        if let Some(url) = missing {
            eprintln!(
                "oxreact inspector: source map for {script}: original source unavailable in pack: {url}"
            );
        }
        let bytes = serde_json::to_vec(&map).map_err(|e| e.to_string())?;
        // Leave space for base64 expansion and the scriptParsed envelope.
        if bytes.len() > (MAX_MESSAGE - 8192) / 4 * 3 {
            return Err("source map too large".into());
        }
        Ok(Some(format!(
            "data:application/json;base64,{}",
            STANDARD.encode(bytes)
        )))
    }

    fn read(&self, url: &Url, remaining: &mut usize) -> Result<Option<Vec<u8>>, String> {
        if url.origin() != self.origin {
            return Ok(None);
        }
        let path = pack_path(url).map_err(|e| e.to_string())?;
        let Some((_, bytes)) = self.pack.entry(&path).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        *remaining = remaining
            .checked_sub(bytes.len())
            .ok_or("source map too large")?;
        Ok(Some(bytes.to_vec()))
    }

    fn read_map(&self, url: &Url, remaining: &mut usize) -> Result<Value, String> {
        let bytes = if url.scheme() == "data" {
            let data = data_url::DataUrl::process(url.as_str())
                .map_err(|_| "invalid inline source map")?;
            let (bytes, _) = data
                .decode_to_vec()
                .map_err(|_| "invalid inline source map data")?;
            *remaining = remaining
                .checked_sub(bytes.len())
                .ok_or("source map too large")?;
            bytes
        } else {
            self.read(url, remaining)?
                .ok_or_else(|| format!("map unavailable in pack: {url}"))?
        };
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    }

    fn normalize(
        &self,
        map: &mut Value,
        base: &Url,
        depth: usize,
        remaining: &mut usize,
        missing: &mut Option<Url>,
    ) -> Result<(), String> {
        if depth > 12 || map["version"] != 3 {
            return Err("unsupported or nested too deeply".into());
        }
        if let Some(sections) = map.get_mut("sections").and_then(Value::as_array_mut) {
            for section in sections {
                let mut base = base.clone();
                if let Some(reference) = section.get("url").and_then(Value::as_str) {
                    let url = base.join(reference).map_err(|e| e.to_string())?;
                    section["map"] = self.read_map(&url, remaining)?;
                    section.as_object_mut().unwrap().remove("url");
                    if url.scheme() != "data" {
                        base = url;
                    }
                }
                let nested = section.get_mut("map").ok_or("section missing map")?;
                self.normalize(nested, &base, depth + 1, remaining, missing)?;
            }
            return Ok(());
        }
        let root = map
            .as_object_mut()
            .ok_or("invalid map")?
            .remove("sourceRoot");
        let root = root.as_ref().and_then(Value::as_str).unwrap_or("");
        let mut contents = match map.as_object_mut().unwrap().remove("sourcesContent") {
            Some(Value::Array(contents)) => contents,
            _ => Vec::new(),
        };
        let sources = map["sources"]
            .as_array_mut()
            .ok_or("source map missing sources")?;
        contents.resize(sources.len(), Value::Null);
        for (source, content) in sources.iter_mut().zip(&mut contents) {
            let Some(name) = source.as_str() else {
                continue;
            };
            let joined = if !root.is_empty() && !name.starts_with('/') && Url::parse(name).is_err()
            {
                let slash = if root.ends_with('/') { "" } else { "/" };
                format!("{root}{slash}{name}")
            } else {
                name.to_owned()
            };
            let url = base.join(&joined).map_err(|e| e.to_string())?;
            // A long common prefix expands once for every relative source.
            *remaining = remaining
                .checked_sub(url.as_str().len().saturating_sub(name.len()))
                .ok_or("source map too large")?;
            if content.is_null() {
                if let Some(bytes) = self.read(&url, remaining)? {
                    *content = String::from_utf8(bytes).map_err(|e| e.to_string())?.into();
                } else if missing.is_none() {
                    *missing = Some(url.clone());
                }
            }
            *source = url.as_str().into();
        }
        map["sourcesContent"] = contents.into();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn indexed_maps_resolve_sources_against_each_original_section() {
        let root = Url::parse("http://oxreact.invalid/assets/main.js").unwrap();
        let pack = Arc::new(PackLookup::Callback(Box::new(|path| {
            let data = match path {
                "/maps/root.map" => json!({"version":3,"sections":[{"offset":{"line":0,"column":0},"url":"part/map.json"}]}).to_string(),
                "/maps/part/map.json" => json!({"version":3,"sources":["s.ts","external.ts"],"sourceRoot":"../../src","sourcesContent":[null,"embedded"],"mappings":"AAAA"}).to_string(),
                "/src/s.ts" => "const original = 7".into(),
                _ => return None,
            };
            Some(("text/plain".into(), data.into_bytes()))
        })));
        let maps = PackedMaps::new(&root, pack);
        let url = maps
            .inline(root.as_str(), "../maps/root.map")
            .unwrap()
            .unwrap();
        let mut remaining = MAX_MESSAGE;
        let map = maps
            .read_map(&Url::parse(&url).unwrap(), &mut remaining)
            .unwrap();
        let section = &map["sections"][0]["map"];
        assert_eq!(section["sources"][0], "http://oxreact.invalid/src/s.ts");
        assert_eq!(
            section["sourcesContent"],
            json!(["const original = 7", "embedded"])
        );
        assert!(
            maps.inline(root.as_str(), "https://outside.invalid/map")
                .is_err()
        );
        assert!(maps.inline(root.as_str(), "missing.map").is_err());
    }
    #[test]
    fn preserve_absolute_source_roots_and_reject_malformed_sections() {
        let base = Url::parse("http://oxreact.invalid/scripts/app.js").unwrap();
        let maps = PackedMaps::new(&base, Arc::new(PackLookup::Callback(Box::new(|_| None))));
        for (root, expected) in [
            ("/", "http://oxreact.invalid/file.ts"),
            ("webpack:///", "webpack:///file.ts"),
        ] {
            let mut map = json!({"version": 3, "sources": ["file.ts"], "sourceRoot": root});
            let mut remaining = MAX_MESSAGE;
            let mut missing = None;
            maps.normalize(&mut map, &base, 0, &mut remaining, &mut missing)
                .unwrap();
            assert_eq!(missing.unwrap().as_str(), expected);
            assert_eq!(map["sourcesContent"], json!([null]));
            assert_eq!(map["sources"][0], expected);
        }
        let mut malformed = json!({"version": 3, "sections": [42]});
        let mut remaining = MAX_MESSAGE;
        assert!(
            maps.normalize(&mut malformed, &base, 0, &mut remaining, &mut None)
                .is_err()
        );
    }
}
