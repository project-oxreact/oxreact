// SPDX-License-Identifier: MIT
// Linker-map attribution for the M0 size ledger.
//
// Non-overlapping accounting:
//   1. Each output section is split into symbol-backed bytes, input-section
//      bytes (symbol gaps), and section-alignment gaps. Every address is
//      attributed at most once.
//   2. Input sections that overlap are resolved atomically: identical owners
//      count once, different owners/categories go to `shared`.
//   3. For an executable container (ELF, PE/COFF, Mach-O) map VMAs are
//      translated through the container section table to file offsets. Bytes
//      in the runtime file not named by the map are `unknown`/unmapped-file,
//      so the category totals always reconcile with the runtime file size.
//   4. Folded/aliased symbol ranges and repeated symbol rows are counted once
//      and reported separately as diagnostics.

import fs from "node:fs";
import readline from "node:readline";

import {
  CATEGORIES,
  LedgerError,
  checkBounds,
  emptyCategoryMap,
  parseDecimal,
  parseHex,
} from "./ledger-common.mjs";

const LLD_HEADER = /^\s*VMA\s+LMA\s+Size\s+Align\s+Out\s+In\s+Symbol\s*$/;
const HEX = /^[0-9a-fA-F]+$/;

// Object members of the V8 monolith that come from ICU 78 (including its
// 10.8 MiB icudtl data blob). V8's own intl/js-* objects are deliberately not
// in this list; the linker map's folded-symbol rows can place ICU symbol names
// under unrelated V8 objects, so object filenames are the reliable boundary.
const ICU_MEMBER_NAMES = new Set(`appendable.o astro.o basictz.o bmpset.o bocsu.o brkeng.o brkiter.o buddhcal.o bytesinkutil.o bytestream.o bytestrie.o bytestriebuilder.o calendar.o caniter.o cecal.o characterproperties.o chariter.o charstr.o chnsecal.o choicfmt.o cmemory.o coleitr.o coll.o collation.o collationbuilder.o collationcompare.o collationdata.o collationdatabuilder.o collationdatareader.o collationfastlatin.o collationfastlatinbuilder.o collationfcd.o collationiterator.o collationkeys.o collationroot.o collationrootelements.o collationruleparser.o collationsets.o collationsettings.o collationtailoring.o collationweights.o coptccal.o cstring.o curramt.o currpinf.o currunit.o dangical.o datefmt.o dayperiodrules.o dcfmtsym.o decContext.o decNumber.o decimfmt.o dictbe.o dictionarydata.o double-conversion-bignum-dtoa.o double-conversion-bignum.o double-conversion-double-to-string.o double-conversion-fast-dtoa.o double-conversion-string-to-double.o double-conversion-strtod.o dtfmtsym.o dtintrv.o dtitvfmt.o dtitvinf.o dtptngen.o dtrule.o edits.o emojiprops.o erarules.o errorcode.o ethpccal.o filteredbrk.o fixedstring.o fmtable.o format.o formatted_string_builder.o formattedval_iterimpl.o formattedval_sbimpl.o formattedvalue.o fphdlimp.o fpositer.o gregocal.o gregoimp.o hebrwcal.o icudtl_dat.o indiancal.o islamcal.o iso8601cal.o japancal.o listformatter.o loadednormalizer2impl.o localebuilder.o localematcher.o locavailable.o locbased.o locdispnames.o locdistance.o locdspnm.o locid.o loclikely.o loclikelysubtags.o locresdata.o locutil.o lsr.o lstmbe.o measunit.o measunit_extra.o measure.o messagepattern.o mlbe.o msgfmt.o nfrs.o nfrule.o nfsubs.o normalizer2.o normalizer2impl.o number_affixutils.o number_asformat.o number_compact.o number_currencysymbols.o number_decimalquantity.o number_decimfmtprops.o number_fluent.o number_formatimpl.o number_grouping.o number_integerwidth.o number_longnames.o number_mapper.o number_modifiers.o number_multiplier.o number_notation.o number_output.o number_padding.o number_patternmodifier.o number_patternstring.o number_rounding.o number_scientific.o number_simple.o number_skeletons.o number_symbolswrapper.o number_usageprefs.o number_utils.o numfmt.o numparse_affixes.o numparse_compositions.o numparse_currency.o numparse_decimal.o numparse_impl.o numparse_parsednumber.o numparse_scientific.o numparse_symbols.o numparse_validators.o numrange_fluent.o numrange_impl.o numsys.o olsontz.o parsepos.o patternprops.o persncal.o pluralranges.o plurfmt.o plurrule.o propname.o putil.o quantityformatter.o rbbi.o rbbi_cache.o rbbidata.o rbnf.o rbtz.o region.o reldatefmt.o reldtfmt.o resbund.o resource.o restrace.o rulebasedcollator.o ruleiter.o selfmt.o serv.o servlk.o servlkf.o servls.o servnotf.o servrbf.o servslkf.o sharedbreakiterator.o sharedobject.o simpleformatter.o simpletz.o smpdtfmt.o smpdtfst.o sortkey.o standardplural.o static_unicode_sets.o string_segment.o stringpiece.o stringtriebuilder.o taiwncal.o timezone.o tzfmt.o tzgnames.o tznames.o tznames_impl.o tzrule.o tztrans.o uarrsort.o ubidi_props.o ucal.o ucase.o uchar.o ucharstrie.o ucharstriebuilder.o ucharstrieiterator.o uchriter.o ucln_cmn.o ucln_in.o ucmndata.o ucol_res.o ucptrie.o ucurr.o udata.o udatamem.o uenum.o uhash.o uhash_us.o uinvchar.o uiter.o uitercollationiterator.o ulist.o uloc.o uloc_keytype.o uloc_tag.o umapfile.o umath.o umutablecptrie.o umutex.o unames.o unifiedcache.o unifilt.o unifunct.o uniset.o uniset_closure.o uniset_props.o unisetspan.o unistr.o unistr_case.o unistr_case_locale.o unistr_props.o unistr_titlecase_brkiter.o units_complexconverter.o units_converter.o units_data.o units_router.o uobject.o uprops.o uresbund.o uresdata.o uscript_props.o uset.o usetiter.o ustack.o ustr_titlecase_brkiter.o ustrcase.o ustrcase_locale.o ustrenum.o ustrfmt.o ustring.o ustrtrns.o utext.o utf16collationiterator.o utf8collationiterator.o utf_impl.o util.o util_props.o utrace.o utrie2.o utrie2_builder.o uvector.o uvectr32.o uvectr64.o vtzone.o zonemeta.o`.split(/\s+/));

const ICU_OWNERS = new Set([
  "icu", "icu_calendar", "icu_collections", "icu_decimal", "icu_experimental",
  "icu_list", "icu_locale", "icu_locale_core", "icu_locale_data", "icu_locale_fallback",
  "icu_normalizer", "icu_normalizer_data", "icu_plurals", "icu_properties",
  "icu_properties_data", "icu_provider", "icu_provider_adapters", "icu_provider_blob",
  "icu_provider_registry", "icu_segmenter", "icu_segmenter_data", "icu_time",
  "icu_time_data", "icu_timezone", "zoneinfo64", "timezone_provider",
  "yoke", "yoke_derive", "zerovec", "zerovec_derive", "zerotrie", "zerofrom",
  "zerofrom_derive", "tinystr", "litemap", "writeable", "potential_utf",
  "utf16_iter", "utf8_iter", "databake", "databake_derive", "icu_datagen",
  "calendrical_calculations", "ixdtf",
]);

const HOST_BINDING_OWNERS = new Set([
  "oxreact_js", "oxreact_journal", "oxreact_native", "oxreact_native_macros",
  "oxreact_types", "oxreact_a11y",
  "temporal_capi", "temporal_rs", "temporal_rs_tzdb", "temporal_rs_calendar",
  "html5ever", "xml5ever", "markup5ever", "markup5ever_rcdom", "rcdom",
  "string_cache", "string_cache_codegen", "web_atoms",
  "rquickjs", "rquickjs_core", "rquickjs_sys", "rquickjs_macros",
  "quickjs_ng_sys", "quickjs_ng",
]);

const STYLE_OWNERS = new Set([
  "oxreact_style", "style", "stylo", "stylo_traits", "stylo_atoms",
  "stylo_dom", "stylo_static_prefs", "style_traits", "selectors",
  "cssparser", "cssparser_macros", "servo_arc", "servo_arc_macros",
  "servo_url", "mozjs", "app_units", "euclid", "paths", "simd",
]);

const LAYOUT_OWNERS = new Set([
  "oxreact_layout", "oxreact_mirror", "taffy", "style_layout", "oklab",
  "precomputed_hash",
]);

const TEXT_OWNERS = new Set([
  "oxreact_text", "parley", "parley_engine", "parley_data", "parlance",
  "fontique", "swash", "harfrust", "skrifa", "read_fonts", "write_fonts",
  "font_types", "font_types_read", "font_types_write", "ttf_parser",
  "ab_glyph", "ab_glyph_rasterizer", "owned_ttf_parser", "wuff",
  "unicode_segmentation", "unicode_bidi", "unicode_script", "unicode_ccc",
  "unicode_properties", "unicode_normalization", "unicode_general_category",
  "unicode_canonical_combining_class", "unicode_width", "linebreak", "zeno",
  "scroll", "dtoa_short", "dtoa", "parley_emoji",
]);

