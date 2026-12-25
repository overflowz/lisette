use crate::target::ir::bodies::{
    ElseArm, IfPlan, LoopId, LoopKind, LoopTransfer, LoweredBlock, LoweredStatement, Statement,
};

#[derive(Clone, Copy)]
enum Interception {
    None,
    Break,
    All,
}

impl Interception {
    fn intercepts_break(self) -> bool {
        !matches!(self, Interception::None)
    }

    fn intercepts_continue(self) -> bool {
        matches!(self, Interception::All)
    }

    fn with_break(self) -> Self {
        match self {
            Interception::None => Interception::Break,
            Interception::Break | Interception::All => self,
        }
    }
}

pub(in crate::lowering) fn legalize_source_loop(
    body: &mut LoweredBlock,
    target: LoopId,
    label: &str,
) {
    let mut legalizer = Legalizer::new(target, label);
    legalizer.walk_block(body, Interception::None);
}

pub(in crate::lowering) fn block_uses_label(block: &LoweredBlock, label: &str) -> bool {
    block
        .statements
        .iter()
        .any(|statement| statement_uses_label(&statement.kind, label))
}

fn statement_uses_label(statement: &LoweredStatement, label: &str) -> bool {
    match statement {
        LoweredStatement::Break(LoopTransfer::Labeled(target))
        | LoweredStatement::Continue(LoopTransfer::Labeled(target)) => target == label,
        LoweredStatement::If(plan) => {
            block_uses_label(&plan.then_body, label) || else_uses_label(&plan.else_arm, label)
        }
        LoweredStatement::Loop(plan) => block_uses_label(&plan.body, label),
        LoweredStatement::Block(body) => block_uses_label(body, label),
        LoweredStatement::Select(plan) => plan
            .arms
            .iter()
            .any(|arm| block_uses_label(arm.body(), label)),
        LoweredStatement::Switch(plan) => {
            plan.cases
                .iter()
                .any(|case| block_uses_label(&case.body, label))
                || plan
                    .default
                    .as_ref()
                    .is_some_and(|body| block_uses_label(body, label))
        }
        LoweredStatement::Break(_)
        | LoweredStatement::Continue(_)
        | LoweredStatement::Assign(_)
        | LoweredStatement::Return(_)
        | LoweredStatement::Const(_)
        | LoweredStatement::Async { .. }
        | LoweredStatement::Define(_)
        | LoweredStatement::VarDeclaration { .. }
        | LoweredStatement::Discard { .. }
        | LoweredStatement::ExpressionStatement { .. }
        | LoweredStatement::UnreachablePanic => false,
    }
}

fn else_uses_label(arm: &ElseArm, label: &str) -> bool {
    match arm {
        ElseArm::None => false,
        ElseArm::ElseIf(plan) => {
            block_uses_label(&plan.then_body, label) || else_uses_label(&plan.else_arm, label)
        }
        ElseArm::Else(body) => block_uses_label(body, label),
    }
}

struct Legalizer<'label> {
    target: LoopId,
    label: &'label str,
}

impl<'label> Legalizer<'label> {
    fn new(target: LoopId, label: &'label str) -> Self {
        Self { target, label }
    }

    fn walk_block(&mut self, block: &mut LoweredBlock, interception: Interception) {
        self.walk_statements(&mut block.statements, interception);
    }

    fn walk_statements(&mut self, statements: &mut [Statement], interception: Interception) {
        for statement in statements {
            self.walk_statement(&mut statement.kind, interception);
        }
    }

    fn resolve_transfer(&self, transfer: &mut LoopTransfer, intercepted: bool) {
        let LoopTransfer::Source(target) = transfer else {
            return;
        };
        if *target != self.target {
            return;
        }

        if intercepted {
            *transfer = LoopTransfer::Labeled(self.label.to_string());
        } else {
            *transfer = LoopTransfer::Unlabeled;
        }
    }

    fn walk_statement(&mut self, statement: &mut LoweredStatement, interception: Interception) {
        match statement {
            LoweredStatement::If(plan) => self.walk_if(plan, interception),
            LoweredStatement::Loop(plan) => {
                if matches!(
                    &plan.kind,
                    LoopKind::Generated { .. } | LoopKind::FoundFlagSearch
                ) {
                    self.walk_block(&mut plan.body, Interception::All);
                }
            }
            LoweredStatement::Block(body) => self.walk_block(body, interception),
            LoweredStatement::Break(target) => {
                self.resolve_transfer(target, interception.intercepts_break())
            }
            LoweredStatement::Continue(target) => {
                self.resolve_transfer(target, interception.intercepts_continue())
            }
            LoweredStatement::Assign(_)
            | LoweredStatement::Return(_)
            | LoweredStatement::Const(_)
            | LoweredStatement::Async { .. }
            | LoweredStatement::Define(_)
            | LoweredStatement::VarDeclaration { .. }
            | LoweredStatement::Discard { .. }
            | LoweredStatement::ExpressionStatement { .. }
            | LoweredStatement::UnreachablePanic => {}
            LoweredStatement::Select(plan) => {
                for arm in &mut plan.arms {
                    self.walk_block(arm.body_mut(), interception.with_break());
                }
            }
            LoweredStatement::Switch(plan) => {
                let case_interception = interception.with_break();
                for case in &mut plan.cases {
                    self.walk_block(&mut case.body, case_interception);
                }
                if let Some(body) = &mut plan.default {
                    self.walk_block(body, case_interception);
                }
            }
        }
    }

    fn walk_else(&mut self, arm: &mut ElseArm, interception: Interception) {
        match arm {
            ElseArm::None => {}
            ElseArm::ElseIf(plan) => self.walk_if(plan, interception),
            ElseArm::Else(body) => self.walk_block(body, interception),
        }
    }

    fn walk_if(&mut self, plan: &mut IfPlan, interception: Interception) {
        self.walk_block(&mut plan.then_body, interception);
        self.walk_else(&mut plan.else_arm, interception);
    }
}
