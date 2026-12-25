use crate::Planner;
use crate::lowering::patterns::matching::ArmBodyProvider;
use crate::lowering::statements::blocks::directed_at;
use crate::lowering::value_plans::value_plan::PlacePlan;
use crate::target::ir::bodies::{
    ElseArm, IfOrigin, IfPlan, LoopHeader, LoweredBlock, LoweredStatement, Statement, assign,
    define, with_setup,
};
use crate::target::ir::go_expression::GoUnaryOperator;
use crate::target::ir::local::GoIdentifier;
use crate::target::ir::values::GoExpression;
use syntax::ast::{Expression, IfLetAlternative, Label, LetChainOperand, MatchArm, Pattern};
use syntax::types::Type;

#[derive(Clone, Copy)]
pub(in crate::lowering) enum ChainSuccess<'a> {
    If {
        matched: Option<&'a GoIdentifier>,
        consequence: &'a Expression,
    },
    While {
        body: &'a Expression,
    },
}

impl ChainSuccess<'_> {
    fn expression(&self) -> &Expression {
        match self {
            Self::If { consequence, .. } => consequence,
            Self::While { body } => body,
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::lowering) enum ChainFailure {
    Empty,
    BreakLoop,
}

#[derive(Clone, Copy)]
pub(in crate::lowering) struct ChainTail<'a> {
    pub(in crate::lowering) rest: &'a [LetChainOperand],
    pub(in crate::lowering) success: ChainSuccess<'a>,
    pub(in crate::lowering) failure: ChainFailure,
}

struct LetChainStageProvider<'a> {
    rest: &'a [LetChainOperand],
    success: ChainSuccess<'a>,
    failure: ChainFailure,
}

impl<'arms, 'data> ArmBodyProvider<'arms> for LetChainStageProvider<'data> {
    fn lower(
        &mut self,
        planner: &mut Planner<'_>,
        _arms: &'arms [MatchArm],
        arm_index: usize,
        place: &PlacePlan,
    ) -> LoweredBlock {
        if arm_index == 0 {
            planner.lower_chain_tail(self.rest, self.success, self.failure, place)
        } else {
            planner.lower_chain_failure(self.failure)
        }
    }
}

