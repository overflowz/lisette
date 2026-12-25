use crate::infer::core::access::{AccessOperation, Writability};
use crate::infer::core::context::{InferCtx, UseContext};
use crate::infer::core::position::Position;
use crate::infer::expressions::operators::InferredOperand;
use crate::infer::expressions::primitives::is_placeholder_identifier;
use crate::infer::expressions::primitives::references::contains_stored_reference_to;
use crate::infer::rules::never::Nesting;
use crate::task::EnvResolve;
use diagnostics::infer;
use diagnostics::infer::MutationHint;
use diagnostics::resolve;
use rustc_hash::FxHashSet;
use syntax::EcoString;
use syntax::ast::{
    BinaryOperator, Expression, ExpressionId, Literal, Span, StructCallResolution,
    StructFieldAssignment, StructFieldDefinition, StructSpread,
};
use syntax::program::{DefinitionBody, FieldKey};
use syntax::types::{ErrorReported, SubstitutionMap, Symbol, Type, TypeKind, substitute};

impl InferCtx<'_> {
    pub(crate) fn infer_assignment(
        &mut self,
        target: Box<Expression>,
        value: Box<Expression>,
        compound_operator: Option<BinaryOperator>,
        span: Span,
    ) -> Expression {
        if is_destructuring_assignment_target(&target) {
            return self.infer_destructuring_assignment(*target, value, span);
        }
        if target.get_var_name().as_deref() == Some("_") {
            return self.infer_underscore_assignment(target, value, compound_operator, span);
        }

        let target_ty = self.new_type_var();
        let is_simple_target = matches!(&*target, Expression::Identifier { .. });
        let operation = if compound_operator.is_some() {
            AccessOperation::Update
        } else {
            AccessOperation::Store
        };
        let new_target = if is_simple_target {
            self.with_use_context(UseContext::AssignmentTarget, |state| {
                state.infer_expression_at(
                    *target,
                    Position::Value(&target_ty),
                    Nesting::Operand,
                    operation,
                )
            })
        } else {
            self.infer_expression_at(
                *target,
                Position::Value(&target_ty),
                Nesting::Operand,
                operation,
            )
        };

        self.require_unadapted_value(&new_target);
        if self.access(&new_target).map_field {
            self.sink.push(infer::map_field_chain_assignment(span));
        }
        let assignment_error = self.access(&new_target).assignment_error;
        if let Some(kind) = assignment_error {
            self.sink
                .push(infer::non_addressable_assignment(kind, span));
        }

        if compound_operator.is_some()
            && let Writability::ImmutableBinding { name: var_name } =
                self.access(&new_target).write.clone()
        {
            let peeled = target_ty.resolve_in(&self.env);
            if peeled.is_ref() && peeled.is_writable() {
                self.report_disallowed_mutation(&var_name, span, false, None);
                if let Some(binding_id) = self.scopes.lookup_binding_id(&var_name) {
                    self.facts.mark_used(binding_id);
                }
                let inner = peeled
                    .inner()
                    .map(|ty| ty.resolve_in(&self.env))
                    .unwrap_or_else(|| self.new_type_var());
                let new_value =
                    self.with_value_context(|state| state.infer_expression(*value, &inner));
                return Expression::Assignment {
                    id: self.fresh_expression_id(),
                    target: new_target.into(),
                    value: new_value.into(),
                    compound_operator,
                    span,
                };
            }
        }

        let (new_value, value_ty) =
            self.infer_assignment_value(&new_target, &target_ty, value, compound_operator, span);

        if let Some((var_name, binding)) = self.access(&new_target).root.clone() {
            if let Some(binding_id) = binding {
                if compound_operator.is_some() {
                    self.facts.mark_used(binding_id);
                }
                if self.access(&new_target).through_reference {
                    self.facts.mark_written_through(binding_id);
                } else if self.scopes.binding_crosses_function_boundary(&var_name) {
                    self.facts.mark_alias_mutated(binding_id);
                } else {
                    self.facts.mark_mutated_directly(binding_id);
                }
            }

            if contains_stored_reference_to(&new_value, &var_name) {
                self.sink.push(infer::self_reference_in_assignment(span));
            }
        }

        let rhs_is_ref = value_ty.resolve_in(&self.env).is_ref();
        if assignment_error.is_none() {
            self.check_place_writable(&new_target, span, rhs_is_ref);
        }

        if value_ty.is_variable() {
            self.unify(&target_ty, &value_ty, &span);
        }

        Expression::Assignment {
            id: self.fresh_expression_id(),
            target: new_target.into(),
            value: new_value.into(),
            compound_operator,
            span,
        }
    }

    fn infer_underscore_assignment(
        &mut self,
        target: Box<Expression>,
        value: Box<Expression>,
        compound_operator: Option<BinaryOperator>,
        span: Span,
    ) -> Expression {
        let is_discard = compound_operator.is_none() && is_placeholder_identifier(&target);
        self.sink.push(resolve::underscore_assignment(
            target.get_span(),
            is_discard,
        ));
        let target_ty = self.new_type_var();
        let new_target = self.without_diagnostics(|state| {
            state.with_use_context(UseContext::AssignmentTarget, |state| {
                state.infer_expression(*target, &target_ty)
            })
        });
        let value_ty = self.new_type_var();
        let new_value = self.with_value_context(|state| state.infer_expression(*value, &value_ty));
        Expression::Assignment {
            id: self.fresh_expression_id(),
            target: new_target.into(),
            value: new_value.into(),
            compound_operator,
            span,
        }
    }

    fn infer_assignment_value(
        &mut self,
        new_target: &Expression,
        target_ty: &Type,
        value: Box<Expression>,
        compound_operator: Option<BinaryOperator>,
        span: Span,
    ) -> (Expression, Type) {
        let value_expected = target_ty.resolve_in(&self.env);
        if let Some(operator) = compound_operator {
            let inferred = self.infer_binary_with_left(
                operator,
                InferredOperand::new(new_target.clone(), target_ty.clone()),
                value,
                &value_expected,
                span,
            );

            let Expression::Binary { right, .. } = inferred.expression else {
                unreachable!("infer_binary_with_left always returns a binary")
            };
            (*right, inferred.ty)
        } else {
            let new_value = self.infer_expression(*value, &value_expected);
            let value_ty = new_value.get_type();
            (new_value, value_ty)
        }
    }

    pub(crate) fn report_disallowed_mutation(
        &mut self,
        var_name: &str,
        span: Span,
        rhs_is_ref: bool,
        writing_callee: Option<&str>,
    ) {
        let store = self.store;
        let binding_id = self.scopes.lookup_binding_id(var_name);
        if let Some(id) = binding_id
            && !self.reported_immutable.insert(id)
        {
            return;
        }
        if let Some(id) = binding_id
            && let Some(inference) = self
                .binding_mut_facts
                .get(&id)
                .and_then(|binding| binding.as_loop_element())
        {
            self.sink.push(infer::immutable_loop_binding(
                var_name,
                inference.collection.as_deref(),
                span,
            ));
            return;
        }
        let self_type_name = if var_name == "self" {
            let target = self.scopes.impl_receiver_type().map(Type::stringify);
            target.or_else(|| {
                self.lookup_type(store, "self")
                    .and_then(|t| t.body.display_name().map(|name| name.to_string()))
            })
        } else {
            None
        };

        let binding_kind = binding_id
            .and_then(|id| self.facts.binding(id))
            .map(|b| b.kind);
        let is_const = self.is_const_var(store, var_name);
        let pointer_type = (!rhs_is_ref && var_name != "self" && !is_const)
            .then(|| self.lookup_type(store, var_name))
            .flatten()
            .map(|ty| ty.body.resolve_in(&self.env))
            .filter(|ty| ty.is_ref() && ty.is_writable())
            .map(|ty| ty.to_string());
        let mut diagnostic = infer::disallowed_mutation(
            var_name,
            span,
            self_type_name.as_deref(),
            binding_kind,
            is_const,
            pointer_type
                .as_deref()
                .map(MutationHint::Pointer)
                .or(writing_callee.map(MutationHint::WritingCallee)),
        );

        if !is_const
            && pointer_type.is_none()
            && let Some(id) = binding_id
            && self
                .binding_mut_facts
                .get(&id)
                .and_then(|binding| binding.as_let())
                .is_some_and(|inference| inference.mutability.can_add_mut())
            && let Some(declaration) = self.facts.binding(id).map(|b| b.span)
        {
            diagnostic = diagnostic.fix(diagnostics::Fix::new(
                format!("Declare `{var_name}` mutable"),
                diagnostics::Edit::replacement(
                    Span::new(declaration.file_id, declaration.byte_offset, 0),
                    "mut ",
                ),
            ));
        }
        self.sink.push(diagnostic);
    }

    fn infer_destructuring_assignment(
        &mut self,
        target: Expression,
        value: Box<Expression>,
        span: Span,
    ) -> Expression {
        let (new_target, new_value) = if matches!(
            &target,
            Expression::StructCall {
                resolution: StructCallResolution::AnonymousStruct,
                ..
            }
        ) {
            let value_ty = self.new_type_var();
            let new_value = self.infer_expression(*value, &value_ty);
            let source_ty = new_value.get_type().resolve_in(&self.env);
            let new_target = self.infer_destructuring_target(target, &source_ty, span);
            (new_target, new_value)
        } else {
            let target_ty = self.new_type_var();
            let new_target = self.infer_destructuring_target(target, &target_ty, span);
            let expected_ty = new_target.get_type();
            let new_value = self.infer_expression(*value, &expected_ty);
            let value_ty = new_value.get_type();
            if value_ty.is_variable() {
                self.unify(&expected_ty, &value_ty, &span);
            }
            (new_target, new_value)
        };
        self.check_destructuring_assignment_leaves(&new_target, &new_value, span);
        Expression::Assignment {
            id: self.fresh_expression_id(),
            target: Box::new(new_target),
            value: Box::new(new_value),
            compound_operator: None,
            span,
        }
    }

    fn infer_destructuring_target(
        &mut self,
        target: Expression,
        expected: &Type,
        assignment_span: Span,
    ) -> Expression {
        if is_placeholder_identifier(&target) {
            let result = match target {
                Expression::Identifier {
                    id,
                    value,
                    span,
                    name_span,
                    resolution,
                    ..
                } => Expression::Identifier {
                    id,
                    value,
                    ty: expected.clone(),
                    span,
                    name_span,
                    resolution,
                },
                other => other,
            };
            self.record_value_use(&result, expected, Vec::new());
            return result;
        }
        match target {
            Expression::Tuple {
                id, elements, span, ..
            } => {
                self.infer_destructuring_tuple_target(id, elements, span, expected, assignment_span)
            }
            Expression::Literal {
                id,
                literal: Literal::Slice(elements),
                span,
                ..
            } => {
                self.infer_destructuring_slice_target(id, elements, span, expected, assignment_span)
            }
            Expression::StructCall {
                id,
                name,
                name_span,
                field_assignments,
                spread,
                resolution,
                span,
                ..
            } => self.infer_destructuring_struct_target(
                DestructuringStructTarget {
                    id,
                    name,
                    name_span,
                    field_assignments,
                    spread,
                    resolution,
                    span,
                },
                expected,
                assignment_span,
            ),
            other => self.infer_destructuring_place(other, expected, assignment_span),
        }
    }

    fn infer_destructuring_tuple_target(
        &mut self,
        id: ExpressionId,
        elements: Vec<Expression>,
        target_span: Span,
        expected: &Type,
        assignment_span: Span,
    ) -> Expression {
        let arity = elements.len();
        let expected_elements: Vec<Type> = match expected.resolve_in(&self.env).into_kind() {
            TypeKind::Tuple(expected_elements) if expected_elements.len() == arity => {
                expected_elements
            }
            _ => (0..arity).map(|_| self.new_type_var()).collect(),
        };
        let new_elements: Vec<Expression> = elements
            .into_iter()
            .zip(expected_elements)
            .map(|(element, expected_element)| {
                self.infer_destructuring_target(element, &expected_element, assignment_span)
            })
            .collect();
        let tuple_ty = Type::tuple(new_elements.iter().map(Expression::get_type).collect());
        self.unify(expected, &tuple_ty, &target_span);
        let result = Expression::Tuple {
            id,
            elements: new_elements,
            ty: tuple_ty,
            span: target_span,
        };
        self.record_value_use(&result, expected, Vec::new());
        result
    }

    fn infer_destructuring_slice_target(
        &mut self,
        id: ExpressionId,
        elements: Vec<Expression>,
        target_span: Span,
        expected: &Type,
        assignment_span: Span,
    ) -> Expression {
        let element_expected = match expected.resolve_in(&self.env).into_kind() {
            TypeKind::Array { element, .. } => element.resolve_in(&self.env),
            _ => self.new_type_var(),
        };
        let new_elements: Vec<Expression> = elements
            .into_iter()
            .map(|element| {
                self.infer_destructuring_target(element, &element_expected, assignment_span)
            })
            .collect();
        let array_ty: Type = TypeKind::Array {
            length: new_elements.len() as u64,
            element: Box::new(element_expected),
        }
        .into();
        self.unify(expected, &array_ty, &target_span);
        let result = Expression::Literal {
            id,
            literal: Literal::Slice(new_elements),
            ty: array_ty,
            span: target_span,
        };
        self.record_value_use(&result, expected, Vec::new());
        result
    }

    fn infer_destructuring_struct_target(
        &mut self,
        target: DestructuringStructTarget,
        expected: &Type,
        assignment_span: Span,
    ) -> Expression {
        let DestructuringStructTarget {
            id,
            name,
            name_span,
            field_assignments,
            spread,
            resolution,
            span: target_span,
        } = target;
        let recorded = if matches!(resolution, StructCallResolution::AnonymousStruct) {
            self.resolve_anonymous_destructuring_record(expected, target_span)
        } else {
            self.resolve_named_destructuring_record(&name, name_span, expected, target_span)
        };
        let record = match recorded {
            Ok(record) => record,
            Err(reported) => {
                return self.unresolved_destructuring_struct_target(
                    DestructuringStructTarget {
                        id,
                        name,
                        name_span,
                        field_assignments,
                        spread,
                        resolution,
                        span: target_span,
                    },
                    reported,
                    assignment_span,
                );
            }
        };
        let mut matched = FxHashSet::default();
        let new_field_assignments = self.infer_destructuring_struct_fields(
            &record,
            field_assignments,
            target_span,
            assignment_span,
            &mut matched,
        );
        if matches!(&spread, StructSpread::None) {
            let missing: Vec<String> = record
                .fields
                .iter()
                .filter(|field| !matched.contains(&field.name))
                .map(|field| field.name.to_string())
                .collect();
            if !missing.is_empty() {
                self.sink
                    .push(infer::pattern_missing_fields(&missing, target_span));
            }
        }
        let target_resolution = record
            .resolution
            .unwrap_or(StructCallResolution::AnonymousStruct);
        let result = Expression::StructCall {
            id,
            name,
            name_span,
            field_assignments: new_field_assignments,
            spread,
            resolution: target_resolution,
            ty: record.struct_ty,
            span: target_span,
        };
        self.record_value_use(&result, expected, Vec::new());
        result
    }

    fn infer_destructuring_struct_fields(
        &mut self,
        record: &DestructureRecord,
        field_assignments: Vec<StructFieldAssignment>,
        target_span: Span,
        assignment_span: Span,
        matched: &mut FxHashSet<EcoString>,
    ) -> Vec<StructFieldAssignment> {
        let available: Vec<String> = record
            .fields
            .iter()
            .map(|field| field.name.to_string())
            .collect();
        field_assignments
            .into_iter()
            .map(|assignment| {
                matched.insert(assignment.name.clone());
                let field_ty = match record
                    .fields
                    .iter()
                    .find(|field| field.name == assignment.name)
                {
                    Some(field) => {
                        if !field.public
                            && let Some(declaring) = &record.declaring
                            && let Some(package) =
                                self.other_package(declaring.as_str()).map(str::to_string)
                        {
                            self.sink.push(resolve::private_field_access(
                                &assignment.name,
                                declaring.as_str(),
                                &package,
                                assignment.name_span,
                            ));
                        }
                        if let Some(name_span) = field.name_span {
                            self.facts.add_usage(assignment.name_span, name_span);
                        }
                        self.record_field_selection(
                            FieldKey::Pattern(assignment.name_span),
                            &field.declared_ty,
                            &record.struct_ty,
                        );
                        field.field_ty.clone()
                    }
                    None => {
                        let reported = self.sink.report(infer::member_not_found(
                            &record.struct_ty,
                            &assignment.name,
                            target_span,
                            Some(&available),
                            None,
                            false,
                        ));
                        Type::error(reported)
                    }
                };
                let value =
                    self.infer_destructuring_target(*assignment.value, &field_ty, assignment_span);
                StructFieldAssignment {
                    name: assignment.name,
                    name_span: assignment.name_span,
                    value: Box::new(value),
                }
            })
            .collect()
    }

    fn unresolved_destructuring_struct_target(
        &mut self,
        target: DestructuringStructTarget,
        reported: ErrorReported,
        assignment_span: Span,
    ) -> Expression {
        let DestructuringStructTarget {
            id,
            name,
            name_span,
            field_assignments,
            spread,
            resolution,
            span: target_span,
        } = target;
        let error_ty = Type::error(reported);
        let fields = field_assignments
            .into_iter()
            .map(|assignment| {
                let value =
                    self.infer_destructuring_target(*assignment.value, &error_ty, assignment_span);
                StructFieldAssignment {
                    value: Box::new(value),
                    ..assignment
                }
            })
            .collect();
        Expression::StructCall {
            id,
            name,
            name_span,
            field_assignments: fields,
            spread,
            resolution,
            ty: error_ty,
            span: target_span,
        }
    }

    fn resolve_named_destructuring_record(
        &mut self,
        name: &str,
        name_span: Span,
        expected: &Type,
        span: Span,
    ) -> Result<DestructureRecord, ErrorReported> {
        let store = self.store;
        let Some(named) = self.named_struct(name) else {
            let reported = if let Some(error) =
                self.unsupported_go_name_error(self.store, name, span)
            {
                self.sink.report(error)
            } else if self.may_name_uninferred_export(self.store, name) {
                self.sink
                    .delay_error("a struct from a package that was not inferred has no diagnostic")
            } else if self.names_self_outside_impl(name) {
                self.sink.report(resolve::self_value_not_supported(span))
            } else {
                self.sink.report(resolve::struct_not_found(name, span))
            };
            return Err(reported);
        };
        self.track_name_usage(store, named.owner.written.symbol(), name, name_span);
        let (struct_ty, map) = self.instantiate(&named.definition.ty);
        self.unify(expected, &struct_ty, &span);
        let declaring = named.owner.target.clone();
        let resolution = StructCallResolution::Struct {
            name: named.owner.target.clone(),
            owner: named.owner.written.clone(),
        };
        let fields = named
            .fields
            .iter()
            .map(|field| record_field_info(field, &declaring, &struct_ty, &map, self))
            .collect();
        Ok(DestructureRecord {
            struct_ty,
            fields,
            declaring: Some(declaring),
            resolution: Some(resolution),
        })
    }

    fn resolve_anonymous_destructuring_record(
        &mut self,
        expected: &Type,
        span: Span,
    ) -> Result<DestructureRecord, ErrorReported> {
        let resolved = expected.resolve_in(&self.env);
        if let TypeKind::Struct(shape) = resolved.kind() {
            let fields = shape
                .fields
                .iter()
                .map(|field| DestructureRecordField {
                    name: field.name.clone(),
                    name_span: None,
                    declared_ty: field.ty.clone(),
                    field_ty: field.ty.resolve_in(&self.env),
                    public: true,
                })
                .collect();
            return Ok(DestructureRecord {
                struct_ty: resolved.clone(),
                fields,
                declaring: None,
                resolution: None,
            });
        }
        let TypeKind::Nominal { id, .. } = resolved.kind() else {
            return Err(self
                .sink
                .report(infer::anonymous_struct_pattern_requires_type(span)));
        };
        let id = id.clone();
        let store = self.store;
        let Some(definition) = store.get_definition(id.as_str()) else {
            return Err(self
                .sink
                .report(infer::anonymous_struct_pattern_requires_type(span)));
        };
        let DefinitionBody::Struct {
            fields: declared_fields,
            ..
        } = &definition.body
        else {
            return Err(self
                .sink
                .report(infer::anonymous_struct_pattern_requires_type(span)));
        };
        let (struct_ty, map) = self.instantiate(&definition.ty);
        self.unify(&resolved.shallow_demoted(), &struct_ty, &span);
        let fields = declared_fields
            .iter()
            .map(|field| record_field_info(field, &id, &struct_ty, &map, self))
            .collect();
        Ok(DestructureRecord {
            struct_ty,
            fields,
            declaring: Some(id),
            resolution: None,
        })
    }

    fn infer_destructuring_place(
        &mut self,
        target: Expression,
        expected: &Type,
        assignment_span: Span,
    ) -> Expression {
        let is_simple_target = matches!(&target, Expression::Identifier { .. });
        let new_target = if is_simple_target {
            self.with_use_context(UseContext::AssignmentTarget, |state| {
                state.infer_expression_at(
                    target,
                    Position::Value(expected),
                    Nesting::Operand,
                    AccessOperation::Store,
                )
            })
        } else {
            self.infer_expression_at(
                target,
                Position::Value(expected),
                Nesting::Operand,
                AccessOperation::Store,
            )
        };
        self.require_unadapted_value(&new_target);
        if self.access(&new_target).map_field {
            self.sink
                .push(infer::map_field_chain_assignment(assignment_span));
        }
        if let Some(kind) = self.access(&new_target).assignment_error {
            self.sink
                .push(infer::non_addressable_assignment(kind, assignment_span));
        }
        new_target
    }

    fn check_destructuring_assignment_leaves(
        &mut self,
        target: &Expression,
        value: &Expression,
        span: Span,
    ) {
        let mut checked_roots = FxHashSet::default();
        self.check_destructuring_target_leaves(target, value, span, &mut checked_roots);
    }

    fn check_destructuring_target_leaves(
        &mut self,
        target: &Expression,
        value: &Expression,
        span: Span,
        checked_roots: &mut FxHashSet<EcoString>,
    ) {
        match target {
            Expression::Tuple { elements, .. }
            | Expression::Literal {
                literal: Literal::Slice(elements),
                ..
            } => {
                for element in elements {
                    self.check_destructuring_target_leaves(element, value, span, checked_roots);
                }
            }
            Expression::StructCall {
                field_assignments, ..
            } => {
                for field in field_assignments {
                    self.check_destructuring_target_leaves(
                        &field.value,
                        value,
                        span,
                        checked_roots,
                    );
                }
            }
            _ if is_placeholder_identifier(target) => {}
            _ => self.check_destructuring_leaf(target, value, span, checked_roots),
        }
    }

    fn check_destructuring_leaf(
        &mut self,
        target: &Expression,
        value: &Expression,
        span: Span,
        checked_roots: &mut FxHashSet<EcoString>,
    ) {
        let (root, through_reference) = {
            let access = self.access(target);
            (access.root.clone(), access.through_reference)
        };
        if let Some((var_name, binding)) = root {
            if let Some(binding_id) = binding {
                if through_reference {
                    self.facts.mark_written_through(binding_id);
                } else if self.scopes.binding_crosses_function_boundary(&var_name) {
                    self.facts.mark_alias_mutated(binding_id);
                } else {
                    self.facts.mark_mutated_directly(binding_id);
                }
            }
            if checked_roots.insert(var_name.clone())
                && contains_stored_reference_to(value, &var_name)
            {
                self.sink.push(infer::self_reference_in_assignment(span));
            }
        }
        let rhs_is_ref = target.get_type().resolve_in(&self.env).is_ref();
        if self.access(target).assignment_error.is_none() {
            self.check_place_writable(target, span, rhs_is_ref);
        }
    }
}

