use crate::infer::core::context::InferCtx;
use crate::infer::expressions::qualified_path::{Construction, ConstructorShape};
use crate::task::{EnvResolve, TypeOwner};
use diagnostics::infer;
use diagnostics::resolve;
use syntax::ast::{
    BindingKind, Pattern, RecordPatternResolution, Span, StructFieldDefinition, StructFieldPattern,
    StructFields,
};
use syntax::program::{Definition, DefinitionBody, FieldKey};
use syntax::types::{Symbol, Type, TypeKind, substitute};

pub(crate) struct NamedStruct<'s> {
    pub(crate) owner: TypeOwner,
    pub(crate) definition: &'s Definition,
    pub(crate) fields: &'s StructFields,
}

impl<'a> InferCtx<'a> {
    pub(crate) fn named_struct(&self, identifier: &str) -> Option<NamedStruct<'a>> {
        let store = self.store;
        let owner = self.resolve_type_owner_path(store, identifier)?;
        let definition = store.get_definition(&owner.target)?;
        let DefinitionBody::Struct { fields, .. } = &definition.body else {
            return None;
        };
        Some(NamedStruct {
            owner,
            definition,
            fields,
        })
    }

    pub(super) fn reject_unresolved_struct_pattern(
        &mut self,
        identifier: &str,
        fields: &[StructFieldPattern],
        expected_ty: Option<&Type>,
        span: Span,
        kind: BindingKind,
    ) -> Pattern {
        let reported = if let Some(error) =
            self.unsupported_go_name_error(self.store, identifier, span)
        {
            self.sink.report(error)
        } else if self.may_name_uninferred_export(self.store, identifier) {
            self.sink
                .delay_error("a struct from a package that was not inferred has no diagnostic")
        } else if self.names_self_outside_impl(identifier) {
            self.sink.report(resolve::self_value_not_supported(span))
        } else {
            let diagnostic = self
                .struct_pattern_on_variant_diagnostic(identifier, fields, expected_ty, span, kind)
                .unwrap_or_else(|| resolve::struct_not_found(identifier, span));
            self.sink.report(diagnostic)
        };

        for field in fields {
            let is_shorthand = field.is_shorthand();
            self.infer_pattern_inner(
                field.value.clone(),
                Type::error(reported),
                kind,
                is_shorthand,
            );
        }
        self.reject_pattern(span)
    }

    pub(super) fn infer_record_pattern_fields(
        &mut self,
        pattern: &Pattern,
        available: &[String],
        owner_ty: &Type,
        kind: BindingKind,
        mut field_type: impl FnMut(&mut Self, &StructFieldPattern) -> Option<Type>,
    ) -> Vec<StructFieldPattern> {
        let (fields, rest, span) = match pattern {
            Pattern::Struct {
                fields, rest, span, ..
            }
            | Pattern::AnonymousStruct {
                fields, rest, span, ..
            } => (fields, *rest, *span),
            _ => unreachable!("record field inference requires a record pattern"),
        };
        let inferred = fields
            .iter()
            .map(|field| {
                let ty = field_type(self, field).unwrap_or_else(|| {
                    Type::error(self.sink.report(infer::member_not_found(
                        owner_ty,
                        &field.name,
                        span,
                        Some(available),
                        None,
                        false,
                    )))
                });

                StructFieldPattern {
                    name: field.name.clone(),
                    name_span: field.name_span,
                    value: self.infer_pattern_inner(
                        field.value.clone(),
                        ty,
                        kind,
                        field.is_shorthand(),
                    ),
                }
            })
            .collect();
        if !rest {
            let missing: Vec<String> = available
                .iter()
                .filter(|name| {
                    !fields
                        .iter()
                        .any(|field| field.name.as_str() == name.as_str())
                })
                .cloned()
                .collect();
            if !missing.is_empty() {
                self.sink
                    .push(infer::pattern_missing_fields(&missing, span));
            }
        }
        inferred
    }

    pub(super) fn infer_anonymous_struct_pattern(
        &mut self,
        pattern: Pattern,
        expected_ty: Type,
        kind: BindingKind,
    ) -> Pattern {
        let Pattern::AnonymousStruct {
            fields,
            rest,
            keyword,
            span,
            ..
        } = &pattern
        else {
            unreachable!("infer_anonymous_struct_pattern called with non-AnonymousStruct pattern");
        };
        let rest = *rest;
        let keyword = *keyword;
        let span = *span;
        let resolved = expected_ty.resolve_in(&self.env);
        if resolved.is_unknown() {
            for field in fields.clone() {
                let is_shorthand = field.is_shorthand();
                self.infer_pattern_inner(field.value, resolved.clone(), kind, is_shorthand);
            }
            return self.reject_pattern(span);
        }
        if let TypeKind::Nominal { id, .. } = resolved.kind() {
            let id = id.clone();
            return self.infer_nominal_anonymous_struct_pattern(pattern, resolved, id, kind);
        }
        let shape = match resolved.kind() {
            TypeKind::Struct(shape) => shape.clone(),
            _ => return self.reject_anonymous_struct_pattern(&pattern, span, kind),
        };
        let available: Vec<String> = shape
            .fields
            .iter()
            .map(|field| field.name.to_string())
            .collect();
        let struct_ty = resolved;
        let new_fields = self.infer_record_pattern_fields(
            &pattern,
            &available,
            &struct_ty,
            kind,
            |this, field| {
                let declared = shape
                    .fields
                    .iter()
                    .find(|declared| declared.name == field.name)?;
                let field_ty = declared.ty.resolve_in(&this.env);
                this.record_field_selection(
                    FieldKey::Pattern(field.name_span),
                    &field_ty,
                    &struct_ty,
                );
                Some(field_ty)
            },
        );
        Pattern::AnonymousStruct {
            fields: new_fields,
            rest,
            keyword,
            ty: struct_ty,
            span,
        }
    }

    fn infer_nominal_anonymous_struct_pattern(
        &mut self,
        pattern: Pattern,
        resolved: Type,
        id: Symbol,
        kind: BindingKind,
    ) -> Pattern {
        let Pattern::AnonymousStruct {
            rest,
            keyword,
            span,
            ..
        } = &pattern
        else {
            unreachable!("infer_nominal_anonymous_struct_pattern requires a record pattern");
        };
        let rest = *rest;
        let keyword = *keyword;
        let span = *span;
        let store = self.store;
        let Some(definition) = store.get_definition(id.as_str()) else {
            return self.reject_anonymous_struct_pattern(&pattern, span, kind);
        };
        let DefinitionBody::Struct {
            fields: declared_fields,
            ..
        } = &definition.body
        else {
            return self.reject_anonymous_struct_pattern(&pattern, span, kind);
        };
        let (struct_ty, map) = self.instantiate(&definition.ty);
        self.unify(&resolved.shallow_demoted(), &struct_ty, &span);
        let qualified_name = id.as_str();
        let available: Vec<String> = declared_fields
            .iter()
            .map(|field| field.name.to_string())
            .collect();
        let new_fields = self.infer_record_pattern_fields(
            &pattern,
            &available,
            &struct_ty,
            kind,
            |this, field| {
                let declared = declared_fields
                    .iter()
                    .find(|declared| declared.name == field.name)?;
                this.check_private_pattern_field(field, declared, qualified_name);
                this.facts.add_usage(field.name_span, declared.name_span);
                this.record_field_selection(
                    FieldKey::Pattern(field.name_span),
                    &declared.ty,
                    &struct_ty,
                );
                Some(substitute(
                    &this.field_type_through_owner(qualified_name, &declared.ty, &struct_ty),
                    &map,
                ))
            },
        );
        Pattern::AnonymousStruct {
            fields: new_fields,
            rest,
            keyword,
            ty: struct_ty,
            span,
        }
    }

    fn reject_anonymous_struct_pattern(
        &mut self,
        pattern: &Pattern,
        span: Span,
        kind: BindingKind,
    ) -> Pattern {
        let Pattern::AnonymousStruct { fields, .. } = pattern else {
            unreachable!("reject_anonymous_struct_pattern requires a record pattern");
        };
        let reported = self
            .sink
            .report(infer::anonymous_struct_pattern_requires_type(span));
        for field in fields {
            let is_shorthand = field.is_shorthand();
            self.infer_pattern_inner(
                field.value.clone(),
                Type::error(reported),
                kind,
                is_shorthand,
            );
        }
        self.reject_pattern(span)
    }

    fn check_private_pattern_field(
        &self,
        field: &StructFieldPattern,
        definition: &StructFieldDefinition,
        qualified_name: &str,
    ) {
        if let Some(struct_package) = self.other_package(qualified_name)
            && !definition.visibility.is_public()
        {
            self.sink.push(resolve::private_field_access(
                &field.name,
                qualified_name,
                struct_package,
                field.value.get_span(),
            ));
        }
    }

    pub(super) fn infer_struct_pattern(
        &mut self,
        pattern: Pattern,
        expected_ty: Type,
        kind: BindingKind,
    ) -> Pattern {
        let Pattern::Struct {
            identifier,
            fields,
            rest,
            span,
            ..
        } = &pattern
        else {
            unreachable!("infer_struct_pattern called with non-Struct pattern");
        };
        let rest = *rest;
        let span = *span;
        let store = self.store;
        if kind.is_match_arm()
            && self
                .resolve_bare_variant_type(identifier, &expected_ty)
                .is_some()
            && let Some(result) = self.try_infer_enum_struct_variant(&pattern, &expected_ty, kind)
        {
            return result;
        }

        let Some(named) = self.named_struct(identifier) else {
            return self
                .try_infer_enum_struct_variant(&pattern, &expected_ty, kind)
                .unwrap_or_else(|| {
                    self.reject_unresolved_struct_pattern(
                        identifier,
                        fields,
                        Some(&expected_ty),
                        span,
                        kind,
                    )
                });
        };

        self.track_name_usage(store, named.owner.written.symbol(), identifier, span);
        let qualified_name = named.owner.target.clone();
        let struct_fields = named.fields;

        let (struct_ty, map) = self.instantiate(&named.definition.ty);

        self.unify(
            &expected_ty.resolve_in(&self.env).shallow_demoted(),
            &struct_ty,
            &span,
        );
        self.constrain_construction(
            &named.owner,
            &expected_ty,
            &struct_ty,
            Construction::new(identifier, None, ConstructorShape::Record, span),
        );

        let scrutinee_error = match expected_ty.shallow_resolve_in(&self.env).into_kind() {
            TypeKind::Error(reported) => Some(reported),
            _ => None,
        };

        let available: Vec<String> = struct_fields.iter().map(|f| f.name.to_string()).collect();

        let new_fields = self.infer_record_pattern_fields(
            &pattern,
            &available,
            &struct_ty,
            kind,
            |this, field| {
                let definition = struct_fields
                    .iter()
                    .find(|declared| declared.name == field.name)?;
                this.check_private_pattern_field(field, definition, &qualified_name);
                this.facts.add_usage(field.name_span, definition.name_span);
                this.record_field_selection(
                    FieldKey::Pattern(field.name_span),
                    &definition.ty,
                    &struct_ty,
                );
                Some(if let Some(reported) = scrutinee_error {
                    Type::error(reported)
                } else {
                    substitute(
                        &this.field_type_through_owner(
                            &qualified_name,
                            &definition.ty,
                            &expected_ty,
                        ),
                        &map,
                    )
                })
            },
        );

        let resolved_ty = struct_ty.resolve_in(&self.env);
        let TypeKind::Nominal { id, .. } = resolved_ty.kind() else {
            return self.reject_pattern(span);
        };
        let resolution = RecordPatternResolution::Struct {
            struct_name: id.clone(),
            owner: named.owner.written,
        };

        Pattern::Struct {
            identifier: identifier.clone(),
            fields: new_fields,
            rest,
            resolution,
            ty: struct_ty,
            span,
        }
    }
}
