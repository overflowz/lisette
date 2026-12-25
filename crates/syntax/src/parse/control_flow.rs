use super::{MAX_TUPLE_ARITY, MultiValueReturn, Parser};
use crate::ast::{Expression, IfLetAlternative, Label, MatchArm, Span};
use crate::lex::TokenKind;
use crate::lex::TokenKind::*;
use crate::types::Type;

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

            if parser.is(Let) {
                return parser.parse_if_let_expression(start);
            }

            let condition = parser.parse_control_flow_header();
            let consequence = parser.parse_block_expression();

            let alternative = if !parser.advance_if(Else) {
                None
            } else if parser.is(If) {
                Some(parser.parse_if().into())
            } else {
                Some(parser.parse_block_expression().into())
            };

            Expression::If {
                id: parser.next_expression_id(),
                ty: Type::uninferred(),
                condition: condition.into(),
                consequence: consequence.into(),
                alternative,
                span: parser.span_from_offset(start.byte_offset),
            }
        }) {
            return result;
        }
        let span = self.span_from_token(self.current_token());
        self.resync_on_error();
        self.error_expression(span)
    }

    fn parse_if_let_expression(&mut self, start: crate::lex::Token) -> Expression {
        self.ensure(Let);

        let pattern = self.parse_pattern_allowing_or();
        self.ensure(Equal);
        let scrutinee = self.parse_control_flow_header();
        let consequence = self.parse_block_expression();

        let alternative = if self.is(Else) {
            let else_token = self.current_token();
            let else_span = Span::new(self.file_id, else_token.byte_offset, else_token.byte_length);
            self.next();
            let alt = if self.is(If) {
                self.parse_if()
            } else {
                self.parse_block_expression()
            };

            IfLetAlternative::Present {
                expression: alt.into(),
                else_span,
            }
        } else {
            IfLetAlternative::Absent
        };

        Expression::IfLet {
            id: self.next_expression_id(),
            pattern,
            scrutinee: scrutinee.into(),
            consequence: consequence.into(),
            alternative,
            ty: Type::uninferred(),
            span: self.span_from_offset(start.byte_offset),
        }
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

        if self.is(Let) {
            return self.parse_while_let(label, start);
        }

        let condition = self.parse_control_flow_header();
        let body = self.with_loop_label(label.as_ref(), |this| this.parse_block_expression());

        Expression::While {
            id: self.next_expression_id(),
            condition: condition.into(),
            body: body.into(),
            label,
            span: self.span_from_offset(start.byte_offset),
        }
    }

    fn parse_while_let(&mut self, label: Option<Label>, start: crate::lex::Token) -> Expression {
        self.ensure(Let);

        let pattern = self.parse_pattern_allowing_or();
        self.ensure(Equal);
        let scrutinee = self.parse_control_flow_header();
        let body = self.with_loop_label(label.as_ref(), |this| this.parse_block_expression());

        Expression::WhileLet {
            id: self.next_expression_id(),
            pattern,
            scrutinee: scrutinee.into(),
            body: body.into(),
            label,
            span: self.span_from_offset(start.byte_offset),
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
