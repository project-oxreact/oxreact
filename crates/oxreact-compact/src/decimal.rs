// SPDX-License-Identifier: MIT
//! Locale-aware decimal formatting for the experimental realm. Keep the
//! formatter on the JS thread, owned by the bound format function.
use fixed_decimal::{Decimal, SignDisplay, UnsignedRoundingMode};
use icu_decimal::{DecimalFormatter, options::GroupingStrategy};
use icu_locale_core::Locale;
use rquickjs::{Ctx, Exception, Function, Object, Result};

fn formatter<'js>(
    ctx: Ctx<'js>,
    locale: String,
    grouping: String,
    sign: String,
    integer: i16,
    minimum: i16,
    maximum: i16,
) -> Result<Function<'js>> {
    let invalid = || Exception::throw_range(&ctx, "Unsupported decimal format");
    if !(1..=21).contains(&integer)
        || !(0..=100).contains(&minimum)
        || !(minimum..=100).contains(&maximum)
    {
        return Err(invalid());
    }
    let locale: Locale = locale.parse().map_err(|_| invalid())?;
    let grouping = match grouping.as_str() {
        "auto" => GroupingStrategy::Auto,
        "false" => GroupingStrategy::Never,
        "always" => GroupingStrategy::Always,
        "min2" => GroupingStrategy::Min2,
        _ => return Err(invalid()),
    };
    let sign = match sign.as_str() {
        "auto" => SignDisplay::Auto,
        "always" => SignDisplay::Always,
        "negative" => SignDisplay::Negative,
        "exceptZero" => SignDisplay::ExceptZero,
        "never" => SignDisplay::Never,
        _ => return Err(invalid()),
    };
    let format =
        DecimalFormatter::try_new(locale.into(), grouping.into()).map_err(|_| invalid())?;
    Function::new(ctx, move |ctx: Ctx<'js>, digits: String| {
        let mut value = Decimal::try_from_str(&digits)
            .map_err(|_| Exception::throw_range(&ctx, "Invalid decimal value"))?;
        value
            .absolute
            .round_with_mode(-maximum, UnsignedRoundingMode::HalfExpand);
        value.absolute.pad_start(integer);
        value.absolute.pad_end(-minimum);
        value.apply_sign_display(sign);
        Ok::<_, rquickjs::Error>(format.format_to_string(&value))
    })
}

pub(super) fn install<'js>(ctx: &Ctx<'js>, host: &Object<'js>) -> Result<()> {
    host.set("decimalFormatter", Function::new(ctx.clone(), formatter)?)?;
    host.set(
        "canonicalLocale",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, tag: String| {
            tag.parse::<Locale>()
                .map(|locale| locale.to_string())
                .map_err(|_| Exception::throw_range(&ctx, "Invalid locale"))
        })?,
    )
}