struct DestructuringStructTarget {
    id: ExpressionId,
    name: EcoString,
    name_span: Span,
    field_assignments: Vec<StructFieldAssignment>,
    spread: StructSpread,
    resolution: StructCallResolution,
    span: Span,
}

struct DestructureRecordField {
    name: EcoString,
    name_span: Option<Span>,
    declared_ty: Type,
    field_ty: Type,
    public: bool,
}

struct DestructureRecord {
    struct_ty: Type,
    fields: Vec<DestructureRecordField>,
    declaring: Option<Symbol>,
    resolution: Option<StructCallResolution>,
}

fn record_field_info(
    field: &StructFieldDefinition,
    declaring: &Symbol,
    struct_ty: &Type,
    map: &SubstitutionMap,
    ctx: &InferCtx<'_>,
) -> DestructureRecordField {
    let field_ty = substitute(
        &ctx.field_type_through_owner(declaring.as_str(), &field.ty, struct_ty),
        map,
    )
    .resolve_in(&ctx.env);
    DestructureRecordField {
        name: field.name.clone(),
        name_span: Some(field.name_span),
        declared_ty: field.ty.clone(),
        field_ty,
        public: field.visibility.is_public(),
    }
}

fn is_destructuring_assignment_target(target: &Expression) -> bool {
    matches!(
        target,
        Expression::Tuple { .. }
            | Expression::Literal {
                literal: Literal::Slice(_),
                ..
            }
            | Expression::StructCall { .. }
    )
}
