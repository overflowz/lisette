use super::pratt::ExpressionContext;
use super::{MAX_TUPLE_ARITY, MultiValueReturn, Parser};
use crate::ast::{Expression, IfLetAlternative, Label, LetChainOperand, MatchArm, Span};
use crate::lex::TokenKind;
use crate::lex::TokenKind::*;
use crate::types::Type;

enum ParsedCondition {
    Expression(Box<Expression>),
    Chain(Vec<LetChainOperand>),
}

impl<'source> Parser<'source> {
    pub(super) fn parse_match(&mut self) -> Expression {
        let start = self.current_token();

        self.ensure(Match);

        let subject = self.parse_control_flow_header();

        self.ensure(LeftCurlyBrace);

        let mut arms = vec![];

        while self.is_not(RightCurlyBrace) {
            let start_position = self.stream.position;
            let arm = self.parse_match_arm();
            let block_bodied = arm.as_ref().is_some_and(|a| a.expression.is_block());
            if let Some(arm) = arm {
                arms.push(arm);
            }

            if block_bodied && !self.at_match_arm_terminator() {
                let span = self.span_from_token(self.stream.previous());
                self.error_match_arm_missing_comma(span);
                self.recover_to_comma_or(RightCurlyBrace);
            } else {
                self.expect_comma_or(RightCurlyBrace);
            }

            self.ensure_progress(start_position, RightCurlyBrace);
        }

        self.ensure(RightCurlyBrace);

        Expression::Match {
            id: self.next_expression_id(),
            ty: Type::uninferred(),
            subject: subject.into(),
            arms,
            span: self.span_from_offset(start.byte_offset),
        }
    }

    fn parse_match_arm(&mut self) -> Option<MatchArm> {
        if self.is(Imaginary) {
            self.track_coded_error(
                "Unsupported literal pattern",
                "unsupported_literal_pattern",
                "not allowed in a pattern",
                "Imaginary literals are not supported in patterns",
            );

            self.next();
            return None;
        }

        if !self.can_start_pattern() {
            self.track_error("expected pattern", "Match arms must start with a pattern.");
            return None;
        }

        let pattern = self.parse_pattern_allowing_or();

        let guard = if self.advance_if(If) {
            Some(Box::new(self.parse_expression()))
        } else {
            None
        };

        self.ensure(ArrowDouble);

        Some(MatchArm {
            pattern,
            guard,
            expression: Box::new(self.parse_assignment()),
        })
    }

    pub(super) fn parse_if(&mut self) -> Expression {
        let start = self.current_token();
        if let Some(result) = self.with_recursion(|parser| {
            parser.ensure(If);
            let condition = parser.parse_condition();
            let consequence = parser.parse_block_expression();
            let else_branch = parser.parse_else_branch();
            let else_span = else_branch.as_ref().map(|(_, span)| *span);
            let alternative = else_branch.map(|(alternative, _)| alternative);
            parser.build_if_expression(
                start.byte_offset,
                condition,
                consequence,
                alternative,
                else_span,
            )
        }) {
            return result;
        }
        let span = self.span_from_token(self.current_token());
        self.resync_on_error();
        self.error_expression(span)
    }

    fn parse_else_branch(&mut self) -> Option<(Expression, Span)> {
        if !self.is(Else) {
            return None;
        }
        let else_token = self.current_token();
        let else_span = Span::new(self.file_id, else_token.byte_offset, else_token.byte_length);
        self.next();
        let alternative = if self.is(If) {
            self.parse_if()
        } else {
            self.parse_block_expression()
        };
        Some((alternative, else_span))
    }

    fn build_if_expression(
        &mut self,
        start_offset: u32,
        condition: ParsedCondition,
        consequence: Expression,
        alternative: Option<Expression>,
        else_span: Option<Span>,
    ) -> Expression {
        match condition {
            ParsedCondition::Expression(condition) => Expression::If {
                id: self.next_expression_id(),
                ty: Type::uninferred(),
                condition,
                consequence: consequence.into(),
                alternative: alternative.map(Box::new),
                span: self.span_from_offset(start_offset),
            },
            ParsedCondition::Chain(operands) => self.build_if_let_expression(
                start_offset,
                operands,
                consequence,
                alternative,
                else_span,
            ),
        }
    }

