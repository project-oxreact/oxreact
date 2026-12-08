// SPDX-License-Identifier: MIT
//! Inspect the wire contract of enabled modules without starting a dispatcher.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use specta::{
    Format, Type,
    datatype::{DataType, Reference},
};
use specta_serde::{Phase, PhasesFormat, select_phase_datatype};
use specta_typescript::{Layout, Typescript, primitives};
use specta_util::Remapper;

use super::{Event, Module};

pub use specta::Types as TypeCollection;
/// Explicit wire types for a field whose serializer and deserializer differ.
pub use specta_serde::Phased;

#[diagnostic::on_unimplemented(
    message = "native command or event type `{Self}` needs #[oxreact_native::wire_type] for declaration generation"
)]
pub trait WireType: Type {}
impl<T: Type> WireType for T {}

#[derive(Debug)]
pub struct Argument {
    name: &'static str,
    ty: DataType,
    optional: bool,
}

impl Argument {
    pub fn of<T: WireType>(name: &'static str, types: &mut TypeCollection) -> Self {
        let ty = T::definition(types);
        // Serde's missing-field deserializer supplies None for Option (including aliases).
        let optional = matches!(ty, DataType::Nullable(_));
        Self { name, ty, optional }
    }
}

#[derive(Debug)]
pub struct CommandShape {
    arguments: Vec<Argument>,
    result: DataType,
    error: Option<DataType>,
}

impl CommandShape {
    pub fn infallible<T: WireType>(arguments: Vec<Argument>, types: &mut TypeCollection) -> Self {
        Self {
            arguments,
            result: T::definition(types),
            error: None,
        }
    }
    pub fn fallible<R: ResultTypes>(arguments: Vec<Argument>, types: &mut TypeCollection) -> Self {
        Self {
            arguments,
            result: R::Ok::definition(types),
            error: Some(R::Err::definition(types)),
        }
    }
}

/// Resolves the two wire types even when a library aliases Result.
pub trait ResultTypes {
    type Ok: WireType;
    type Err: WireType;
}
impl<T: WireType, E: WireType> ResultTypes for Result<T, E> {
    type Ok = T;
    type Err = E;
}

