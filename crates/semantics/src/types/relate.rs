use syntax::ast::StructFields;
use syntax::constant::evaluation::ConstantSource;
use syntax::go_names;
use syntax::package_id::is_go_import;
use syntax::program::DefinitionBody;
use syntax::types::{FunctionType, StructType, Type, TypeKind, build_substitution_map, substitute};

use crate::model::store::Store;

pub(crate) enum Relation {
    Identical,
    Assignable,
    Newtype,
    Tuple(Vec<Relation>),
    Array(Box<Relation>),
    ImplicitSome(Box<Relation>),
    Interface { source: Type, slot: Type },
    Mismatch { source: Type, slot: Type },
}

pub(crate) fn relation(store: &Store, source: &Type, slot: &Type) -> Relation {
    if source.is_never() {
        return Relation::Identical;
    }
    if identical(store, source, slot) {
        return Relation::Identical;
    }
    if is_newtype_over(store, slot, source) {
        return Relation::Newtype;
    }
    if is_newtype_over(store, source, slot) {
        return if slot.is_tuple() {
            Relation::Newtype
        } else {
            Relation::Assignable
        };
    }
    if let (TypeKind::Nominal { .. }, TypeKind::Struct(expected)) = (source.kind(), slot.kind())
        && let Some(actual_fields) = named_struct_as_anonymous(store, source, expected)
        && actual_fields
            .iter()
            .zip(&expected.fields)
            .all(|(actual, expected)| identical(store, &expected.ty, actual))
    {
        return Relation::Assignable;
    }
    match (source.kind(), slot.kind()) {
        (TypeKind::Tuple(sources), TypeKind::Tuple(slots)) if sources.len() == slots.len() => {
            Relation::Tuple(
                sources
                    .iter()
                    .zip(slots)
                    .map(|(source, slot)| relation(store, source, slot))
                    .collect(),
            )
        }
        (
            TypeKind::Array {
                length: source_length,
                element: source_element,
            },
            TypeKind::Array {
                length: slot_length,
                element: slot_element,
            },
        ) if source_length == slot_length => {
            Relation::Array(Box::new(relation(store, source_element, slot_element)))
        }
        _ if slot.is_option() && !source.is_option() && is_go_package_interface(store, source) => {
            Relation::ImplicitSome(Box::new(relation(store, source, &slot.ok_type())))
        }
        _ if store.is_interface(slot) || slot.is_unknown() => Relation::Interface {
            source: source.clone(),
            slot: slot.clone(),
        },
        _ => Relation::Mismatch {
            source: source.clone(),
            slot: slot.clone(),
        },
    }
}

pub(crate) fn named_struct_as_anonymous(
    store: &Store,
    named: &Type,
    expected: &StructType,
) -> Option<Vec<Type>> {
    let TypeKind::Nominal {
        id,
        params,
        writable,
    } = named.kind()
    else {
        return None;
    };
    let definition = store.get_definition(id.as_str())?;
    let DefinitionBody::Struct {
        generics,
        fields: StructFields::Record(fields),
        ..
    } = &definition.body
    else {
        return None;
    };
    if definition.is_serialized() || fields.len() != expected.fields.len() {
        return None;
    }

    let substitutions = build_substitution_map(generics, params);
    let mut actual_fields = Vec::with_capacity(fields.len());
    for (field, expected_field) in fields.iter().zip(expected.fields.iter()) {
        if field.is_embedded() || !field.attributes().is_empty() {
            return None;
        }
        let exported = go_names::struct_field_is_exported(field, false);
        let named_go_name = go_names::struct_field_go_name(field, false);
        let expected_go_name =
            go_names::structural_field_go_name(&expected_field.name, expected_field.exported);
        if field.name != expected_field.name
            || exported != expected_field.exported
            || named_go_name.as_ref() != expected_go_name.as_ref()
        {
            return None;
        }
        let actual_ty = substitute(&field.ty, &substitutions);
        actual_fields.push(if *writable {
            actual_ty
        } else {
            actual_ty.demoted()
        });
    }
    Some(actual_fields)
}

fn is_newtype_over(store: &Store, newtype: &Type, inner: &Type) -> bool {
    matches!(newtype.kind(), TypeKind::Nominal { id, .. } if store.is_newtype(id))
        && store
            .newtype_underlying(newtype)
            .is_some_and(|underlying| identical(store, &underlying, inner))
}

fn is_go_package_interface(store: &Store, ty: &Type) -> bool {
    matches!(ty.kind(), TypeKind::Nominal { id, .. } if is_go_import(id) && store.is_interface(ty))
}

pub(crate) fn identical(store: &Store, left: &Type, right: &Type) -> bool {
    let all_identical = |lefts: &[Type], rights: &[Type]| {
        lefts.len() == rights.len()
            && lefts
                .iter()
                .zip(rights)
                .all(|(left, right)| identical(store, left, right))
    };

    match (left.kind(), right.kind()) {
        (TypeKind::Simple(left), TypeKind::Simple(right)) => left == right,
        (
            TypeKind::Compound {
                kind: left_kind,
                args: left_arguments,
                ..
            },
            TypeKind::Compound {
                kind: right_kind,
                args: right_arguments,
                ..
            },
        ) => left_kind == right_kind && all_identical(left_arguments, right_arguments),
        (
            TypeKind::Nominal {
                id: left_id,
                params: left_parameters,
                ..
            },
            TypeKind::Nominal {
                id: right_id,
                params: right_parameters,
                ..
            },
        ) => left_id == right_id && all_identical(left_parameters, right_parameters),
        (TypeKind::Function(left), TypeKind::Function(right)) => {
            same_parameters(store, left, right)
                && identical(store, &left.return_type, &right.return_type)
        }
        (TypeKind::Tuple(left), TypeKind::Tuple(right)) => all_identical(left, right),
        (TypeKind::Struct(left), TypeKind::Struct(right)) => {
            left.fields.len() == right.fields.len()
                && left.fields.iter().zip(&right.fields).all(|(left, right)| {
                    left.name == right.name
                        && left.exported == right.exported
                        && identical(store, &left.ty, &right.ty)
                })
        }
        (
            TypeKind::Array {
                length: left_length,
                element: left_element,
            },
            TypeKind::Array {
                length: right_length,
                element: right_element,
            },
        ) => left_length == right_length && identical(store, left_element, right_element),
        _ => left == right,
    }
}

fn same_parameters(store: &Store, left: &FunctionType, right: &FunctionType) -> bool {
    left.params.len() == right.params.len()
        && left
            .params
            .iter()
            .zip(&right.params)
            .all(|(left, right)| identical(store, &left.ty, &right.ty))
}

pub(crate) fn same_definition(left: &Type, right: &Type) -> bool {
    matches!(
        (left.kind(), right.kind()),
        (TypeKind::Nominal { id: left_id, .. }, TypeKind::Nominal { id: right_id, .. }) if left_id == right_id
    )
}