    fn build_if_let_expression(
        &mut self,
        start_offset: u32,
        operands: Vec<LetChainOperand>,
        consequence: Expression,
        alternative: Option<Expression>,
        else_span: Option<Span>,
    ) -> Expression {
        let alternative = if_let_alternative(alternative, else_span);
        if operands.len() != 1 {
            return Expression::IfLetChain {
                id: self.next_expression_id(),
                operands,
                consequence: consequence.into(),
                alternative,
                ty: Type::uninferred(),
                span: self.span_from_offset(start_offset),
            };
        }
        let Some(LetChainOperand::Let {
            pattern, scrutinee, ..
        }) = operands.into_iter().next()
        else {
            unreachable!("single-operand let chain must be a let");
        };
        Expression::IfLet {
            id: self.next_expression_id(),
            pattern,
            scrutinee,
            consequence: consequence.into(),
            alternative,
            ty: Type::uninferred(),
            span: self.span_from_offset(start_offset),
        }
    }

    fn parse_condition(&mut self) -> ParsedCondition {
        if self.is(Let) {
            let first = self.parse_let_chain_operand();
            let mut operands = vec![first];
            self.parse_remaining_chain_operands(&mut operands);
            self.reject_or_in_let_chain();
            return ParsedCondition::Chain(operands);
        }

        let first = self.parse_condition_expression();
        if self.is(PipeDouble) && self.stream.peek_ahead(1).kind == Let {
            self.report_or_in_let_chain();
            self.recover_to_condition_end();
            return ParsedCondition::Expression(Box::new(first));
        }
        if !(self.is(AmpersandDouble) && self.stream.peek_ahead(1).kind == Let) {
            return ParsedCondition::Expression(Box::new(first));
        }
        let mut operands = vec![LetChainOperand::Boolean(Box::new(first))];
        self.parse_remaining_chain_operands(&mut operands);
        self.reject_or_in_let_chain();
        ParsedCondition::Chain(operands)
    }

    fn reject_or_in_let_chain(&mut self) {
        if self.is(PipeDouble) {
            self.report_or_in_let_chain();
            self.recover_to_condition_end();
        }
    }

    fn report_or_in_let_chain(&mut self) {
        let token = self.current_token();
        let span = Span::new(self.file_id, token.byte_offset, token.byte_length);
        self.track_coded_error_at(
            span,
            "`||` is not supported in let-chain conditions",
            "or_in_let_chain",
            "let conditions only combine operands with `&&`",
            "Use parentheses around the boolean expression, or combine the let condition with `&&`",
        );
    }

    fn recover_to_condition_end(&mut self) {
        let mut parentheses = 0i32;
        let mut brackets = 0i32;
        let mut braces = 0i32;

        while !self.at_eof() {
            let kind = self.current_token().kind;
            if parentheses == 0
                && brackets == 0
                && braces == 0
                && matches!(kind, LeftCurlyBrace | Semicolon | RightCurlyBrace)
            {
                break;
            }
            match kind {
                LeftParen => parentheses += 1,
                RightParen => parentheses = (parentheses - 1).max(0),
                LeftSquareBracket => brackets += 1,
                RightSquareBracket => brackets = (brackets - 1).max(0),
                LeftCurlyBrace => braces += 1,
                RightCurlyBrace if braces > 0 => braces -= 1,
                _ => {}
            }
            self.next();
        }
    }

    fn parse_remaining_chain_operands(&mut self, operands: &mut Vec<LetChainOperand>) {
        while self.is(AmpersandDouble) {
            self.next();
            operands.push(self.parse_chain_operand());
        }
    }

    fn parse_chain_operand(&mut self) -> LetChainOperand {
        if self.is(Let) {
            self.parse_let_chain_operand()
        } else {
            LetChainOperand::Boolean(Box::new(self.parse_chain_boolean_operand()))
        }
    }

    fn parse_let_chain_operand(&mut self) -> LetChainOperand {
        let start = self.current_token();
        self.ensure(Let);
        let pattern = self.parse_pattern_allowing_or();
        self.ensure(Equal);
        let scrutinee = self.pratt_parse(4, ExpressionContext::ControlFlowHeader);
        LetChainOperand::Let {
            pattern,
            scrutinee: Box::new(scrutinee),
            span: self.span_from_offset(start.byte_offset),
        }
    }

    fn parse_chain_boolean_operand(&mut self) -> Expression {
        self.pratt_parse(4, ExpressionContext::Condition)
    }