const GPU_OWNERS = new Set([
  "oxreact_gpu", "oxreact_paint", "oxreact_compositor", "oxreact_canvas",
  "wgpu", "wgpu_core", "wgpu_hal", "wgpu_types", "wgpu_macros",
  "wgpu_naga_bridge", "naga", "naga_types", "vello", "vello_encoding",
  "vello_shaders", "vello_common", "linebender_resource_handle",
  "kurbo", "peniko", "color", "ash", "glow", "softbuffer", "gpu_allocator",
  "guillotiere", "metal", "wgpu_core_metal", "wgpu_hal_metal",
  "glam", "half", "objc", "objc_exception", "raw_window_handle", "rwh_06",
]);

const ASSET_OWNERS = new Set([
  "oxreact_assets", "image", "imagesize", "usvg", "resvg", "svgtypes",
  "roxmltree", "simplecss", "tiny_skia", "tiny_skia_path", "data_url",
  "mime_guess", "tree_magic_mini", "mime", "libpng", "urlencoding",
  "png", "image_webp", "rav1d", "avif_parse", "weezl", "fdeflate",
  "brotli_decompressor", "brotli", "miniz_oxide", "flate2", "zlib_rs",
  "zune_jpeg", "zune_core", "zune_inflate", "jpeg_decoder", "gif",
  "wcwidth", "phf_codegen",
]);

// Media and compression codecs are separated from the runtime asset layer.
const CODEC_OWNERS = new Set([
  "png", "image_webp", "rav1d", "avif_parse", "weezl", "fdeflate",
  "brotli_decompressor", "brotli", "miniz_oxide", "flate2", "zlib_rs",
  "zune_jpeg", "zune_core", "zune_inflate", "jpeg_decoder", "gif",
  "libwebp", "webp", "opus", "vorbis", "ogg", "symphonia", "lewton",
  "cpal", "rayon", "yuvutils_rs", "rav1d_decode", "dav1d",
]);

const DEV_TOOLING_OWNERS = new Set([
  "clap", "clap_builder", "clap_lex", "clap_derive", "clap_complete",
  "anstream", "anstyle", "anstyle_parse", "anstyle_query", "anstyle_wincon",
  "anstyle_lossy", "colorchoice", "is_terminal_polyfill", "strsim",
  "terminal_size", "codespan_reporting", "termcolor", "yansi",
  "toml", "toml_edit", "toml_datetime", "toml_parser", "toml_writer",
  "winnow", "serde_spanned",
]);

const PLATFORM_OWNERS = new Set([
  "oxreact_host", "oxreact_net", "oxreact_updater", "oxreact_appimage",
  "accesskit", "accesskit_consumer", "accesskit_atspi_common",
  "accesskit_unix", "accesskit_linux", "accesskit_windows", "accesskit_macos",
  "accesskit_winit", "accesskit_common", "atspi_common", "atspi_proxies",
  "process_backend", "process_reader",
  "winit", "wayland_backend", "wayland_client", "wayland_protocols",
  "wayland_protocols_misc", "wayland_protocols_plasma", "wayland_protocols_wlr",
  "wayland_protocols_xdg", "wayland_protocols_xdg_shell", "wayland_protocols_xdg_decoration",
  "wayland_protocols_pointer_constraints", "wayland_protocols_relative_pointer",
  "wayland_protocols_viewporter", "wayland_protocols_presentation_time",
  "wayland_protocols_fractional_scale", "wayland_protocols_tablet",
  "wayland_protocols_text_input", "wayland_protocols_xdg_activation",
  "wayland_protocols_xdg_foreign", "wayland_protocols_cursor_shape",
  "wayland_protocols_primary_selection", "wayland_protocols_idle_inhibit",
  "wayland_protocols_data_control", "wayland_protocols_input_method",
  "wayland_sys", "wayland_cursor", "wayland_commons",
  "smithay_client_toolkit", "sctk_adwaita", "wl_clipboard_rs",
  "x11", "x11rb", "x11rb_protocol", "x11_dl", "xcursor", "xkbcommon",
  "xkbcommon_dl", "xkbcommon_sys", "calloop", "calloop_wayland", "ashpd",
  "rfd", "arboard", "zbus", "zbus_macros", "zbus_names", "zvariant",
  "zvariant_derive", "zvariant_utils", "enumflags2", "enumflags2_derive",
  "async_io", "async_executor", "async_process", "async_signal", "async_lock",
  "async_channel", "async_task", "async_broadcast", "blocking", "polling",
  "rustix", "linux_raw_sys", "libc", "nix", "errno", "socket2", "mio",
  "tokio", "tokio_macros", "tokio_util", "tokio_rustls", "tokio_native_tls",
  "hyper", "hyper_util", "hyper_rustls", "http", "http_body", "http_body_util",
  "httparse", "tower", "tower_http", "tower_service", "tower_layer",
  "reqwest", "rustls", "rustls_native_certs", "rustls_pki_types", "rustls_pemfile",
  "rustls_webpki", "rustls_platform_verifier", "webpki", "rustls_no_std",
  "ring", "untrusted", "tungstenite", "url", "idna", "idna_adapter",
  "percent_encoding", "form_urlencoded", "serde_urlencoded", "encoding_rs",
  "data_encoding", "base64", "simdutf8", "memchr",
  "minidump_writer", "minidumper", "crash_handler", "crash_context",
  "goblin", "procfs_core", "signal_hook_registry", "addr2line", "gimli",
  "object", "rustc_demangle", "backtrace", "memmap2", "tempfile", "fastrand",
  "filetime", "walkdir", "same_file", "dirs", "directories", "home",
  "yazi", "semver", "tiny_xlib", "ipnet", "sha1", "resb", "uds",
  "openssl_probe", "parking", "libloading", "khronos_egl", "os_pipe",
  "want", "gethostname", "proc_macro", "utf_types",
  "windows_sys", "windows_targets", "windows_registry", "windows_link",
  "windows", "winapi", "winreg", "winsafe", "web_sys", "js_sys", "wasm_bindgen",
  "android_activity", "jni", "ndk", "objc2_foundation", "objc2_app_kit",
  "objc2_core_foundation", "core_foundation", "core_graphics", "core_text",
  "core_video", "core_audio", "metal", "dispatch", "block2", "security_framework",
  "security_framework_sys", "system_configuration", "libredox", "redox_syscall",
  "hermit_abi", "wasi", "time", "chrono", "iana_time_zone", "tzdb",
  "parity_wasm", "wasmparser", "wasm_encoder", "wasm_metadata",
  "open", "notify", "inotify", "kqueue", "filedescriptor",
]);

const SHARED_OWNERS = new Set([
  "std", "core", "alloc", "compiler_builtins", "rustc_std_workspace_core",
  "rustc_std_workspace_alloc", "rustc_demangle", "panic_abort", "panic_unwind",
  "hashbrown", "smallvec", "tinyvec", "tinyvec_macros", "bytes", "bitflags",
  "cfg_if", "cfg_aliases", "once_cell", "once_cell_polyfill", "parking_lot",
  "parking_lot_core", "lock_api", "scopeguard", "serde", "serde_core",
  "serde_derive", "serde_json", "serde_yaml", "serde_repr", "serde_with",
  "log", "tracing", "tracing_core", "tracing_attributes", "tracing_log",
  "tracing_subscriber", "tracing_serde", "tracing_syn", "sharded_slab",
  "thread_local", "nu_ansi_term", "matchers", "regex", "regex_automata",
  "regex_syntax", "aho_corasick", "bytemuck", "bytemuck_derive", "zerocopy",
  "zerocopy_derive", "bitvec", "funty", "radium", "tap", "wyz", "typenum",
  "generic_array", "arrayvec", "either", "itertools", "rayon_core",
  "crossbeam", "crossbeam_channel", "crossbeam_deque", "crossbeam_epoch",
  "crossbeam_queue", "crossbeam_utils", "rand", "rand_chacha", "rand_core",
  "rand_hc", "rand_pcg", "rand_xorshift", "getrandom", "ahash", "foldhash",
  "indexmap", "equivalent", "phf", "phf_shared", "phf_macros", "phf_codegen",
  "zmij", "zmij_ecma", "num_bigint", "num_integer", "num_traits", "num_complex",
  "num_integer", "num_iter", "num_rational", "num_derive", "num_enum",
  "once_cell", "shlex", "libm", "autocfg", "version_check", "static_assertions",
  "lazy_static", "spin", "arc_swap", "siphasher", "fnv", "twox_hash",
  "rustc_hash", "fxhash", "uuid", "thiserror", "thiserror_impl", "anyhow",
  "bit_set", "fixedbitset", "petgraph", "slotmap", "slab", "bumpalo",
  "time", "time_core", "time_macros", "num_conv", "deranged", "powerfmt",
  "std_detect", "rustc_demangle", "cfg_expr", "target_lexicon",
  "memoffset", "paste", "paste_impl", "proc_macro2", "quote", "syn",
  "unicode_ident", "unicode_xid", "heck", "darling", "darling_core",
  "darling_macro", "strum", "strum_macros", "enumset", "enumset_derive",
  "bitflags", "cfg_if", "fastrand", "tempfile", "rustix", "linux_raw_sys",
  "itoa", "ryu", "form_urlencoded", "percent_encoding",
  "crc32fast", "sha2", "sha1", "digest", "hmac", "subtle", "zeroize", "crypto_common",
  "ml_dsa", "p256", "ecdsa", "signature", "der", "spki", "pkcs8",
  "ctutils", "hybrid_array", "crypto_bigint", "crypto_primes", "rand_core",
  "unicase", "pollster", "smallbitvec", "zcheapstr", "moxcms", "simd_adler32",
  "adler2", "futures_lite", "futures_util", "futures_core", "futures_io",
  "futures_channel", "futures_task", "futures_sink", "futures_macro",
  "futures", "async_waker", "atomic_waker", "event_listener", "atomic_refcell",
  "bit_vec", "bitreader", "hex", "smol_str", "nom", "thin_vec", "smallbitvec",
  "scroll", "equator", "approx", "pastey",
]);

