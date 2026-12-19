// SPDX-License-Identifier: MIT
//! One fixed-calendar formatter per live JS instance, owned by its realm.
use icu_calendar::Gregorian;
use icu_datetime::{
    DateTimeFormatterPreferences, FixedCalendarDateTimeFormatter,
    fieldsets::builder::{DateFields, FieldSetBuilder},
    input::{Date, DateTime, Time},
    options::{Alignment, Length, TimePrecision, YearStyle},
    preferences::HourCycle,
};
use icu_locale_core::Locale;
use rquickjs::{Array, Ctx, Exception, Function, IntoJs, Object, Result, Value};
use std::fmt;
use writeable::{Part, PartsWrite, Writeable};

// Keep the datetime annotation surrounding nested decimal annotations.
// Preserve literal separators and directionality marks from the formatter.
#[derive(Default)]
struct Parts {
    field: Option<&'static str>,
    spans: Vec<(&'static str, String)>,
}

impl fmt::Write for Parts {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let kind = self.field.unwrap_or("literal");
        if s.is_empty() {
            return Ok(());
        }
        if let Some((prev, text)) = self.spans.last_mut()
            && *prev == kind
        {
            text.push_str(s);
        } else {
            self.spans.push((kind, s.to_owned()));
        }
        Ok(())
    }
}

impl PartsWrite for Parts {
    type SubPartsWrite = Self;
    fn with_part(
        &mut self,
        part: Part,
        mut write: impl FnMut(&mut Self) -> fmt::Result,
    ) -> fmt::Result {
        let old = self.field;
        if part.category == "datetime" {
            self.field = Some(part.value);
        }
        let result = write(self);
        self.field = old;
        result
    }
}

// V8 emits ordinary spaces where the baked CLDR patterns use narrow
// no-break spaces, including inside day periods. Apply at the API boundary
// to both views. Never rewrite a reference value or comparison result.
fn display_text(s: &str) -> std::borrow::Cow<'_, str> {
    if s.contains('\u{202f}') {
        s.replace('\u{202f}', " ").into()
    } else {
        s.into()
    }
}

fn render<'js>(ctx: &Ctx<'js>, formatted: impl Writeable, parts: bool) -> Result<Value<'js>> {
    if !parts {
        return display_text(&formatted.write_to_string())
            .as_ref()
            .into_js(ctx);
    }
    let mut sink = Parts::default();
    formatted
        .write_to_parts(&mut sink)
        .map_err(|_| Exception::throw_range(ctx, "Formatting failed"))?;
    let result = Array::new(ctx.clone())?;
    for (i, (kind, text)) in sink.spans.into_iter().enumerate() {
        let field = Object::new(ctx.clone())?;
        field.set("type", kind)?;
        field.set("value", display_text(&text).as_ref())?;
        result.set(i, field)?;
    }
    Ok(result.into_value())
}

fn formatter<'js>(
    ctx: Ctx<'js>,
    locale: String,
    date: String,
    length: String,
    precision: String,
    cycle: String,
    widths: Object<'js>,
) -> Result<Function<'js>> {
    let full_year: bool = widths.get("fullYear")?;
    let padded: bool = widths.get("padded")?;
    let invalid = || Exception::throw_range(&ctx, "Unsupported ICU4X date/time field set");
    let locale: Locale = locale.parse().map_err(|_| invalid())?;
    let mut prefs: DateTimeFormatterPreferences = locale.into();
    prefs.hour_cycle = match cycle.as_str() {
        "" => None,
        "h11" => Some(HourCycle::H11),
        "h12" => Some(HourCycle::H12),
        "h23" => Some(HourCycle::H23),
        "c12" => Some(HourCycle::Clock12),
        "c24" => Some(HourCycle::Clock24),
        _ => return Err(invalid()),
    };
    let mut fields = FieldSetBuilder::new();
    fields.date_fields = match date.as_str() {
        "" => None,
        "Y" => Some(DateFields::Y),
        "M" => Some(DateFields::M),
        "D" => Some(DateFields::D),
        "E" => Some(DateFields::E),
        "YM" => Some(DateFields::YM),
        "MD" => Some(DateFields::MD),
        "YMD" => Some(DateFields::YMD),
        "YMDE" => Some(DateFields::YMDE),
        _ => return Err(invalid()),
    };
    fields.length = Some(match length.as_str() {
        "long" => Length::Long,
        "medium" => Length::Medium,
        "short" => Length::Short,
        _ => return Err(invalid()),
    });
    fields.year_style = full_year.then_some(YearStyle::Full);
    fields.alignment = padded.then_some(Alignment::Column);
    fields.time_precision = match precision.as_str() {
        "" => None,
        "hour" => Some(TimePrecision::Hour),
        "minute" => Some(TimePrecision::Minute),
        "second" => Some(TimePrecision::Second),
        _ => return Err(invalid()),
    };
    let fields = fields.build_composite_datetime().map_err(|_| invalid())?;
    let fmt = FixedCalendarDateTimeFormatter::<Gregorian, _>::try_new(prefs, fields)
        .map_err(|_| invalid())?;
    Function::new(
        ctx,
        move |ctx: Ctx<'js>, fields: Array<'js>, parts: bool| {
            let y: i32 = fields.get(0)?;
            let invalid = || Exception::throw_range(&ctx, "Invalid UTC date or time");
            if !(1583..=9999).contains(&y) {
                return Err(invalid());
            }
            let input = DateTime {
                date: Date::try_new_gregorian(y, fields.get(1)?, fields.get(2)?)
                    .map_err(|_| invalid())?,
                time: Time::try_new(fields.get(3)?, fields.get(4)?, fields.get(5)?, 0)
                    .map_err(|_| invalid())?,
            };
            render(&ctx, fmt.format(&input), parts)
        },
    )
}

pub(super) fn install<'js>(ctx: &Ctx<'js>, host: &Object<'js>) -> Result<()> {
    host.set("dateTimeFormatter", Function::new(ctx.clone(), formatter)?)
}