    pub(super) fn parse_return(&mut self, multi_value: MultiValueReturn) -> Expression {
        let start = self.current_token();

        self.ensure(Return);

        let expression = match self.current_token().kind {
            Semicolon | RightCurlyBrace => Expression::Unit {
                id: self.next_expression_id(),
                ty: Type::uninferred(),
                span: self.span_from_offset(start.byte_offset),
            },
            _ => self.parse_expression(),
        };

        let expression = if multi_value == MultiValueReturn::Recover && self.is(Comma) {
            self.recover_bare_multi_return(expression)
        } else {
            expression
        };

        Expression::Return {
            id: self.next_expression_id(),
            expression: expression.into(),
            ty: Type::uninferred(),
            span: self.span_from_offset(start.byte_offset),
        }
    }

    fn recover_bare_multi_return(&mut self, first: Expression) -> Expression {
        let comma = self.current_token();
        let mut elements = vec![first];

        while self.is(Comma) {
            self.next();
            if self.at_eof()
                || self.is(Semicolon)
                || self.is(RightCurlyBrace)
                || self.at_item_boundary()
                || self.newline_before_current()
            {
                break;
            }
            elements.push(self.parse_expression());
        }

        if elements.len() == 1 {
            self.track_coded_error_at(
                self.span_from_token(comma),
                "Trailing comma after return value",
                "return_trailing_comma",
                "unexpected trailing comma",
                "Remove the trailing comma after the return value.",
            );

            return elements.into_iter().next().expect("len is 1");
        }

        let span = elements[0].get_span().merge(
            elements
                .last()
                .expect("seeded with the first value")
                .get_span(),
        );

        if elements.len() > MAX_TUPLE_ARITY {
            self.error_tuple_arity(elements.len(), span);
        } else {
            let suggestion = format!(
                "return ({})",
                &self.source[span.byte_offset as usize..span.end() as usize]
            );

            self.error_bare_multi_return(span, &suggestion);
        }

        Expression::Tuple {
            id: self.next_expression_id(),
            elements,
            ty: Type::uninferred(),
            span,
        }
    }

    pub(super) fn parse_assert(&mut self) -> Expression {
        let start = self.current_token();

        self.ensure(Assert);

        if let Some(recovered) = self.try_macro_call("assert", start.byte_offset) {
            return recovered;
        }

        let expression = self.parse_expression();

        Expression::Assert {
            id: self.next_expression_id(),
            expression: expression.into(),
            ty: Type::uninferred(),
            span: self.span_from_offset(start.byte_offset),
        }
    }

    fn with_loop_label<T>(&mut self, label: Option<&Label>, f: impl FnOnce(&mut Self) -> T) -> T {
        let pushed = label.is_some();
        if let Some(label) = label {
            self.labels.push(label.name.to_string());
        }
        let result = f(self);
        if pushed {
            self.labels.pop();
        }
        result
    }

    pub(super) fn parse_labeled_loop(&mut self) -> Expression {
        let token = self.current_token();
        let label = Label {
            name: token.text.into(),
            span: self.span_from_token(token),
        };
        self.next();
        self.ensure(Colon);

        match self.current_token().kind {
            For => self.parse_for(Some(label)),
            While => self.parse_while(Some(label)),
            Loop => self.parse_loop(Some(label)),
            _ => unreachable!("labeled loop callers check the loop keyword"),
        }
    }

    pub(super) fn parse_for(&mut self, label: Option<Label>) -> Expression {
        let start = self.current_token();

        self.ensure(For);

        let mut_token = if self.is(Mut) {
            let token = self.current_token();
            self.next();
            Some(token)
        } else {
            None
        };

        let mut binding = self.parse_binding();
        if let Some(token) = mut_token {
            binding.mut_span = Some(Span::new(
                self.file_id,
                token.byte_offset,
                token.byte_length,
            ));
        }

        self.ensure(In_);

        let iterable = self.parse_control_flow_header();
        let body = self.with_loop_label(label.as_ref(), |this| this.parse_block_expression());

        Expression::For {
            id: self.next_expression_id(),
            binding: Box::new(binding),
            iterable: iterable.into(),
            body: body.into(),
            label,
            span: self.span_from_offset(start.byte_offset),
        }
    }