const SYSTEM_CRT = new Set([
  "crt1.o", "scrt1.o", "crti.o", "crtn.o", "crtbegin.o", "crtbeginS.o",
  "crtbeginT.o", "crtend.o", "crtendS.o", "crtbegin.o", "crt1.o",
]);

function normalizeOwnerName(name) {
  return name.trim().replaceAll("-", "_");
}

export function extractOwner(rawInput) {
  const raw = rawInput.trim();
  if (raw.startsWith("<internal>")) {
    return { owner: "internal", internal: true, kind: "internal" };
  }
  const rlibOpen = raw.indexOf(".rlib(");
  if (rlibOpen !== -1) {
    let libPath = raw.slice(0, rlibOpen);
    let member = "";
    const close = raw.indexOf(")", rlibOpen + 6);
    if (close !== -1) member = raw.slice(rlibOpen + 6, close);
    libPath = libPath.slice(libPath.lastIndexOf("/") + 1);
    const m = libPath.match(/^lib(.+?)(?:-[0-9a-f]{8,})?$/i);
    let name = m ? m[1] : libPath.replace(/^lib/, "");
    if (/^v8-/i.test(libPath) || /^libv8[-.]/i.test(libPath) || name === "v8") {
      if (ICU_MEMBER_NAMES.has(member)) {
        return { owner: "icu", internal: false, kind: "icu-rlib-member", member };
      }
      return { owner: "v8", internal: false, kind: "rlib", member };
    }
    return { owner: normalizeOwnerName(name), internal: false, kind: "rlib", member };
  }
  const archiveOpen = raw.indexOf(".a(");
  if (archiveOpen !== -1) {
    let libPath = raw.slice(0, archiveOpen);
    libPath = libPath.slice(libPath.lastIndexOf("/") + 1);
    const m = libPath.match(/^lib(.+?)(?:-[0-9a-f]{8,})?$/i);
    return { owner: normalizeOwnerName(m ? m[1] : libPath.replace(/^lib/, "")), internal: false, kind: "archive" };
  }
  // Rust target deps path: .../deps/<binary-hash>.<crate>-<hash>.<crate>.<cguhash>-cgu...
  let m = raw.match(/\/deps\/[^/]+?\.([A-Za-z0-9_]+)-[0-9a-f]{16}\./);
  if (m) return { owner: normalizeOwnerName(m[1]), internal: false, kind: "rust-object" };
  // General deps object: .../deps/(lib)?name-<16hex>.<ext>
  m = raw.match(/\/deps\/(?:lib)?([A-Za-z0-9_]+)-[0-9a-f]{16}(?:[./]|$)/);
  if (m) return { owner: normalizeOwnerName(m[1]), internal: false, kind: "rust-object" };
  // Cargo registry source path: .../<crate>-<version>/...
  m = raw.match(/\/registry\/src\/[^/]+\/([A-Za-z0-9_]+)-[0-9]+\.[^/]+\//);
  if (m) return { owner: normalizeOwnerName(m[1]), internal: false, kind: "registry" };
  const rawNoSection = raw.includes(":(") ? raw.slice(0, raw.indexOf(":(")) : raw;
  const base = rawNoSection.slice(rawNoSection.lastIndexOf("/") + 1);
  if (SYSTEM_CRT.has(base)) return { owner: "system-crt", internal: false, kind: "system" };
  if (/libcompiler_builtins/i.test(raw)) return { owner: "compiler_builtins", internal: false, kind: "system" };
  const sys = base.match(/^(crt[^.]*\.o|Scrt1\.o|crt[^/]*)$/);
  if (sys) return { owner: "system-crt", internal: false, kind: "system" };
  if (rawNoSection.startsWith("/usr/lib/") || rawNoSection.includes("/.rustup/")) {
    const clean = base.replace(/\.[^.]*$/, "");
    return { owner: normalizeOwnerName(clean || "system"), internal: false, kind: "system" };
  }
  return { owner: normalizeOwnerName(base.replace(/\(.*$/, "") || "other"), internal: false, kind: "other" };
}

export function categorizeInput(rawInput, sectionName) {
  const extracted = extractOwner(rawInput);
  if (extracted.internal) {
    const inner = rawInput.includes(":(") ? rawInput.slice(rawInput.indexOf(":(") + 2).replace(/\)$/, "") : "";
    if (/^\.rodata\.(str|cst)/.test(inner) || /^\.rodata/.test(sectionName) && /(str|cst)/.test(inner)) {
      return { owner: "internal:merged-constants", category: "unknown", reason: "internal-merged-constants" };
    }
    if (sectionName === ".comment" || sectionName === ".shstrtab") {
      return { owner: "internal:non-alloc", category: "unknown", reason: "non-alloc-metadata" };
    }
    return { owner: "internal:linker-metadata", category: "platform", reason: "linker-metadata" };
  }
  if (extracted.owner === "system-crt") {
    return { owner: extracted.owner, category: "platform", reason: "process-startup" };
  }
  const owner = extracted.owner;
  const lower = owner.toLowerCase();
  if (lower === "v8" || /^v8_(?:inspector|base|internal)?$/.test(lower) || /^rusty_v8$/.test(lower)) {
    return { owner, category: "v8", reason: "v8" };
  }
  if (ICU_OWNERS.has(lower) || lower.startsWith("icu_")) {
    return { owner, category: "icu", reason: "icu" };
  }
  if (HOST_BINDING_OWNERS.has(lower)) {
    return { owner, category: "host-bindings", reason: "host-binding-crate" };
  }
  if (lower === "diplomat_runtime" || lower === "tendril") {
    return { owner, category: "host-bindings", reason: "host-binding-crate" };
  }
  if (STYLE_OWNERS.has(lower)) {
    return { owner, category: "style", reason: "style-crate" };
  }
  if (LAYOUT_OWNERS.has(lower)) {
    return { owner, category: "layout", reason: "layout-crate" };
  }
  if (TEXT_OWNERS.has(lower)) {
    return { owner, category: "text", reason: "text-crate" };
  }
  if (GPU_OWNERS.has(lower)) {
    return { owner, category: "gpu", reason: "gpu-crate" };
  }
  if (CODEC_OWNERS.has(lower)) {
    return { owner, category: "codecs", reason: "codec-crate" };
  }
  if (ASSET_OWNERS.has(lower)) {
    return { owner, category: "assets", reason: "asset-crate" };
  }
  if (DEV_TOOLING_OWNERS.has(lower)) {
    return { owner, category: "dev-tooling", reason: "dev-tooling-crate" };
  }
  if (PLATFORM_OWNERS.has(lower) || lower.startsWith("wayland_") || lower.startsWith("accesskit_") ||
      lower.startsWith("x11") || lower.startsWith("winit_") || lower.startsWith("tokio_") ||
      lower.startsWith("rustls_") || lower.startsWith("webpki_") || lower.startsWith("windows_") ||
      lower.startsWith("objc2_") || lower.startsWith("core_")) {
    return { owner, category: "platform", reason: "platform-crate" };
  }
  if (SHARED_OWNERS.has(lower) || lower.startsWith("serde") || lower.startsWith("tracing")) {
    return { owner, category: "shared", reason: "shared-runtime-crate" };
  }
  if (lower === "oxreact_runtime") {
    return { owner, category: "shared", reason: "runtime-root-object" };
  }
  return { owner, category: "unknown", reason: "uncategorized-crate" };
}

function readU16(buffer, offset, littleEndian = true, code = "BAD_CONTAINER") {
  checkBounds(buffer, offset, 2, "u16", code);
  return littleEndian ? buffer.readUInt16LE(offset) : buffer.readUInt16BE(offset);
}
function readU32(buffer, offset, littleEndian = true, code = "BAD_CONTAINER") {
  checkBounds(buffer, offset, 4, "u32", code);
  return littleEndian ? buffer.readUInt32LE(offset) : buffer.readUInt32BE(offset);
}
function readU64(buffer, offset, littleEndian = true, code = "BAD_CONTAINER") {
  checkBounds(buffer, offset, 8, "u64", code);
  const value = littleEndian ? buffer.readBigUInt64LE(offset) : buffer.readBigUInt64BE(offset);
  if (value > BigInt(Number.MAX_SAFE_INTEGER)) {
    throw new LedgerError(code, `u64 at 0x${offset.toString(16)} exceeds safe integer`);
  }
  return Number(value);
}
function readCString(buffer, offset, maxLength, code = "BAD_CONTAINER") {
  checkBounds(buffer, offset, maxLength, "string", code);
  let end = offset;
  while (end < offset + maxLength && buffer[end] !== 0) end += 1;
  return buffer.subarray(offset, end).toString("utf8");
}

export function parseElfContainer(buffer) {
  if (buffer.length < 52 || buffer[0] !== 0x7f || buffer[1] !== 0x45 || buffer[2] !== 0x4c || buffer[3] !== 0x46) {
    throw new LedgerError("BAD_CONTAINER", "not an ELF file");
  }
  const bits = buffer[4];
  const little = buffer[5] === 1;
  if ((bits !== 1 && bits !== 2) || (buffer[5] !== 1 && buffer[5] !== 2)) {
    throw new LedgerError("BAD_CONTAINER", `unsupported ELF class/endianness (${bits}/${buffer[5]})`);
  }
  const is64 = bits === 2;
  const e_shoff = is64 ? readU64(buffer, 40, little) : readU32(buffer, 32, little);
  const e_shentsize = readU16(buffer, is64 ? 58 : 46, little);
  const e_shnum = readU16(buffer, is64 ? 60 : 48, little);
  const e_shstrndx = readU16(buffer, is64 ? 62 : 50, little);
  const e_phoff = is64 ? readU64(buffer, 32, little) : readU32(buffer, 28, little);
  const e_phentsize = readU16(buffer, is64 ? 54 : 42, little);
  const e_phnum = readU16(buffer, is64 ? 56 : 44, little);
  if (e_shnum === 0 || e_shentsize < (is64 ? 64 : 40)) {
    throw new LedgerError("BAD_CONTAINER", "ELF section table is missing or truncated");
  }
  if (e_shstrndx >= e_shnum) throw new LedgerError("BAD_CONTAINER", "ELF section string table index out of range");
  const sectionHeaders = [];
  for (let i = 0; i < e_shnum; i += 1) {
    const at = e_shoff + i * e_shentsize;
    checkBounds(buffer, at, is64 ? 64 : 40, "ELF section header", "BAD_CONTAINER");
    let sh_name, sh_type, sh_flags, sh_addr, sh_offset, sh_size, sh_link, sh_info, sh_addralign, sh_entsize;
    if (is64) {
      sh_name = readU32(buffer, at, little);
      sh_type = readU32(buffer, at + 4, little);
      sh_flags = readU64(buffer, at + 8, little);
      sh_addr = readU64(buffer, at + 16, little);
      sh_offset = readU64(buffer, at + 24, little);
      sh_size = readU64(buffer, at + 32, little);
      sh_link = readU32(buffer, at + 40, little);
      sh_info = readU32(buffer, at + 44, little);
      sh_addralign = readU64(buffer, at + 48, little);
      sh_entsize = readU64(buffer, at + 56, little);
    } else {
      sh_name = readU32(buffer, at, little);
      sh_type = readU32(buffer, at + 4, little);
      sh_flags = readU32(buffer, at + 8, little);
      sh_addr = readU32(buffer, at + 12, little);
      sh_offset = readU32(buffer, at + 16, little);
      sh_size = readU32(buffer, at + 20, little);
      sh_link = readU32(buffer, at + 24, little);
      sh_info = readU32(buffer, at + 28, little);
      sh_addralign = readU32(buffer, at + 32, little);
      sh_entsize = readU32(buffer, at + 36, little);
    }
    sectionHeaders.push({
      nameOffset: sh_name, type: sh_type, flags: sh_flags, addr: sh_addr,
      offset: sh_offset, size: sh_size, link: sh_link, info: sh_info,
      addralign: sh_addralign, entsize: sh_entsize,
    });
  }
  const strtab = sectionHeaders[e_shstrndx];
  checkBounds(buffer, strtab.offset, strtab.size, "ELF section string table", "BAD_CONTAINER");
  const strBytes = buffer.subarray(strtab.offset, strtab.offset + strtab.size);
  const sections = [];
  let imageEnd = is64 ? 64 : 52;
  for (const sh of sectionHeaders) {
    let name = "";
    if (sh.nameOffset < strBytes.length) {
      let end = sh.nameOffset;
      while (end < strBytes.length && strBytes[end] !== 0) end += 1;
      name = strBytes.subarray(sh.nameOffset, end).toString("utf8");
    }
    const nobits = sh.type === 8; // SHT_NOBITS
    let fileSize = 0;
    if (!nobits && sh.size > 0) {
      if (sh.offset + sh.size > buffer.length) {
        throw new LedgerError("BAD_CONTAINER", `ELF section ${name || "?"} extends past end of file`);
      }
      fileSize = sh.size;
      imageEnd = Math.max(imageEnd, sh.offset + sh.size);
    }
    sections.push({
      name,
      aliases: name ? [name] : [],
      vma: sh.addr,
      fileOffset: sh.offset,
      size: sh.size,
      fileSize,
      nobits,
      alloc: (sh.flags & 2) !== 0, // SHF_ALLOC
      writable: (sh.flags & 1) !== 0,
      executable: (sh.flags & 4) !== 0,
      type: sh.type,
    });
  }
  if (e_phoff > 0 && e_phnum > 0) {
    if (e_phentsize < (is64 ? 56 : 32)) throw new LedgerError("BAD_CONTAINER", "ELF program header entry too small");
    checkBounds(buffer, e_phoff, e_phentsize * e_phnum, "ELF program headers", "BAD_CONTAINER");
    imageEnd = Math.max(imageEnd, e_phoff + e_phentsize * e_phnum);
    for (let i = 0; i < e_phnum; i += 1) {
      const at = e_phoff + i * e_phentsize;
      if (is64) {
        const p_offset = readU64(buffer, at + 8, little);
        const p_filesz = readU64(buffer, at + 32, little);
        if (p_offset + p_filesz > buffer.length) {
          throw new LedgerError("BAD_CONTAINER", "ELF program segment extends past end of file");
        }
        imageEnd = Math.max(imageEnd, p_offset + p_filesz);
      } else {
        const p_offset = readU32(buffer, at + 4, little);
        const p_filesz = readU32(buffer, at + 16, little);
        if (p_offset + p_filesz > buffer.length) {
          throw new LedgerError("BAD_CONTAINER", "ELF program segment extends past end of file");
        }
        imageEnd = Math.max(imageEnd, p_offset + p_filesz);
      }
    }
  }
  if (e_shoff > 0) {
    const shEnd = e_shoff + e_shentsize * e_shnum;
    checkBounds(buffer, e_shoff, e_shentsize * e_shnum, "ELF section header table", "BAD_CONTAINER");
    imageEnd = Math.max(imageEnd, shEnd);
  }
  imageEnd = Math.min(imageEnd, buffer.length);
  const machine = buffer.length >= 20 ? readU16(buffer, 18, little) : null;
  const arch = machine === 62 ? "x64" : machine === 183 ? "arm64" : machine === 3 ? "x86" : null;
  return {
    kind: "elf",
    bits: is64 ? 64 : 32,
    arch,
    machine,
    endian: little ? "little" : "big",
    fileBytes: buffer.length,
    imageEnd,
    imageBase: 0,
    sections,
  };
}

export function parsePeContainer(buffer) {
  if (buffer.length < 64 || buffer[0] !== 0x4d || buffer[1] !== 0x5a) {
    throw new LedgerError("BAD_CONTAINER", "not a PE/MZ file");
  }
  const pe = readU32(buffer, 0x3c, true);
  checkBounds(buffer, pe, 24, "PE header", "BAD_CONTAINER");
  if (buffer.subarray(pe, pe + 4).toString("latin1") !== "PE\0\0") {
    throw new LedgerError("BAD_CONTAINER", "missing PE signature");
  }
  const sectionCount = readU16(buffer, pe + 6, true);
  const optSize = readU16(buffer, pe + 20, true);
  const opt = pe + 24;
  checkBounds(buffer, opt, optSize, "PE optional header", "BAD_CONTAINER");
  const magic = readU16(buffer, opt, true);
  if (magic !== 0x10b && magic !== 0x20b) {
    throw new LedgerError("BAD_CONTAINER", `unsupported PE optional header magic 0x${magic.toString(16)}`);
  }
  const is64 = magic === 0x20b;
  if (optSize < 64) throw new LedgerError("BAD_CONTAINER", "PE optional header too small");
  const imageBase = is64 ? readU64(buffer, opt + 24, true) : readU32(buffer, opt + 28, true);
  const sizeOfHeaders = readU32(buffer, opt + 60, true);
  const table = opt + optSize;
  checkBounds(buffer, table, sectionCount * 40, "PE section table", "BAD_CONTAINER");
  const sections = [];
  let imageEnd = Math.max(sizeOfHeaders, table + sectionCount * 40);
  for (let i = 0; i < sectionCount; i += 1) {
    const at = table + i * 40;
    let end = at;
    while (end < at + 8 && buffer[end] !== 0) end += 1;
    const name = buffer.subarray(at, end).toString("utf8");
    const virtualSize = readU32(buffer, at + 8, true);
    const virtualAddress = readU32(buffer, at + 12, true);
    const rawSize = readU32(buffer, at + 16, true);
    const rawPointer = readU32(buffer, at + 20, true);
    const characteristics = readU32(buffer, at + 36, true);
    let fileSize = 0;
    if (rawSize > 0) {
      if (rawPointer + rawSize > buffer.length) {
        throw new LedgerError("BAD_CONTAINER", `PE section ${name} extends past end of file`);
      }
      fileSize = rawSize;
      imageEnd = Math.max(imageEnd, rawPointer + rawSize);
    }
    sections.push({
      name,
      aliases: [name, `${name}:${virtualAddress.toString(16)}`],
      vma: virtualAddress, // RVA; map address bias can be 0 or ImageBase
      fileOffset: rawPointer,
      size: Math.max(virtualSize, rawSize),
      fileSize,
      nobits: fileSize === 0,
      alloc: (characteristics & 0x00000200) !== 0 || (characteristics & 0x00000020) !== 0,
      writable: (characteristics & 0x80000000) !== 0,
      executable: (characteristics & 0x20000000) !== 0,
      type: characteristics,
    });
  }
  // A final attribute certificate table (Authenticode) is an overlay, not part
  // of the mapped image. imageEnd stays below it when present.
  imageEnd = Math.min(imageEnd, buffer.length);
  const machine = readU16(buffer, pe + 4, true);
  const arch = machine === 0x8664 ? "x64" : machine === 0xaa64 ? "arm64" : machine === 0x14c ? "x86" : null;
  return {
    kind: "pe",
    bits: is64 ? 64 : 32,
    arch,
    machine,
    fileBytes: buffer.length,
    imageEnd,
    imageBase,
    sizeOfHeaders,
    sections,
  };
}

export function parseMachOContainer(buffer) {
  if (buffer.length < 28) throw new LedgerError("BAD_CONTAINER", "file too small for Mach-O header");
  const magic = buffer.readUInt32LE(0);
  let bits, headerSize, little = true;
  if (magic === 0xfeedfacf) {
    bits = 64;
    headerSize = 32;
  } else if (magic === 0xfeedface) {
    bits = 32;
    headerSize = 28;
  } else if (magic === 0xbebafeca || magic === 0xcafebabe) {
    throw new LedgerError("BAD_CONTAINER", "universal/fat Mach-O files are not supported; pass the slice");
  } else if (magic === 0xcffaedfe) {
    throw new LedgerError("BAD_CONTAINER", "big-endian Mach-O is not supported");
  } else {
    throw new LedgerError("BAD_CONTAINER", "not a Mach-O file");
  }
  const ncmds = readU32(buffer, 16, little);
  const sizeofcmds = readU32(buffer, 20, little);
  checkBounds(buffer, headerSize, sizeofcmds, "Mach-O load commands", "BAD_CONTAINER");
  let cursor = headerSize;
  let imageEnd = headerSize + sizeofcmds;
  const sections = [];
  for (let i = 0; i < ncmds; i += 1) {
    checkBounds(buffer, cursor, 8, "Mach-O load command", "BAD_CONTAINER");
    const cmd = readU32(buffer, cursor, little);
    const cmdsize = readU32(buffer, cursor + 4, little);
    if (cmdsize < 8 || cursor + cmdsize > headerSize + sizeofcmds) {
      throw new LedgerError("BAD_CONTAINER", "invalid Mach-O load command size");
    }
    if (cmd === 0x19 && bits === 64) { // LC_SEGMENT_64
      if (cmdsize < 72) throw new LedgerError("BAD_CONTAINER", "truncated LC_SEGMENT_64");
      const segname = readCString(buffer, cursor + 8, 16);
      const vmaddr = readU64(buffer, cursor + 24, little);
      const vmsize = readU64(buffer, cursor + 32, little);
      const fileoff = readU64(buffer, cursor + 40, little);
      const filesize = readU64(buffer, cursor + 48, little);
      const nsects = readU32(buffer, cursor + 64, little);
      if (fileoff + filesize > buffer.length) {
        throw new LedgerError("BAD_CONTAINER", `Mach-O segment ${segname} extends past end of file`);
      }
      imageEnd = Math.max(imageEnd, fileoff + filesize);
      const secBase = cursor + 72;
      if (nsects > 0) checkBounds(buffer, secBase, nsects * 80, "Mach-O sections", "BAD_CONTAINER");
      for (let j = 0; j < nsects; j += 1) {
        const at = secBase + j * 80;
        const sectname = readCString(buffer, at, 16);
        const seg = readCString(buffer, at + 16, 16);
        const addr = readU64(buffer, at + 32, little);
        const size = readU64(buffer, at + 40, little);
        const offset = readU32(buffer, at + 48, little);
        const flags = readU32(buffer, at + 64, little);
        const typeBits = flags & 0xff;
        const zerofill = typeBits === 0x1 || typeBits === 0xc || typeBits === 0x12;
        let fileSize = 0;
        if (!zerofill && size > 0) {
          if (offset + size > buffer.length) {
            throw new LedgerError("BAD_CONTAINER", `Mach-O section ${sectname} extends past end of file`);
          }
          fileSize = size;
          imageEnd = Math.max(imageEnd, offset + size);
        }
        sections.push({
          name: sectname || `${seg},${sectname}`,
          aliases: [sectname, `${seg},${sectname}`, `${seg}.${sectname}`],
          vma: addr,
          fileOffset: offset,
          size,
          fileSize,
          nobits: zerofill,
          alloc: true,
          writable: false,
          executable: seg === "__TEXT",
          type: flags,
          segment: seg,
        });
      }
    } else if (cmd === 0x1 && bits === 32) { // LC_SEGMENT
      if (cmdsize < 56) throw new LedgerError("BAD_CONTAINER", "truncated LC_SEGMENT");
      const segname = readCString(buffer, cursor + 8, 16);
      const fileoff = readU32(buffer, cursor + 32, little);
      const filesize = readU32(buffer, cursor + 36, little);
      const nsects = readU32(buffer, cursor + 48, little);
      if (fileoff + filesize > buffer.length) {
        throw new LedgerError("BAD_CONTAINER", `Mach-O segment ${segname} extends past end of file`);
      }
      imageEnd = Math.max(imageEnd, fileoff + filesize);
      const secBase = cursor + 56;
      if (nsects > 0) checkBounds(buffer, secBase, nsects * 68, "Mach-O sections", "BAD_CONTAINER");
      for (let j = 0; j < nsects; j += 1) {
        const at = secBase + j * 68;
        const sectname = readCString(buffer, at, 16);
        const seg = readCString(buffer, at + 16, 16);
        const addr = readU32(buffer, at + 32, little);
        const size = readU32(buffer, at + 36, little);
        const offset = readU32(buffer, at + 40, little);
        const flags = readU32(buffer, at + 56, little);
        const typeBits = flags & 0xff;
        const zerofill = typeBits === 0x1 || typeBits === 0xc || typeBits === 0x12;
        let fileSize = 0;
        if (!zerofill && size > 0) {
          if (offset + size > buffer.length) {
            throw new LedgerError("BAD_CONTAINER", `Mach-O section ${sectname} extends past end of file`);
          }
          fileSize = size;
          imageEnd = Math.max(imageEnd, offset + size);
        }
        sections.push({
          name: sectname || `${seg},${sectname}`,
          aliases: [sectname, `${seg},${sectname}`, `${seg}.${sectname}`],
          vma: addr,
          fileOffset: offset,
          size,
          fileSize,
          nobits: zerofill,
          alloc: true,
          writable: false,
          executable: seg === "__TEXT",
          type: flags,
          segment: seg,
        });
      }
    }
    cursor += cmdsize;
  }
  imageEnd = Math.min(imageEnd, buffer.length);
  const cpuType = buffer.length >= 8 ? readU32(buffer, 4, true) : null;
  const arch = cpuType === 0x01000007 ? "x64" : cpuType === 0x0100000c ? "arm64" : cpuType === 7 ? "x86" : null;
  return {
    kind: "macho",
    bits,
    arch,
    cpuType,
    endian: "little",
    fileBytes: buffer.length,
    imageEnd,
    imageBase: 0,
    sections,
  };
}

export function parseContainer(buffer) {
  if (buffer.length >= 4 && buffer[0] === 0x7f && buffer[1] === 0x45 && buffer[2] === 0x4c && buffer[3] === 0x46) {
    return parseElfContainer(buffer);
  }
  if (buffer.length >= 2 && buffer[0] === 0x4d && buffer[1] === 0x5a) {
    return parsePeContainer(buffer);
  }
  const magic = buffer.length >= 4 ? buffer.readUInt32LE(0) : 0;
  if (magic === 0xfeedfacf || magic === 0xfeedface || magic === 0xbebafeca || magic === 0xcafebabe || magic === 0xcffaedfe) {
    return parseMachOContainer(buffer);
  }
  return {
    kind: "unknown",
    arch: null,
    fileBytes: buffer.length,
    imageEnd: buffer.length,
    imageBase: 0,
    sections: [],
  };
}

function findContainerSection(container, mapSectionName) {
  const matches = container.sections.filter((section) =>
    section.name === mapSectionName || (section.aliases && section.aliases.includes(mapSectionName)));
  if (matches.length === 1) return matches[0];
  if (matches.length > 1) {
    return matches.find((section) => section.size > 0) ?? matches[0];
  }
  // A few linkers label sections by segment+section with a different separator.
  const normalized = mapSectionName.replace(/\./g, ",");
  return container.sections.find((section) =>
    section.name === normalized || (section.aliases && section.aliases.includes(normalized))) ?? null;
}

class MapState {
  constructor(options = {}) {
    this.mapPath = options.mapPath ?? null;
    this.mapSha256 = options.mapSha256 ?? null;
    this.container = options.container ?? null;
    this.fileMode = Boolean(this.container);
    if (this.container && this.container.kind === "unknown") {
      throw new LedgerError("MAP_REQUIRES_CONTAINER", "linker map attribution needs a recognized ELF, PE or Mach-O runtime file");
    }
    if (options.runtimeBytes !== undefined && !Number.isSafeInteger(options.runtimeBytes)) {
      throw new LedgerError("BAD_ARGUMENT", "runtimeBytes must be a non-negative integer");
    }
    this.totalFileBytes = this.fileMode ? (options.runtimeBytes ?? this.container.fileBytes) : null;
    if (this.fileMode && this.totalFileBytes < 0) {
      throw new LedgerError("BAD_ARGUMENT", "runtimeBytes must be non-negative");
    }
    this.started = false;
    this.finished = false;
    this.lineNo = 0;
    this.section = null;
    this.currentInput = null;
    this.inputs = [];
    this.sections = [];
    this.claims = [];
    this.ownerMetrics = new Map();
    this.stats = {
      lines: 0,
      sections: 0,
      inputs: 0,
      symbols: 0,
      zeroSizeSymbols: 0,
      duplicateSymbolRows: 0,
      foldedRanges: 0,
      foldedBytes: 0,
      symbolAttributedBytes: 0,
      inputAttributedBytes: 0,
      sectionGapBytes: 0,
      overlappedInputBytes: 0,
      sharedBytes: 0,
      clippedInputBytes: 0,
      clippedSymbolBytes: 0,
      tlsRelativeSymbols: 0,
      repeatedSymbolRanges: 0,
    };
    this.warnings = [];
    this.sharedSegments = [];
    this.bias = null;
    this.containerKind = this.container?.kind ?? "address-space";
    this.mapVirtualBytes = 0;
    this.nonFileMapBytes = 0;
    this.matchedSections = 0;
  }

  addWarning(message, detail = undefined) {
    if (this.warnings.length >= 50) return;
    const entry = detail === undefined ? { message } : { message, ...detail };
    this.warnings.push(entry);
  }

  metric(owner, category) {
    const key = `${owner}\u0000${category}`;
    let entry = this.ownerMetrics.get(key);
    if (!entry) {
      entry = {
        owner,
        category,
        bytes: 0,
        symbolBytes: 0,
        inputOnlyBytes: 0,
        foldedBytes: 0,
        duplicateSymbolRows: 0,
        actualSymbolBytes: 0,
      };
      this.ownerMetrics.set(key, entry);
    }
    return entry;
  }

  startInput(line, fields) {
    if (this.currentInput) this.finishInput();
    const raw = fields.name;
    const { owner, category, reason } = categorizeInput(raw, this.section.name);
    if (fields.vma + fields.size < fields.vma) {
      throw new LedgerError("MALFORMED_MAP", `input section size overflows VMA at line ${line}`, { line });
    }
    this.currentInput = {
      line,
      vma: fields.vma,
      lma: fields.lma,
      size: fields.size,
      align: fields.align,
      rawName: raw,
      owner,
      category,
      reason,
      symbolRanges: new Map(),
      firstSymbolRawVma: null,
      firstSymbolRawEnd: null,
    };
  }

  addSymbol(line, fields) {
    if (fields.size === 0) {
      this.stats.zeroSizeSymbols += 1;
      return;
    }
    if (!this.currentInput) {
      throw new LedgerError("MALFORMED_MAP", `symbol line without an input section at line ${line}`, { line });
    }
    this.stats.symbols += 1;
    const input = this.currentInput;
    const key = `${fields.vma}:${fields.size}`;
    let range = input.symbolRanges.get(key);
    if (!range) {
      range = { rawVma: fields.vma, size: fields.size, names: new Set(), rows: 0 };
      input.symbolRanges.set(key, range);
      if (input.firstSymbolRawVma === null) {
        input.firstSymbolRawVma = fields.vma;
        input.firstSymbolRawEnd = fields.vma + fields.size;
      }
    }
    range.rows += 1;
    if (!range.names.has(fields.name)) range.names.add(fields.name);
  }

  finishInput() {
    const input = this.currentInput;
    this.currentInput = null;
    if (!input) return;
    this.inputs.push(input);
  }

  finishSection() {
    this.finishInput();
    if (!this.section) return;
    const section = this.section;
    this.section = null;
    const inputs = this.inputs;
    this.inputs = [];
    this.stats.inputs += inputs.length;
    this.stats.sections += 1;
    this.sections.push({ section, inputs });
  }

  finalizeRawSection(section, inputs) {
    // Compute symbol/fold statistics for each input and clip inputs to section.
    const secStart = section.vma;
    const secEnd = section.vma + section.size;
    this.mapVirtualBytes += section.size;
    for (const input of inputs) {
      let start = input.vma;
      let end = input.vma + input.size;
      if (start < secStart || end > secEnd) {
        const clipped = Math.max(0, Math.min(end, secEnd) - Math.max(start, secStart));
        this.stats.clippedInputBytes += input.size - clipped;
        start = Math.max(start, secStart);
        end = Math.min(end, secEnd);
        if (this.stats.clippedInputBytes > 0 && this.warnings.length < 20) {
          this.addWarning("input section extends outside its output section", {
            section: section.name, input: input.rawName, line: input.line,
          });
        }
      }
      input.clippedStart = start;
      input.clippedEnd = Math.max(start, end);
      if (input.clippedEnd < input.clippedStart) input.clippedEnd = input.clippedStart;
      const symbol = this.symbolStatsForInput(section, input);
      input.symbolBytes = symbol.coverage;
      input.foldedBytes = symbol.foldedBytes;
      input.symbolOverlapBytes = symbol.overlapBytes;
      input.duplicateSymbolRows = symbol.duplicateRows;
      input.foldedRanges = symbol.foldedRanges;
      input.repeatedRanges = symbol.repeatedRanges;
    }
  }

  symbolStatsForInput(section, input) {
    const inputStart = input.vma;
    const inputSize = input.size;
    const inputEnd = inputStart + inputSize;
    const sectionStart = section.vma;
    const sectionEnd = section.vma + section.size;
    const normalized = [];
    let foldedRanges = 0;
    let foldedBytes = 0;
    let duplicateRows = 0;
    let repeatedRanges = 0;
    let tlsRelativeCount = 0;
    const rawEntries = [...input.symbolRanges.entries()].sort((a, b) => a[1].rawVma - b[1].rawVma || a[1].size - b[1].size);
    for (const [, range] of rawEntries) {
      duplicateRows += range.rows > 1 ? range.rows - 1 : 0;
      if (range.rows > 1) repeatedRanges += 1;
      let mappedStart = range.rawVma;
      let mappedEnd = mappedStart + range.size;
      let relative = false;
      if (!(mappedStart >= inputStart && mappedEnd <= inputEnd)) {
        // lld prints TLS symbol offsets relative to the TLS block rather than
        // as the output section VMA. Try section-relative first, then map the
        // first raw symbol of this input to the input start.
        const sectionRelativeStart = sectionStart + range.rawVma;
        if (sectionRelativeStart >= inputStart && sectionRelativeStart + range.size <= inputEnd) {
          mappedStart = sectionRelativeStart;
          mappedEnd = mappedStart + range.size;
          relative = true;
        } else if (input.firstSymbolRawVma !== null) {
          const delta = range.rawVma - input.firstSymbolRawVma;
          mappedStart = inputStart + delta;
          mappedEnd = mappedStart + range.size;
          relative = true;
        } else {
          mappedStart = inputStart;
          mappedEnd = inputStart + range.size;
          relative = true;
        }
        if (relative && range.rawVma < inputStart) tlsRelativeCount += 1;
      }
      if (!(mappedStart >= inputStart && mappedEnd <= inputEnd)) {
        this.stats.clippedSymbolBytes += Math.max(0, range.size - Math.max(0, Math.min(mappedEnd, inputEnd) - Math.max(mappedStart, inputStart)));
        this.addWarning("symbol extends outside its input section", {
          section: section.name, input: input.rawName, symbol: [...range.names][0]?.slice(0, 120),
        });
      }
      const relStart = Math.max(0, Math.min(inputSize, mappedStart - inputStart));
      const relEnd = Math.max(relStart, Math.min(inputSize, mappedEnd - inputStart));
      if (relEnd > relStart) normalized.push({ start: relStart, end: relEnd, range });
    }
    if (tlsRelativeCount > 0) {
      this.stats.tlsRelativeSymbols += tlsRelativeCount;
      this.metric(input.owner, input.category).actualSymbolBytes += 0;
    }
    // Union coverage and overlap detection.
    normalized.sort((a, b) => a.start - b.start || a.end - b.end);
    let coverage = 0;
    let overlapBytes = 0;
    let cursor = 0;
    for (let i = 0; i < normalized.length; i += 1) {
      const item = normalized[i];
      if (item.start < cursor) overlapBytes += Math.min(item.end, cursor) - item.start;
      if (item.end > Math.max(cursor, item.start)) {
        coverage += item.end - Math.max(cursor, item.start);
        cursor = item.end;
      }
      const distinctNames = item.range.names.size;
      const repeated = item.range.rows > 1;
      if (distinctNames > 1 || repeated) {
        foldedBytes += item.end - item.start; // refined by union below for most maps; folded ranges rarely overlap
        if (repeated) repeatedRanges += 1;
        if (distinctNames > 1) foldedRanges += 1;
      }
    }
    // Folded intervals are typically already disjoint; account for duplicates only once.
    const foldedIntervals = normalized.filter((item) => item.range.names.size > 1 || item.range.rows > 1)
      .map((item) => [item.start, item.end]).sort((a, b) => a[0] - b[0] || a[1] - b[1]);
    let foldedUnion = 0;
    let foldedCursor = 0;
    for (const [s, e] of foldedIntervals) {
      if (e <= foldedCursor) continue;
      foldedUnion += e - Math.max(s, foldedCursor);
      foldedCursor = e;
    }
    const metrics = this.metric(input.owner, input.category);
    metrics.duplicateSymbolRows += duplicateRows;
    metrics.foldedBytes += foldedUnion;
    metrics.symbolBytes += coverage;
    this.stats.duplicateSymbolRows += duplicateRows;
    this.stats.repeatedSymbolRanges += repeatedRanges;
    this.stats.foldedRanges += foldedRanges;
    this.stats.foldedBytes += foldedUnion;
    this.stats.symbolAttributedBytes += coverage;
    if (input.clippedEnd > input.clippedStart) {
      const inputLen = input.clippedEnd - input.clippedStart;
      const inputOnly = Math.max(0, inputLen - coverage);
      metrics.inputOnlyBytes += inputOnly;
      this.stats.inputAttributedBytes += inputOnly;
    }
    return { coverage, foldedBytes: foldedUnion, overlapBytes, duplicateRows, foldedRanges, repeatedRanges };
  }

  emitSectionClaims() {
    for (const { section, inputs } of this.sections) this.finalizeRawSection(section, inputs);
    // Match container sections and process each map output section.
    const container = this.container;
    const fileMode = this.fileMode;
    let bias = this.bias;
    for (const { section: mapSection, inputs } of this.sections) {
      let containerSection = null;
      let fileCapacityStartVma = null;
      let fileCapacityEndVma = null;
      if (fileMode) {
        containerSection = findContainerSection(container, mapSection.name);
        if (!containerSection) {
          throw new LedgerError(
            "MAP_CONTAINER_MISMATCH",
            `map section ${JSON.stringify(mapSection.name)} has no matching section in ${container.kind} runtime file`,
            { section: mapSection.name },
          );
        }
        const sectionBias = mapSection.vma - containerSection.vma;
        if (bias === null) bias = sectionBias;
        else if (bias !== sectionBias) {
          throw new LedgerError(
            "MAP_CONTAINER_MISMATCH",
            `map section ${mapSection.name} has inconsistent address bias ${sectionBias} (expected ${bias})`,
          );
        }
        this.matchedSections += 1;
        if (mapSection.vma + mapSection.size > containerSection.vma + bias + containerSection.size &&
            mapSection.size > containerSection.size) {
          throw new LedgerError(
            "MAP_CONTAINER_MISMATCH",
            `map section ${mapSection.name} is larger than the container section`,
          );
        }
        fileCapacityStartVma = containerSection.vma + bias;
        fileCapacityEndVma = fileCapacityStartVma + Math.min(mapSection.size, containerSection.fileSize);
        if (containerSection.nobits || containerSection.fileSize === 0) {
          fileCapacityEndVma = fileCapacityStartVma;
        }
      }
      const secStart = mapSection.vma;
      const secEnd = mapSection.vma + mapSection.size;
      const segments = [];
      const emit = (start, end, owner, category, reason = undefined, extra = {}) => {
        if (end <= start) return;
        segments.push({ start, end, owner, category, reason, ...extra });
      };
      // Clip inputs and sort.
      const clippedInputs = [];
      for (const input of inputs) {
        if (input.clippedEnd > input.clippedStart) {
          clippedInputs.push(input);
        } else if (input.size > 0) {
          // Fully outside section; still credit zero bytes and record warning already emitted.
        }
      }
      clippedInputs.sort((a, b) => a.clippedStart - b.clippedStart || a.clippedEnd - b.clippedEnd);
      let hasOverlap = false;
      let maxEnd = secStart;
      for (const input of clippedInputs) {
        if (input.clippedStart < maxEnd) {
          hasOverlap = true;
          break;
        }
        maxEnd = Math.max(maxEnd, input.clippedEnd);
      }
      if (!hasOverlap) {
        let cursor = secStart;
        for (const input of clippedInputs) {
          if (input.clippedStart > cursor) {
            this.stats.sectionGapBytes += input.clippedStart - cursor;
            emit(cursor, input.clippedStart, "section-gap", "unknown", "section-gap");
          }
          emit(input.clippedStart, input.clippedEnd, input.owner, input.category, input.reason);
          cursor = Math.max(cursor, input.clippedEnd);
        }
        if (cursor < secEnd) {
          this.stats.sectionGapBytes += secEnd - cursor;
          emit(cursor, secEnd, "section-gap", "unknown", "section-gap");
        }
      } else {
        const events = [];
        for (const input of clippedInputs) {
          events.push([input.clippedStart, 1, input]);
          events.push([input.clippedEnd, -1, input]);
        }
        events.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
        const active = new Set();
        let prev = secStart;
        let idx = 0;
        while (idx < events.length) {
          const pos = Math.min(secEnd, Math.max(secStart, events[idx][0]));
          if (pos > prev) {
            if (active.size === 0) {
              this.stats.sectionGapBytes += pos - prev;
              emit(prev, pos, "section-gap", "unknown", "section-gap");
            } else {
              const owners = new Set();
              const categories = new Set();
              const reasons = new Set();
              for (const input of active) {
                owners.add(input.owner);
                categories.add(input.category);
                reasons.add(input.reason ?? null);
              }
              if (owners.size === 1 && categories.size === 1) {
                const only = active.values().next().value;
                emit(prev, pos, only.owner, only.category, only.reason);
              } else {
                this.stats.overlappedInputBytes += pos - prev;
                this.stats.sharedBytes += pos - prev;
                this.sharedSegmentCount = (this.sharedSegmentCount ?? 0) + 1;
                if (this.sharedSegments.length < 20) {
                  this.sharedSegments.push({
                    start: prev, end: pos, bytes: pos - prev,
                    owners: [...owners].slice(0, 8), categories: [...categories],
                    reason: "overlapping-input-sections",
                  });
                }
                emit(prev, pos, "shared", "shared", "overlapping-input-sections");
              }
            }
          }
          prev = pos;
          while (idx < events.length && events[idx][0] === pos) {
            const [, kind, input] = events[idx];
            if (kind === 1) active.add(input);
            else active.delete(input);
            idx += 1;
          }
        }
        if (prev < secEnd) {
          this.stats.sectionGapBytes += secEnd - prev;
          emit(prev, secEnd, "section-gap", "unknown", "section-gap");
        }
      }
      // Convert segments to file claims / virtual claims and section summary.
      const sectionCategories = emptyCategoryMap();
      for (const segment of segments) {
        const length = segment.end - segment.start;
        if (length <= 0) continue;
        let claim = null;
        if (fileMode) {
          if (containerSection.nobits || containerSection.fileSize === 0) {
            this.nonFileMapBytes += length;
            continue;
          }
          const relStart = segment.start - fileCapacityStartVma;
          const relEnd = segment.end - fileCapacityStartVma;
          const clippedStart = Math.max(0, relStart);
          const clippedEnd = Math.min(containerSection.fileSize, relEnd);
          if (relEnd <= 0 || relStart >= containerSection.fileSize) {
            this.nonFileMapBytes += length;
            continue;
          }
          const nonFile = length - Math.max(0, clippedEnd - clippedStart);
          if (nonFile > 0) this.nonFileMapBytes += nonFile;
          if (clippedEnd <= clippedStart) continue;
          const fileStart = containerSection.fileOffset + clippedStart;
          const fileEnd = containerSection.fileOffset + clippedEnd;
          if (fileStart < 0 || fileEnd > this.totalFileBytes) {
            throw new LedgerError(
              "MAP_CONTAINER_MISMATCH",
              `map section ${mapSection.name} maps outside the runtime file (${fileStart}..${fileEnd} > ${this.totalFileBytes})`,
            );
          }
          claim = {
            start: fileStart,
            end: fileEnd,
            owner: segment.owner,
            category: segment.category,
            reason: segment.reason,
            section: mapSection.name,
          };
        } else {
          claim = {
            start: segment.start,
            end: segment.end,
            owner: segment.owner,
            category: segment.category,
            reason: segment.reason,
            section: mapSection.name,
          };
        }
        this.claims.push(claim);
      }
      // Per-section summary is useful for diagnostics; computed from virtual segments.
      for (const segment of segments) {
        const length = segment.end - segment.start;
        if (length > 0) sectionCategories[segment.category] = (sectionCategories[segment.category] ?? 0) + length;
      }
      const sectionFileBytes = fileMode
        ? Math.max(0, Math.min(mapSection.size, containerSection?.fileSize ?? 0))
        : mapSection.size;
      this.sectionSummary ??= [];
      this.sectionSummary.push({
        name: mapSection.name,
        vma: mapSection.vma,
        lma: mapSection.lma,
        size: mapSection.size,
        align: mapSection.align,
        fileBytes: sectionFileBytes,
        virtualOnlyBytes: mapSection.size - sectionFileBytes,
        categories: sectionCategories,
      });
    }
    this.bias = bias;
  }

  resolveClaims() {
    if (this.finished) return;
    this.finished = true;
    this.explodeClaims();
    const claims = this.claims;
    claims.sort((a, b) => a.start - b.start || a.end - b.end);
    const events = [];
    let claimId = 0;
    for (const claim of claims) {
      if (claim.end <= claim.start) continue;
      events.push({ pos: claim.start, add: true, claim, id: claimId });
      events.push({ pos: claim.end, add: false, claim, id: claimId });
      claimId += 1;
    }
    events.sort((a, b) => a.pos - b.pos || (a.add ? 1 : -1));
    const active = new Map();
    const categories = emptyCategoryMap();
    const residual = [];
    let coveredBytes = 0;
    let prev = null;
    let idx = 0;
    const pushSegment = (start, end, owner, category, reason) => {
      if (end <= start) return;
      const last = residual.length ? residual[residual.length - 1] : null;
      if (last && last.end === start && last.owner === owner && last.category === category && last.reason === reason) {
        last.end = end;
      } else {
        residual.push({ start, end, owner, category, reason });
      }
    };
    while (idx < events.length) {
      const pos = events[idx].pos;
      if (prev !== null && pos > prev) {
        const length = pos - prev;
        if (active.size === 0) {
          // Gap between claims in address-space mode is not part of any section;
          // file mode gaps are reported later as unmapped-file bytes.
        } else if (active.size === 1) {
          const claim = active.values().next().value;
          categories[claim.category] = (categories[claim.category] ?? 0) + length;
          pushSegment(prev, pos, claim.owner, claim.category, claim.reason);
          const metrics = this.metric(claim.owner, claim.category);
          metrics.bytes += length;
          coveredBytes += length;
        } else {
          const owners = new Set();
          const cats = new Set();
          for (const claim of active.values()) {
            owners.add(claim.owner);
            cats.add(claim.category);
          }
          if (owners.size === 1 && cats.size === 1) {
            const claim = active.values().next().value;
            categories[claim.category] = (categories[claim.category] ?? 0) + length;
            pushSegment(prev, pos, claim.owner, claim.category, claim.reason);
            const metrics = this.metric(claim.owner, claim.category);
            metrics.bytes += length;
            coveredBytes += length;
          } else {
            categories.shared = (categories.shared ?? 0) + length;
            pushSegment(prev, pos, "shared", "shared", "overlapping-claims");
            const metrics = this.metric("shared", "shared");
            metrics.bytes += length;
            coveredBytes += length;
            this.stats.sharedBytes += length;
            this.sharedSegmentCount = (this.sharedSegmentCount ?? 0) + 1;
            if (this.sharedSegments.length < 20) {
              this.sharedSegments.push({
                start: prev, end: pos, bytes: length,
                owners: [...owners].slice(0, 8), categories: [...cats],
                reason: "overlapping-claims",
              });
            }
          }
        }
      }
      prev = pos;
      while (idx < events.length && events[idx].pos === pos) {
        const event = events[idx];
        if (event.add) active.set(event.id, event.claim);
        else active.delete(event.id);
        idx += 1;
      }
    }
    let totalBytes;
    let unmappedBytes = 0;
    if (this.fileMode) {
      totalBytes = this.totalFileBytes;
      const uncovered = totalBytes - coveredBytes;
      if (uncovered < 0) {
        throw new LedgerError("INTERNAL", `map attribution double counted file bytes (${coveredBytes} > ${totalBytes})`);
      }
      if (uncovered > 0) {
        unmappedBytes = uncovered;
        categories.unknown = (categories.unknown ?? 0) + uncovered;
        const metrics = this.metric("unmapped-file", "unknown");
        metrics.bytes += uncovered;
        residual.push({ start: 0, end: uncovered, owner: "unmapped-file", category: "unknown", reason: "unmapped-file" });
      }
    } else {
      totalBytes = coveredBytes;
    }
    // Reconcile categories against total exactly.
    let categorySum = 0;
    for (const category of CATEGORIES) {
      if (!Number.isSafeInteger(categories[category])) {
        throw new LedgerError("INTERNAL", `invalid category count for ${category}`);
      }
      categorySum += categories[category];
    }
    if (categorySum !== totalBytes) {
      throw new LedgerError("INTERNAL", `category sum ${categorySum} does not equal total ${totalBytes}`);
    }
    const unknownReasons = {};
    for (const segment of residual) {
      if (segment.category !== "unknown") continue;
      const key = segment.reason ?? "unknown";
      unknownReasons[key] = (unknownReasons[key] ?? 0) + (segment.end - segment.start);
    }
    const owners = [...this.ownerMetrics.values()]
      .filter((entry) => entry.bytes > 0 || entry.symbolBytes > 0 || entry.inputOnlyBytes > 0 || entry.foldedBytes > 0)
      .sort((a, b) => b.bytes - a.bytes || b.symbolBytes - a.symbolBytes || a.owner.localeCompare(b.owner))
      .map((entry) => ({
        owner: entry.owner,
        category: entry.category,
        bytes: entry.bytes,
        symbolBytes: entry.symbolBytes,
        inputOnlyBytes: entry.inputOnlyBytes,
        foldedBytes: entry.foldedBytes,
        duplicateSymbolRows: entry.duplicateSymbolRows,
      }));
    this.result = {
      format: "lld",
      path: this.mapPath,
      sha256: this.mapSha256,
      addressSpaceOnly: !this.fileMode,
      containerKind: this.containerKind,
      containerMatchedSections: this.matchedSections,
      totalBytes,
      mapVirtualBytes: this.mapVirtualBytes,
      nonFileMapBytes: this.nonFileMapBytes,
      mappedFileBytes: coveredBytes,
      uncoveredBytes: unmappedBytes,
      categories,
      unknownReasons,
      owners,
      sections: this.sectionSummary ?? [],
      diagnostics: {
        ...this.stats,
        sharedOverlapBytes: this.stats.sharedBytes,
        folded: {
          ranges: this.stats.foldedRanges,
          bytes: this.stats.foldedBytes,
          duplicateRows: this.stats.duplicateSymbolRows,
          repeatedRanges: this.stats.repeatedSymbolRanges,
        },
        shared: {
          bytes: this.stats.sharedBytes,
          segments: this.sharedSegmentCount ?? this.sharedSegments.length,
          examples: this.sharedSegments,
        },
        unknown: {
          bytes: categories.unknown,
          reasons: unknownReasons,
        },
        warnings: this.warnings,
      },
      stats: {
        lines: this.stats.lines,
        sections: this.stats.sections,
        inputs: this.stats.inputs,
        symbols: this.stats.symbols,
        zeroSizeSymbols: this.stats.zeroSizeSymbols,
      },
    };
  }

  explodeClaims() {
    // Reserve hook for future expansion of symbols into separate claims. The
    // per-input owner currently covers both symbol-backed and input-only bytes.
  }

  feedLine(rawLine) {
    const line = rawLine.endsWith("\r") ? rawLine.slice(0, -1) : rawLine;
    this.lineNo += 1;
    if (line.trim() === "") return;
    if (!this.started) {
      if (!LLD_HEADER.test(line)) {
        throw new LedgerError(
          "UNSUPPORTED_MAP_FORMAT",
          `unsupported linker map format at line ${this.lineNo}: expected lld columns "VMA LMA Size Align Out In Symbol"`,
        );
      }
      this.started = true;
      return;
    }
    this.stats.lines += 1;
    if (line.length < 49) {
      throw new LedgerError("MALFORMED_MAP", `truncated map line at line ${this.lineNo}`);
    }
    const vmaField = line.slice(0, 16).trim();
    const lmaField = line.slice(17, 33).trim();
    const sizeField = line.slice(34, 42).trim();
    const alignField = line.slice(43, 48).trim();
    if (!HEX.test(vmaField) || !HEX.test(lmaField) || !HEX.test(sizeField) || !/^[0-9]+$/.test(alignField)) {
      throw new LedgerError("MALFORMED_MAP", `invalid address/size columns at line ${this.lineNo}`);
    }
    const vma = parseHex(vmaField, "VMA", this.lineNo);
    const lma = parseHex(lmaField, "LMA", this.lineNo);
    const size = parseHex(sizeField, "size", this.lineNo);
    const align = parseDecimal(alignField, "alignment", this.lineNo);
    if (!Number.isSafeInteger(vma + size) || vma + size < vma) {
      throw new LedgerError("MALFORMED_MAP", `address range overflows at line ${this.lineNo}`);
    }
    const rest = line.slice(49);
    if (rest.trim() === "") {
      throw new LedgerError("MALFORMED_MAP", `missing name at line ${this.lineNo}`);
    }
    const leading = rest.length - rest.trimStart().length;
    const name = rest.slice(leading).trimEnd();
    if (leading === 0) {
      if (this.section) this.finishSection();
      if (name.length === 0) throw new LedgerError("MALFORMED_MAP", `empty section name at line ${this.lineNo}`);
      this.section = { name, vma, lma, size, align, line: this.lineNo };
      this.inputs = [];
    } else if (leading === 8) {
      if (!this.section) {
        throw new LedgerError("MALFORMED_MAP", `input section before any output section at line ${this.lineNo}`);
      }
      this.startInput(this.lineNo, { vma, lma, size, align, name });
    } else if (leading === 16) {
      this.addSymbol(this.lineNo, { vma, lma, size, align, name });
    } else {
      throw new LedgerError("MALFORMED_MAP", `invalid indentation (${leading} spaces) at line ${this.lineNo}`);
    }
  }

  finish() {
    if (!this.finished) {
      if (!this.started) {
        throw new LedgerError("MALFORMED_MAP", "empty linker map: missing lld header");
      }
      if (this.section) this.finishSection();
      this.emitSectionClaims();
      this.resolveClaims();
    }
    return this.result;
  }
}

export function attributeLldMapText(text, options = {}) {
  const state = new MapState(options);
  const lines = text.split(/\r?\n/);
  for (const line of lines) state.feedLine(line);
  return state.finish();
}

export async function attributeLldMapFile(mapPath, options = {}) {
  const stream = fs.createReadStream(mapPath, { encoding: "utf8" });
  const rl = readline.createInterface({ input: stream, crlfDelay: Infinity });
  const state = new MapState({ ...options, mapPath });
  try {
    for await (const line of rl) state.feedLine(line);
  } finally {
    rl.close();
    stream.destroy();
  }
  return state.finish();
}
