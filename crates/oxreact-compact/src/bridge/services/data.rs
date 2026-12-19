// SPDX-License-Identifier: MIT
//! Blob URLs, encoding streams and Web Crypto. Handles are realm-local and
//! never reused. The DOM's FinalizationRegistry retires decoders and keys.

use super::*;
use base64::{
    Engine as _, alphabet,
    engine::{DecodePaddingMode, general_purpose::*},
};
use encoding_rs::{Decoder, DecoderResult, Encoding, UTF_8};
use ring::{aead, digest};

const FORGIVING: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

fn uuid(ctx: &Ctx<'_>) -> JsResult<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| js_error(ctx, e))?;
    bytes[6] = bytes[6] & 15 | 64;
    bytes[8] = bytes[8] & 63 | 128;
    let hex = format!("{:032x}", u128::from_be_bytes(bytes));
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

struct Stream {
    encoding: &'static Encoding,
    ignore_bom: bool,
    decoder: Decoder,
}

impl Stream {
    fn new(encoding: &'static Encoding, ignore_bom: bool) -> Self {
        let decoder = if ignore_bom {
            encoding.new_decoder_without_bom_handling()
        } else {
            encoding.new_decoder_with_bom_removal()
        };
        Self {
            encoding,
            ignore_bom,
            decoder,
        }
    }
    fn decode(&mut self, bytes: &[u8], flush: bool, fatal: bool) -> Option<String> {
        let mut text = String::with_capacity(self.decoder.max_utf8_buffer_length(bytes.len())?);
        let valid = if fatal {
            matches!(
                self.decoder
                    .decode_to_string_without_replacement(bytes, &mut text, flush)
                    .0,
                DecoderResult::InputEmpty
            )
        } else {
            self.decoder.decode_to_string(bytes, &mut text, flush).0
                == encoding_rs::CoderResult::InputEmpty
        };
        if flush || !valid {
            *self = Self::new(self.encoding, self.ignore_bom);
        }
        valid.then_some(text)
    }
}

struct Handles<T> {
    next: u32,
    items: BTreeMap<u32, T>,
}
impl<T> Handles<T> {
    fn shared() -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            next: 0,
            items: BTreeMap::new(),
        }))
    }
    fn add(&mut self, ctx: &Ctx<'_>, entry: T) -> JsResult<u32> {
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| js_error(ctx, "resource handles exhausted"))?;
        self.items.insert(self.next, entry);
        Ok(self.next)
    }
}

struct Key {
    bytes: Vec<u8>,
    extractable: bool,
    usage: u32,
}
impl Key {
    fn new(ctx: &Ctx<'_>, bytes: Vec<u8>, extractable: bool, usage: u32) -> JsResult<Self> {
        if !matches!(bytes.len(), 16 | 32) || !(1..=3).contains(&usage) {
            return Err(js_error(ctx, "invalid AES-GCM key or usage"));
        }
        Ok(Self {
            bytes,
            extractable,
            usage,
        })
    }
    fn apply(&self, iv: &[u8], aad: &[u8], mut data: Vec<u8>, encrypt: bool) -> Option<Vec<u8>> {
        if self.usage & (if encrypt { 1 } else { 2 }) == 0 {
            return None;
        }
        let algorithm = if self.bytes.len() == 16 {
            &aead::AES_128_GCM
        } else {
            &aead::AES_256_GCM
        };
        let key = aead::LessSafeKey::new(aead::UnboundKey::new(algorithm, &self.bytes).ok()?);
        let nonce = aead::Nonce::try_assume_unique_for_key(iv).ok()?;
        let aad = aead::Aad::from(aad);
        if encrypt {
            key.seal_in_place_append_tag(nonce, aad, &mut data).ok()?;
        } else {
            let length = key.open_in_place(nonce, aad, &mut data).ok()?.len();
            data.truncate(length);
        }
        Some(data)
    }
}

fn crypto<'js>(ctx: &Ctx<'js>, host: &Object<'js>) -> JsResult<()> {
    host.set(
        "randomUUID",
        Function::new(ctx.clone(), |ctx: Ctx<'js>| uuid(&ctx))?,
    )?;
    host.set(
        "randomBytes",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, size: u32| {
            if size > 65536 {
                return Err(js_error(&ctx, "random byte request exceeds 65536"));
            }
            let mut bytes = vec![0u8; size as usize];
            getrandom::fill(&mut bytes).map_err(|e| js_error(&ctx, e))?;
            TypedArray::new(ctx, bytes)
        })?,
    )?;
    host.set(
        "cryptoDigest",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, name: String, data: TypedArray<'js, u8>| {
                let algorithm = match name.as_str() {
                    "SHA-1" => &digest::SHA1_FOR_LEGACY_USE_ONLY,
                    "SHA-256" => &digest::SHA256,
                    _ => return Err(js_error(&ctx, "unsupported digest")),
                };
                TypedArray::new(
                    ctx,
                    digest::digest(algorithm, &copy_bytes(&data)?)
                        .as_ref()
                        .to_vec(),
                )
            },
        )?,
    )?;
    let keys = Handles::<Key>::shared();
    let k = keys.clone();
    host.set(
        "cryptoGenerateKey",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, bits: u32, extract: bool, usage: u32| {
                if !matches!(bits, 128 | 256) {
                    return Err(js_error(&ctx, "invalid key length"));
                }
                let mut bytes = vec![0u8; bits as usize / 8];
                getrandom::fill(&mut bytes).map_err(|e| js_error(&ctx, e))?;
                let key = Key::new(&ctx, bytes, extract, usage)?;
                k.borrow_mut().add(&ctx, key)
            },
        )?,
    )?;
    let k = keys.clone();
    host.set(
        "cryptoImportKey",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, raw: TypedArray<'js, u8>, extract: bool, usage: u32| {
                let key = Key::new(&ctx, copy_bytes(&raw)?, extract, usage)?;
                k.borrow_mut().add(&ctx, key)
            },
        )?,
    )?;
    let k = keys.clone();
    host.set(
        "cryptoForgetKey",
        Function::new(ctx.clone(), move |id: u32| {
            k.borrow_mut().items.remove(&id);
        })?,
    )?;
    let k = keys.clone();
    host.set(
        "cryptoExportKey",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u32| {
            let bytes = k
                .borrow()
                .items
                .get(&id)
                .filter(|k| k.extractable)
                .map(|k| k.bytes.clone());
            TypedArray::new(
                ctx.clone(),
                bytes.ok_or_else(|| js_error(&ctx, "key cannot be exported"))?,
            )
        })?,
    )?;
    host.set(
        "cryptoAesGcm",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>,
                  id: u32,
                  iv: TypedArray<'js, u8>,
                  aad: TypedArray<'js, u8>,
                  data: TypedArray<'js, u8>,
                  encrypt: bool|
                  -> JsResult<_> {
                let (iv, aad, data) = (copy_bytes(&iv)?, copy_bytes(&aad)?, copy_bytes(&data)?);
                let output = keys
                    .borrow()
                    .items
                    .get(&id)
                    .and_then(|k| k.apply(&iv, &aad, data, encrypt));
                match output {
                    None => Ok(Value::new_null(ctx)),
                    Some(bytes) => Ok(TypedArray::new(ctx, bytes)?.into_value()),
                }
            },
        )?,
    )
}

