// SPDX-License-Identifier: MIT
//! The VM's module registry owns identity, cycles and live bindings. Full
//! search/hash belong to identity, while only the path indexes pack bytes.
use std::sync::Arc;

use oxreact_assets::{AssetBytes, Pack};
use oxreact_types::{
    pack::is_valid_pack_path,
    realm::{ModuleError, ModuleHost},
};
use percent_encoding::percent_decode_str;
use rquickjs::{
    Ctx, Error, Module, Promise, Result,
    context::EvalOptions,
    loader::{ImportAttributes, Loader, Resolver},
};
use url::{Position, Url};

use crate::bytecode::{Bytecode, embedded};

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

fn resolve(base: &Url, name: &str) -> std::result::Result<Url, ModuleError> {
    if !(name.starts_with(['/', '?', '#'])
        || name.starts_with("./")
        || name.starts_with("../")
        || Url::parse(name).is_ok())
    {
        return Err(ModuleError::Bare(name.into()));
    }
    let url = base.join(name).map_err(|error| ModuleError::InvalidUrl {
        specifier: name.into(),
        reason: error.to_string(),
    })?;
    let permitted = if base.scheme() == "oxreact-runtime" {
        // Resolve relative DOM imports normally. An explicit runtime
        // specifier must already be the canonical name in the table.
        url.scheme() == "oxreact-runtime"
            && url.host_str().is_none()
            && (name.starts_with("./") || name.starts_with("../") || name == url.as_str())
            && embedded::source(url.as_str()).is_some()
    } else {
        url.origin() == document().origin() && url.username().is_empty() && url.password().is_none()
    };
    permitted
        .then_some(url)
        .ok_or_else(|| ModuleError::Outside(name.into()))
}

pub(super) fn app_url(name: &str) -> Result<Url> {
    resolve(&document(), name)
        .map_err(|e| Error::new_resolving_message(DOCUMENT, name, e.to_string()))
}

pub(super) struct PackResolver(pub Arc<Pack>);

impl ModuleHost for PackResolver {
    type Url = Url;

    fn resolve(&self, base: &Url, name: &str) -> std::result::Result<Url, ModuleError> {
        resolve(base, name)
    }

    fn fetch(&self, url: &Url) -> std::result::Result<String, ModuleError> {
        if url.scheme() == "oxreact-runtime" {
            let source = embedded::source(url.as_str())
                .ok_or_else(|| ModuleError::MissingRuntime(url.to_string()))?;
            return Ok(String::from_utf8_lossy(source).into_owned());
        }
        if url.origin() != document().origin()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(ModuleError::Outside(url.to_string()));
        }
        let bytes = pack_bytes(&self.0, url)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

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
                ModuleError::Attributes.to_string(),
            ));
        }
        let base = base
            .strip_prefix("oxreact-inline:")
            .and_then(|v| v.split_once(':'))
            .map_or(base, |(_, url)| url);
        let reference = document()
            .join(base)
            .map_err(|e| Error::new_resolving_message(base, name, e.to_string()))?;
        let url = ModuleHost::resolve(self, &reference, name)
            .map_err(|e| Error::new_resolving_message(base, name, e.to_string()))?;
        if url.scheme() == "oxreact-runtime" {
            Ok(url.into())
        } else {
            asset_path(&url)?;
            Ok(url[Position::BeforePath..].to_owned())
        }
    }
}

pub(super) fn source(pack: &Pack, url: &Url) -> Result<AssetBytes> {
    pack_bytes(pack, url).map_err(|e| Error::new_loading_message(url.as_str(), e.to_string()))
}

fn pack_bytes(pack: &Pack, url: &Url) -> std::result::Result<AssetBytes, ModuleError> {
    let path = asset_path(url).map_err(|_| ModuleError::InvalidPath(url.path().into()))?;
    let asset = pack
        .read_entry(&path)
        .map_err(|e| ModuleError::Unreadable {
            path: path.clone(),
            reason: e.to_string(),
        })?
        .ok_or_else(|| ModuleError::Missing(url.to_string()))?;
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
        return Err(ModuleError::NotJavaScript { path, mime });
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
            let module = if self.bytecode.is_empty() {
                let source = embedded::source(name).ok_or_else(|| Error::new_loading(name))?;
                Module::declare(ctx.clone(), name, source)?
            } else {
                embedded::declare(ctx, name)?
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
        // A host import here inherits the calling DOM module's runtime URL.
        // Start the dynamic import in a script named for the frame instead.
        // Serialize the validated absolute URL as a JS string literal.
        let url = app_url(&src)?;
        let literal = serde_json::to_string(url.as_str()).map_err(|_| Error::new_loading(&src))?;
        let mut options = EvalOptions::default();
        options.filename = Some(app_url(&base)?.into());
        return ctx.eval_with_options(format!("import({literal})"), options);
    }
    let url = app_url(&base)?;
    let name = format!("oxreact-inline:{node}:{url}");
    let module = Module::declare(ctx, name, text)?;
    module.meta()?.set("url", url.as_str())?;
    module.eval().map(|(_, promise)| promise)
}