impl Planner<'_> {
    pub(in crate::lowering) fn lower_while_let_chain_statement(
        &mut self,
        expression: &Expression,
        operands: &[LetChainOperand],
        body: &Expression,
        label: Option<&Label>,
    ) -> Vec<Statement> {
        let body = self.with_loop(None, label, |this| {
            this.lower_while_let_chain(operands, body)
        });
        directed_at(&self.facts, expression, body.statements)
    }

    pub(in crate::lowering) fn lower_if_let_chain_to_block(
        &mut self,
        operands: &[LetChainOperand],
        consequence: &Expression,
        alternative: &IfLetAlternative,
    ) -> LoweredBlock {
        self.lower_if_let_chain_to_place(operands, consequence, alternative, &PlacePlan::Statement)
    }

    pub(in crate::lowering) fn lower_if_let_chain_to_place(
        &mut self,
        operands: &[LetChainOperand],
        consequence: &Expression,
        alternative: &IfLetAlternative,
        place: &PlacePlan,
    ) -> LoweredBlock {
        if let IfLetAlternative::Absent = alternative {
            return self.lower_chain_tail(
                operands,
                ChainSuccess::If {
                    matched: None,
                    consequence,
                },
                ChainFailure::Empty,
                &PlacePlan::Statement,
            );
        }

        let matched = self.fresh_declared("matched");
        let mut statements = vec![define(matched.clone(), GoExpression::boolean(false))];
        let body = self.lower_chain_tail(
            operands,
            ChainSuccess::If {
                matched: Some(&matched),
                consequence,
            },
            ChainFailure::Empty,
            place,
        );
        statements.extend(body.statements);

        let fallback = alternative
            .expression()
            .expect("a present if-let chain alternative has an expression");
        let fallback = self.with_scope(|this| this.lower_block_to_place(fallback, place));
        let condition =
            GoExpression::unary(GoUnaryOperator::Not, GoExpression::identifier(matched));
        statements
            .push(LoweredStatement::If(IfPlan::plain(condition, fallback, ElseArm::None)).into());
        if place.is_return() {
            statements.push(LoweredStatement::UnreachablePanic.into());
        }
        LoweredBlock { statements }
    }

    pub(in crate::lowering) fn lower_while_let_chain(
        &mut self,
        operands: &[LetChainOperand],
        body: &Expression,
    ) -> LoweredBlock {
        let loop_body = self.lower_chain_tail(
            operands,
            ChainSuccess::While { body },
            ChainFailure::BreakLoop,
            &PlacePlan::Statement,
        );
        let plan = self
            .queries()
            .build_source_loop(LoopHeader::Infinite, loop_body);
        LoweredBlock {
            statements: vec![LoweredStatement::Loop(plan).into()],
        }
    }

    pub(in crate::lowering) fn lower_chain_tail(
        &mut self,
        operands: &[LetChainOperand],
        success: ChainSuccess<'_>,
        failure: ChainFailure,
        place: &PlacePlan,
    ) -> LoweredBlock {
        let Some((first, rest)) = operands.split_first() else {
            return self.lower_chain_success(success, place);
        };

        match first {
            LetChainOperand::Boolean(condition) => {
                let (setup, condition) = self.lower_if_condition(condition);
                let then_body = self.with_scope(|this| {
                    if rest.is_empty() {
                        this.lower_chain_success(success, place)
                    } else {
                        this.lower_chain_tail(rest, success, failure, place)
                    }
                });
                let else_arm = match failure {
                    ChainFailure::Empty => ElseArm::None,
                    ChainFailure::BreakLoop => ElseArm::block(self.lower_chain_failure(failure)),
                };
                LoweredBlock {
                    statements: with_setup(
                        setup,
                        LoweredStatement::If(IfPlan::pair_if(
                            condition,
                            then_body,
                            else_arm,
                            IfOrigin::User,
                        )),
                    ),
                }
            }
            LetChainOperand::Let {
                pattern,
                scrutinee,
                span,
            } => {
                if let Some(block) = self.try_lower_fused_let_chain_stage(
                    pattern,
                    scrutinee,
                    ChainTail {
                        rest,
                        success,
                        failure,
                    },
                    place,
                ) {
                    return block;
                }
                let placeholder = Expression::Unit {
                    id: scrutinee.id(),
                    ty: Type::unit(),
                    span: *span,
                };
                let arms = [
                    MatchArm {
                        pattern: pattern.clone(),
                        guard: None,
                        expression: Box::new(placeholder.clone()),
                    },
                    MatchArm {
                        pattern: Pattern::WildCard {
                            ty: Type::uninferred(),
                            span: *span,
                        },
                        guard: None,
                        expression: Box::new(placeholder),
                    },
                ];
                let mut arm_consumers: Vec<&Expression> =
                    rest.iter().map(LetChainOperand::expression).collect();
                arm_consumers.push(success.expression());
                let consumers = [arm_consumers, Vec::new()];
                let mut provider = LetChainStageProvider {
                    rest,
                    success,
                    failure,
                };
                self.lower_match_stage(scrutinee, &arms, &consumers, &mut provider, place)
            }
        }
    }

    fn lower_chain_success(
        &mut self,
        success: ChainSuccess<'_>,
        place: &PlacePlan,
    ) -> LoweredBlock {
        match success {
            ChainSuccess::If {
                matched,
                consequence,
            } => {
                let mut statements: Vec<Statement> = Vec::new();
                if let Some(matched) = matched {
                    statements.push(assign(
                        GoExpression::identifier(matched.clone()),
                        GoExpression::boolean(true),
                    ));
                }
                let body = self.with_scope(|this| this.lower_block_to_place(consequence, place));
                statements.extend(body.statements);
                LoweredBlock { statements }
            }
            ChainSuccess::While { body } => self.with_scope(|this| this.lower_block_as_body(body)),
        }
    }

    pub(in crate::lowering) fn lower_chain_failure(&self, failure: ChainFailure) -> LoweredBlock {
        match failure {
            ChainFailure::Empty => LoweredBlock {
                statements: Vec::new(),
            },
            ChainFailure::BreakLoop => LoweredBlock {
                statements: vec![LoweredStatement::Break(self.loop_transfer(None)).into()],
            },
        }
    }
}