    pub(super) fn parse_while(&mut self, label: Option<Label>) -> Expression {
        let start = self.current_token();

        self.ensure(While);

        let condition = self.parse_condition();
        let body = self.with_loop_label(label.as_ref(), |this| this.parse_block_expression());
        self.build_while_expression(start.byte_offset, label, condition, body)
    }

    fn build_while_expression(
        &mut self,
        start_offset: u32,
        label: Option<Label>,
        condition: ParsedCondition,
        body: Expression,
    ) -> Expression {
        match condition {
            ParsedCondition::Expression(condition) => Expression::While {
                id: self.next_expression_id(),
                condition,
                body: body.into(),
                label,
                span: self.span_from_offset(start_offset),
            },
            ParsedCondition::Chain(operands) => {
                self.build_let_while_expression(start_offset, label, operands, body)
            }
        }
    }

    fn build_let_while_expression(
        &mut self,
        start_offset: u32,
        label: Option<Label>,
        operands: Vec<LetChainOperand>,
        body: Expression,
    ) -> Expression {
        if operands.len() != 1 {
            return Expression::WhileLetChain {
                id: self.next_expression_id(),
                operands,
                body: body.into(),
                label,
                span: self.span_from_offset(start_offset),
            };
        }
        let Some(LetChainOperand::Let {
            pattern, scrutinee, ..
        }) = operands.into_iter().next()
        else {
            unreachable!("single-operand let chain must be a let");
        };
        Expression::WhileLet {
            id: self.next_expression_id(),
            pattern,
            scrutinee,
            body: body.into(),
            label,
            span: self.span_from_offset(start_offset),
        }
    }

    pub(super) fn parse_loop(&mut self, label: Option<Label>) -> Expression {
        let start = self.current_token();

        self.ensure(Loop);
        let body = self.with_loop_label(label.as_ref(), |this| this.parse_block_expression());

        Expression::Loop {
            id: self.next_expression_id(),
            body: body.into(),
            label,
            ty: Type::uninferred(),
            span: self.span_from_offset(start.byte_offset),
        }
    }

    pub(super) fn parse_break(&mut self) -> Expression {
        let start = self.current_token();

        self.next();

        let label = match self.current_token() {
            token
                if token.kind == Identifier
                    && !self.newline_before_current()
                    && self.labels.iter().any(|label| label == token.text) =>
            {
                let token = self.current_token();
                self.next();
                Some(Label {
                    name: token.text.into(),
                    span: self.span_from_token(token),
                })
            }
            _ => None,
        };

        let value = match self.current_token().kind {
            Semicolon | RightCurlyBrace | Comma | EOF => None,
            _ if label.is_some()
                && (self.newline_before_current()
                    || !can_start_break_value(self.current_token().kind)) =>
            {
                None
            }
            _ => Some(Box::new(self.parse_expression())),
        };

        Expression::Break {
            id: self.next_expression_id(),
            value,
            label,
            span: self.span_from_offset(start.byte_offset),
        }
    }

    pub(super) fn parse_continue(&mut self) -> Expression {
        let start = self.current_token();

        self.next();

        let label = if self.is(Identifier) && !self.newline_before_current() {
            let token = self.current_token();
            self.next();
            Some(Label {
                name: token.text.into(),
                span: self.span_from_token(token),
            })
        } else {
            None
        };

        Expression::Continue {
            id: self.next_expression_id(),
            label,
            span: self.span_from_offset(start.byte_offset),
        }
    }
}

fn if_let_alternative(expression: Option<Expression>, else_span: Option<Span>) -> IfLetAlternative {
    match (expression, else_span) {
        (Some(expression), Some(else_span)) => IfLetAlternative::Present {
            expression: expression.into(),
            else_span,
        },
        (None, None) => IfLetAlternative::Absent,
        _ => unreachable!("an if-let alternative has an expression iff it has `else`"),
    }
}

fn can_start_break_value(kind: TokenKind) -> bool {
    matches!(
        kind,
        Integer
            | Imaginary
            | Boolean
            | Char
            | String
            | RawString
            | Float
            | FormatStringStart
            | LeftParen
            | LeftCurlyBrace
            | LeftSquareBracket
            | Identifier
            | Function
            | Match
            | If
            | Struct
            | Pipe
            | PipeDouble
            | Try
            | Recover
            | Select
            | Loop
            | DotDot
            | DotDotEqual
            | Minus
            | Bang
            | Caret
            | Ampersand
    )
}