pub(super) struct EventShape {
    name: &'static str,
    payload: fn(&mut TypeCollection) -> DataType,
}
impl EventShape {
    pub(super) fn new<P: WireType>(event: Event<P>) -> Self {
        Self {
            name: event.name(),
            payload: P::definition,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Descriptions {
    pub definitions: String,
    pub modules: BTreeMap<String, BTreeMap<String, CommandDescription>>,
    pub events: BTreeMap<String, String>,
}

#[derive(Debug, Serialize)]
pub struct CommandDescription {
    pub arguments: BTreeMap<String, ArgumentDescription>,
    pub result: String,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ArgumentDescription {
    pub ty: String,
    pub optional: bool,
}

// Phase names are short names inside specta-serde even when the TS layout
// qualifies them. Give ordinary equal Rust names distinct working names,
// retaining the qualified public spelling after applying the format.
fn distinct_names(types: &mut TypeCollection) -> BTreeMap<(String, String), String> {
    let mut seen = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    for ty in types.into_sorted_iter() {
        if !seen.insert(ty.name.to_string()) {
            duplicates.insert(ty.name.to_string());
        }
    }
    let mut replacements = BTreeMap::new();
    let mut public_names = BTreeMap::new();
    for ty in types
        .into_sorted_iter()
        .filter(|ty| duplicates.contains(ty.name.as_ref()))
    {
        // The name of a tagged struct can be a literal in the wire data.
        // Explicit container renames also choose the phase names themselves.
        let attrs = match &ty.ty {
            Some(DataType::Struct(s))
                if s.attributes
                    .contains_key(specta::markers::SERDE_CONTAINER_TAG) =>
            {
                continue;
            }
            Some(DataType::Struct(s)) => Some(&s.attributes),
            Some(DataType::Enum(e)) => Some(&e.attributes),
            _ => None,
        };
        if attrs.is_some_and(|a| {
            a.contains_key(specta::markers::SERDE_CONTAINER_RENAME_SERIALIZE)
                || a.contains_key(specta::markers::SERDE_CONTAINER_RENAME_DESERIALIZE)
        }) {
            continue;
        }
        let mut working = format!("{}_{}", ty.name, replacements.len());
        while ["", "_Serialize", "_Deserialize"]
            .iter()
            .any(|suffix| seen.contains(&format!("{working}{suffix}")))
        {
            working.push('_');
        }
        for suffix in ["", "_Serialize", "_Deserialize"] {
            seen.insert(format!("{working}{suffix}"));
            public_names.insert(
                (ty.module_path.to_string(), format!("{working}{suffix}")),
                format!("{}{suffix}", ty.name),
            );
        }
        replacements.insert((ty.module_path.clone(), ty.name.clone()), working);
    }
    types.iter_mut(|ty| {
        if let Some(name) = replacements.get(&(ty.module_path.clone(), ty.name.clone())) {
            ty.name = name.clone().into();
        }
    });
    public_names
}

/// Describes only the registrations the app allows. Reading a module never invokes its hooks.
pub fn describe(modules: Vec<Module>, enabled: &[String]) -> Result<Descriptions, String> {
    let mut types = TypeCollection::default();
    let mut origins = BTreeMap::new();
    let mut commands = BTreeMap::<String, BTreeMap<String, CommandShape>>::new();
    let mut events = BTreeMap::<String, Vec<(String, DataType)>>::new();
    for module in modules.into_iter().filter(|m| enabled.contains(&m.name)) {
        let entries = commands.entry(module.name.clone()).or_default();
        for command in module.commands {
            let name = command.name();
            let Some(shape) = command.describe(&mut types) else {
                return Err(format!(
                    "{}.{} has no wire description. Use #[oxreact_native::export] or implement Command::describe",
                    module.name, name
                ));
            };
            if entries.insert(name.to_owned(), shape).is_some() {
                return Err(format!("duplicate native command {}.{name}", module.name));
            }
        }
        for event in module.events {
            events
                .entry(event.name.into())
                .or_default()
                .push((module.name.clone(), (event.payload)(&mut types)));
        }
        for ty in types.into_unsorted_iter() {
            origins
                .entry((ty.module_path.clone(), ty.location))
                .or_insert_with(|| {
                    format!(
                        "{}::{} (native module {:?})",
                        ty.module_path, ty.name, module.name
                    )
                });
        }
    }
    // The native transport serializes Rust integers as JSON numbers.
    let numbers = Remapper::new().dangerous_bigints_as_number();
    let mut mapped = numbers.remap_types(types);
    let public_names = distinct_names(&mut mapped);
    let mut types = PhasesFormat
        .map_types(&mapped)
        .map_err(|e| e.to_string())?
        .into_owned();
    // specta-serde 0.0.15 copies phased bodies by short name. When a
    // generated name collides it can silently put the wrong fields in a
    // qualified declaration. Check its output before exposing any types.
    let mut names = BTreeMap::new();
    for ty in types.into_sorted_iter() {
        let Reference::Named(reference) = ty.reference(vec![]) else {
            unreachable!()
        };
        let generated = mapped.get(&reference).is_none();
        if let Some((other, was_generated)) = names.insert(&ty.name, (ty, generated))
            && (was_generated || generated || other.module_path == ty.module_path)
        {
            return Err(format!(
                "ambiguous wire type {} for {} and {}. Rename one with #[serde(rename = \"...\")] or share one Rust type",
                ty.name,
                origins[&(other.module_path.clone(), other.location)],
                origins[&(ty.module_path.clone(), ty.location)]
            ));
        }
    }
    types.iter_mut(|ty| {
        if let Some(name) = public_names.get(&(ty.module_path.to_string(), ty.name.to_string())) {
            ty.name = name.clone().into();
        }
    });
    let mut export_names = BTreeSet::new();
    for ty in types.into_sorted_iter() {
        let qualified = format!("{}_{}", ty.module_path.replace("::", "_"), ty.name);
        if !export_names.insert(qualified.clone()) {
            return Err(format!(
                "duplicate TypeScript declaration {qualified}. Give the wire types distinct names"
            ));
        }
    }
    let exporter = Typescript::new().layout(Layout::ModulePrefixedName);
    let render = |ty: DataType, phase| {
        let dt = select_phase_datatype(&numbers.remap_dt(ty), &types, phase);
        primitives::reference(&exporter, &types, &dt).map_err(|e| e.to_string())
    };
    let definitions = primitives::export(&exporter, &types, types.into_sorted_iter(), "")
        .map_err(|e| e.to_string())?;
    let mut descriptions = Descriptions {
        definitions,
        modules: BTreeMap::new(),
        events: BTreeMap::new(),
    };
    for (module, entries) in commands {
        let mut output = BTreeMap::new();
        for (name, command) in entries {
            let mut arguments = BTreeMap::new();
            for arg in command.arguments {
                let ty = render(arg.ty, Phase::Deserialize)?;
                arguments.insert(
                    arg.name.to_owned(),
                    ArgumentDescription {
                        ty,
                        optional: arg.optional,
                    },
                );
            }
            output.insert(
                name,
                CommandDescription {
                    arguments,
                    result: render(command.result, Phase::Serialize)?,
                    error: command
                        .error
                        .map(|e| render(e, Phase::Serialize))
                        .transpose()?,
                },
            );
        }
        descriptions.modules.insert(module, output);
    }
    for (event, mut registrations) in events {
        registrations.sort_by(|a, b| a.0.cmp(&b.0));
        let mut first = None;
        for (module, payload) in registrations {
            let reference = render(payload.clone(), Phase::Serialize)?;
            if let Some((first_module, first_ref, first_payload)) = &first {
                if first_ref == &reference {
                    continue;
                }
                let inline = |dt: &DataType| {
                    let dt = select_phase_datatype(
                        &numbers.remap_dt(dt.clone()),
                        &types,
                        Phase::Serialize,
                    );
                    primitives::inline(&exporter, &types, &dt).map_err(|e| e.to_string())
                };
                if inline(first_payload)? != inline(&payload)? {
                    return Err(format!(
                        "native event {event:?} has conflicting payloads in {first_module} and {module} ({first_ref} and {reference})"
                    ));
                }
            } else {
                descriptions.events.insert(event.clone(), reference.clone());
                first = Some((module, reference, payload));
            }
        }
    }
    Ok(descriptions)
}
