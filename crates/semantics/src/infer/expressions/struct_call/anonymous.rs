use super::LiteralFields;
use crate::infer::core::context::InferCtx;
use crate::task::EnvResolve;
use diagnostics::infer;
use rustc_hash::FxHashSet;
use syntax::ast::{
    Expression, ExpressionId, Span, StructCallResolution, StructFieldAssignment, StructSpread,
};
use syntax::program::{CheckedStructLiteral, FieldKey};
use syntax::types::{ErrorReported, StructType, SubstitutionMap, Type, TypeField, TypeKind};

struct AnonymousLiteral<'a> {
    shape: StructType,
    target_ty: Type,
    field_assignments: Vec<StructFieldAssignment>,
    spread: StructSpread,
    span: Span,
    name_span: Span,
    expected_ty: &'a Type,
}

struct RejectedAnonymousLiteral<'a> {
    field_assignments: Vec<StructFieldAssignment>,
    spread: StructSpread,
    span: Span,
    name_span: Span,
    expected_ty: &'a Type,
    reported: ErrorReported,
}

impl InferCtx<'_> {
    pub(super) fn infer_anonymous_struct_call(
        &mut self,
        expression: Expression,
        expected_ty: &Type,
    ) -> Expression {
        let Expression::StructCall {
            name_span,
            field_assignments,
            spread,
            span,
            ..
        } = expression
        else {
            unreachable!("infer_anonymous_struct_call called with non-StructCall expression");
        };

        let resolved_expected = expected_ty.resolve_in(&self.env);
        if let TypeKind::Struct(shape) = resolved_expected.kind() {
            let shape = shape.clone();
            let inferred_spread = self.infer_struct_spread(spread, &resolved_expected);
            return self.infer_anonymous_against_shape(AnonymousLiteral {
                shape,
                target_ty: resolved_expected,
                field_assignments,
                spread: inferred_spread,
                span,
                name_span,
                expected_ty,
            });
        }

        match spread {
            StructSpread::From(base) => {
                let base_slot = self.new_type_var();
                let inferred_base =
                    self.with_value_context(|state| state.infer_expression(*base, &base_slot));
                let base_ty = inferred_base.get_type().resolve_in(&self.env);
                if let TypeKind::Struct(shape) = base_ty.kind() {
                    let shape = shape.clone();
                    return self.infer_anonymous_against_shape(AnonymousLiteral {
                        shape,
                        target_ty: base_ty,
                        field_assignments,
                        spread: StructSpread::From(Box::new(inferred_base)),
                        span,
                        name_span,
                        expected_ty,
                    });
                }
                let reported = self.sink.report(infer::anonymous_struct_spread_not_struct(
                    &base_ty,
                    inferred_base.get_span(),
                ));
                self.reject_anonymous_struct_literal(RejectedAnonymousLiteral {
                    field_assignments,
                    spread: StructSpread::From(Box::new(inferred_base)),
                    span,
                    name_span,
                    expected_ty,
                    reported,
                })
            }
            StructSpread::Autofill { span: spread_span } => {
                let reported = self
                    .sink
                    .report(infer::anonymous_struct_autofill_requires_type(spread_span));
                self.reject_anonymous_struct_literal(RejectedAnonymousLiteral {
                    field_assignments,
                    spread: StructSpread::Autofill { span: spread_span },
                    span,
                    name_span,
                    expected_ty,
                    reported,
                })
            }
            StructSpread::None => self.infer_inferred_anonymous_struct(
                field_assignments,
                span,
                name_span,
                expected_ty,
            ),
        }
    }

    fn infer_anonymous_against_shape(&mut self, mut literal: AnonymousLiteral<'_>) -> Expression {
        let map = SubstitutionMap::default();
        let (new_field_assignments, matched_fields) = self.infer_literal_fields(
            LiteralFields {
                field_assignments: &literal.field_assignments,
                target_ty: &literal.target_ty,
                owner_name: "struct",
                spread: &literal.spread,
                span: literal.span,
                all_fields: literal
                    .shape
                    .fields
                    .iter()
                    .map(|field| (&field.name, &field.ty)),
                map: &map,
            },
            |_, assignment| {
                literal
                    .shape
                    .fields
                    .iter()
                    .find(|field| field.name == assignment.name)
                    .map(|field| &field.ty)
            },
        );

        if let StructSpread::Autofill { span: spread_span } = &literal.spread {
            self.check_autofill_fields(
                "struct",
                literal
                    .shape
                    .fields
                    .iter()
                    .map(|field| (&field.name, &field.ty)),
                &matched_fields,
                &map,
                *spread_span,
            );
        }

        literal.field_assignments = new_field_assignments;
        self.finalize_anonymous_struct_literal(literal)
    }

    fn infer_inferred_anonymous_struct(
        &mut self,
        field_assignments: Vec<StructFieldAssignment>,
        span: Span,
        name_span: Span,
        expected_ty: &Type,
    ) -> Expression {
        let mut fields = Vec::with_capacity(field_assignments.len());
        let mut new_assignments = Vec::with_capacity(field_assignments.len());

        for assignment in field_assignments {
            let field_expected = self.new_type_var();
            let value = self.with_value_context(|state| {
                state.infer_expression(*assignment.value, &field_expected)
            });
            let field_ty = value.get_type().resolve_in(&self.env);
            fields.push(TypeField {
                name: assignment.name.clone(),
                exported: false,
                ty: field_ty,
            });
            new_assignments.push(StructFieldAssignment {
                name: assignment.name,
                name_span: assignment.name_span,
                value: Box::new(value),
            });
        }

        let shape = StructType {
            fields: fields.into_boxed_slice(),
        };
        let target_ty = Type::from(TypeKind::Struct(shape.clone()));
        self.finalize_anonymous_struct_literal(AnonymousLiteral {
            shape,
            target_ty,
            field_assignments: new_assignments,
            spread: StructSpread::None,
            span,
            name_span,
            expected_ty,
        })
    }

    fn finalize_anonymous_struct_literal(&mut self, literal: AnonymousLiteral<'_>) -> Expression {
        let AnonymousLiteral {
            shape,
            target_ty,
            field_assignments,
            spread,
            span,
            name_span,
            expected_ty,
        } = literal;
        let struct_call_ty = self.grant_struct_fields_construction(
            shape.fields.iter().map(|field| (&field.name, &field.ty)),
            &field_assignments,
            &spread,
            target_ty,
            span,
        );

        let final_expected = expected_ty.resolve_in(&self.env);
        self.unify(&final_expected, &struct_call_ty, &span);

        let id = self.fresh_expression_id();
        self.record_anonymous_struct_literal(id, &shape, &field_assignments, &struct_call_ty);

        Expression::StructCall {
            id,
            name: "struct".into(),
            name_span,
            field_assignments,
            spread,
            resolution: StructCallResolution::AnonymousStruct,
            ty: struct_call_ty,
            span,
        }
    }

    fn record_anonymous_struct_literal(
        &mut self,
        id: ExpressionId,
        shape: &StructType,
        assignments: &[StructFieldAssignment],
        instance: &Type,
    ) {
        let assigned: FxHashSet<&str> = assignments
            .iter()
            .map(|assignment| assignment.name.as_str())
            .collect();
        let mut unset_fields = Vec::new();

        for field in &shape.fields {
            let declared_ty = field.ty.resolve_in(&self.env);
            self.record_field_selection(
                FieldKey::Literal(id, field.name.clone()),
                &declared_ty,
                instance,
            );
            if !assigned.contains(field.name.as_str()) {
                unset_fields.push((field.name.clone(), declared_ty));
            }
        }

        self.facts.add_struct_literal(
            id,
            CheckedStructLiteral {
                unset_fields,
                via_alias: false,
            },
        );
    }

    fn reject_anonymous_struct_literal(
        &mut self,
        literal: RejectedAnonymousLiteral<'_>,
    ) -> Expression {
        let RejectedAnonymousLiteral {
            field_assignments,
            spread,
            span,
            name_span,
            expected_ty,
            reported,
        } = literal;
        let error_ty = Type::error(reported);
        let new_assignments = field_assignments
            .into_iter()
            .map(|assignment| {
                let value = self.with_value_context(|state| {
                    state.infer_expression(*assignment.value, &error_ty)
                });
                StructFieldAssignment {
                    value: Box::new(value),
                    ..assignment
                }
            })
            .collect();
        self.unify(expected_ty, &error_ty, &span);
        Expression::StructCall {
            id: self.fresh_expression_id(),
            name: "struct".into(),
            name_span,
            field_assignments: new_assignments,
            spread,
            resolution: StructCallResolution::AnonymousStruct,
            ty: error_ty,
            span,
        }
    }
}
