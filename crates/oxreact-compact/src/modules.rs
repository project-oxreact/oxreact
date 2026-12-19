// SPDX-License-Identifier: MIT
//! The VM's module registry owns identity, cycles and live bindings. Full
//! search/hash belong to identity, while only the path indexes pack bytes.
use std::sync::Arc;

use oxreact_assets::{AssetBytes, Pack};
use oxreact_types::pack::is_valid_pack_path;
use percent_encoding::percent_decode_str;
use rquickjs::{
    Ctx, Error, Module, Promise, Result,
    context::EvalOptions,
    loader::{ImportAttributes, Loader, Resolver},
};
use url::{Position, Url};

use crate::bytecode::{self, Bytecode};
include!(concat!(env!("OUT_DIR"), "/dom.rs"));

pub(super) const DOCUMENT: &str = "http://oxreact.invalid/";
pub(super) const BOOT: &str = "oxreact-runtime:///compact.js";

fn document() -> Url {
    Url::parse(DOCUMENT).unwrap()
}

fn asset_path(url: &Url) -> Result<String> {
    let path = percent_decode_str(url.path())
        .decode_utf8()
        .map_err(|_| Error::new_loading_message(url.as_str(), "invalid path encoding"))?;
    if !is_valid_pack_path(&path)
        || path.starts_with("/__oxreact_aot/")
        || path.matches('/').count() != url.path().matches('/').count()
    {
        return Err(Error::new_loading_message(
            url.as_str(),
            "invalid pack path",
        ));
    }
    Ok(path.into_owned())
}

fn resolve(base: &str, name: &str) -> Result<Url> {
    let invalid = || Error::new_resolving_message(base, name, "outside pack or invalid URL");
    if !(name.starts_with(['/', '?', '#'])
        || name.starts_with("./")
        || name.starts_with("../")
        || Url::parse(name).is_ok())
    {
        return Err(Error::new_resolving_message(base, name, "bare specifier"));
    }
    // Inline modules have distinct registry keys but resolve against document.baseURI.
    let base = base
        .strip_prefix("oxreact-inline:")
        .and_then(|v| v.split_once(':'))
        .map_or(base, |(_, url)| url);
    let base = document().join(base).map_err(|_| invalid())?;
    let url = base.join(name).map_err(|_| invalid())?;
    // A frame parser can import an absolute app URL while executing a DOM
    // callback. Only the embedded graph can import other runtime modules.
    if url.scheme() == "oxreact-runtime" {
        if base.scheme() != "oxreact-runtime" || url.host_str().is_some() {
            return Err(invalid());
        }
    } else if url.origin() != document().origin()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    Ok(url)
}

pub(super) fn app_url(name: &str) -> Result<Url> {
    resolve(DOCUMENT, name)
}

pub(super) struct PackResolver;

impl Resolver for PackResolver {
    fn resolve<'js>(
        &mut self,
        _: &Ctx<'js>,
        base: &str,
        name: &str,
        attrs: Option<ImportAttributes<'js>>,
    ) -> Result<String> {
        if attrs.is_some_and(|attrs| attrs.keys().next().is_some()) {
            return Err(Error::new_resolving_message(
                base,
                name,
                "unsupported import attributes",
            ));
        }
        let url = resolve(base, name)?;
        if url.scheme() == "oxreact-runtime" {
            Ok(url.into())
        } else {
            asset_path(&url)?;
            Ok(url[Position::BeforePath..].to_owned())
        }
    }
}

pub(super) fn source(pack: &Pack, url: &Url) -> Result<AssetBytes> {
    let path = asset_path(url)?;
    let asset = pack
        .read_entry(&path)
        .map_err(|e| Error::new_loading_message(&path, e.to_string()))?
        .ok_or_else(|| Error::new_loading_message(&path, "missing packed script"))?;
    let mime = asset
        .mime
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if !matches!(
        mime.as_str(),
        "application/javascript" | "text/javascript" | "application/ecmascript" | "text/ecmascript"
    ) {
        return Err(Error::new_loading_message(
            path,
            format!("invalid script MIME {mime}"),
        ));
    }
    Ok(asset.bytes)
}

pub(super) struct PackLoader {
    pub pack: Arc<Pack>,
    pub bytecode: Bytecode,
}

impl Loader for PackLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _: Option<ImportAttributes<'js>>,
    ) -> Result<Module<'js>> {
        let (module, url) = if name.starts_with("oxreact-runtime:") {
            let (source, compiled) = builtin(name).ok_or_else(|| Error::new_loading(name))?;
            let module = if self.bytecode.is_empty() {
                Module::declare(ctx.clone(), name, source)?
            } else {
                if compiled.is_empty() {
                    return Err(Error::new_loading_message(
                        name,
                        "bytecode requires a native build",
                    ));
                }
                bytecode::declare_builtin(ctx, name, source, compiled)?
            };
            (module, name.to_owned())
        } else {
            // A leading double slash in a URL path is not an authority.
            let url = app_url(&format!("http://oxreact.invalid{name}"))?;
            let bytes = source(&self.pack, &url)?;
            (self.bytecode.declare(ctx, name, &bytes)?, url.into())
        };
        module.meta()?.set("url", url)?;
        Ok(module)
    }
}

pub(super) fn classic(ctx: Ctx<'_>, source: String, url: String) -> Result<()> {
    let mut opts = EvalOptions::default();
    opts.filename = Some(app_url(&url)?.into());
    opts.strict = false;
    ctx.eval_with_options(source, opts)
}

pub(super) fn frame_module<'js>(
    ctx: Ctx<'js>,
    node: u32,
    src: Option<String>,
    text: String,
    base: String,
) -> Result<Promise<'js>> {
    if let Some(src) = src {
        return Module::import(&ctx, app_url(&src)?.as_str());
    }
    let url = app_url(&base)?;
    let name = format!("oxreact-inline:{node}:{url}");
    let module = Module::declare(ctx, name, text)?;
    module.meta()?.set("url", url.as_str())?;
    module.eval().map(|(_, promise)| promise)
}