pub(super) fn install<'js>(bridge: &Bridge, ctx: &Ctx<'js>, host: &Object<'js>) -> JsResult<()> {
    crypto(ctx, host)?;
    let origin = bridge.0.borrow().url.origin().ascii_serialization();
    let registry = bridge.0.borrow().blobs.clone();
    let blobs = registry.clone();
    let b = bridge.clone();
    host.set(
        "blobRegister",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, view: TypedArray<'js, u8>, mime: String| {
                let url = format!("blob:{origin}/{}", uuid(&ctx)?);
                let bytes = copy_bytes(&view)?;
                if !b.is_live() {
                    return Err(js_error(&ctx, "document has been removed"));
                }
                blobs
                    .lock()
                    .map_err(|_| js_error(&ctx, "blob registry unavailable"))?
                    .insert(url.clone(), (bytes.into(), mime));
                if b.document_id() != DocumentId::ROOT {
                    b.0.borrow_mut().blob_urls.insert(url.clone());
                }
                Ok::<_, rquickjs::Error>(url)
            },
        )?,
    )?;
    let b = bridge.clone();
    host.set(
        "blobRevoke",
        Function::new(ctx.clone(), move |s: String| {
            if !b.is_live() {
                return;
            }
            let key = s.split('#').next().unwrap_or_default();
            b.0.borrow_mut().blob_urls.remove(key);
            if let Ok(mut map) = registry.lock() {
                map.remove(key);
            }
        })?,
    )?;
    host.set(
        "base64Encode",
        Function::new(ctx.clone(), |view: TypedArray<'js, u8>, url: bool| {
            let bytes = copy_bytes(&view)?;
            Ok::<_, rquickjs::Error>(if url {
                URL_SAFE_NO_PAD.encode(bytes)
            } else {
                STANDARD.encode(bytes)
            })
        })?,
    )?;
    host.set(
        "base64Decode",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, input: String, url: bool| -> JsResult<_> {
                match if url {
                    URL_SAFE_NO_PAD.decode(input)
                } else {
                    FORGIVING.decode(input)
                } {
                    Ok(bytes) => Ok(TypedArray::new(ctx, bytes)?.into_value()),
                    Err(_) => Ok(Value::new_null(ctx)),
                }
            },
        )?,
    )?;
    host.set(
        "decodeText",
        Function::new(
            ctx.clone(),
            |view: TypedArray<'js, u8>, label: Opt<Option<String>>| {
                let enc = label
                    .0
                    .flatten()
                    .and_then(|s| Encoding::for_label(s.as_bytes()))
                    .unwrap_or(UTF_8);
                Ok::<_, rquickjs::Error>(enc.decode(&copy_bytes(&view)?).0.into_owned())
            },
        )?,
    )?;
    host.set(
        "encodingName",
        Function::new(ctx.clone(), |s: String| {
            Encoding::for_label_no_replacement(s.as_bytes()).map(|e| e.name().to_ascii_lowercase())
        })?,
    )?;
    let streams = Handles::<Stream>::shared();
    let d = streams.clone();
    host.set(
        "textDecoderOpen",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, name: String, ignore_bom: bool| {
                let enc = Encoding::for_label_no_replacement(name.as_bytes())
                    .ok_or_else(|| js_error(&ctx, "unknown encoding"))?;
                d.borrow_mut().add(&ctx, Stream::new(enc, ignore_bom))
            },
        )?,
    )?;
    let d = streams.clone();
    host.set(
        "textDecoderClose",
        Function::new(ctx.clone(), move |id: u32| {
            d.borrow_mut().items.remove(&id);
        })?,
    )?;
    host.set(
        "textDecoderDecode",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, id: u32, view: TypedArray<'js, u8>, flush: bool, fatal: bool| {
                let bytes = copy_bytes(&view)?;
                let decoded = streams
                    .borrow_mut()
                    .items
                    .get_mut(&id)
                    .and_then(|s| s.decode(&bytes, flush, fatal));
                value(&ctx, json!(decoded))
            },
        )?,
    )
}
