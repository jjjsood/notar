//! Refuses the forms that parse and are not evaluated.

use crate::{
    Argument, Construct, Expr, ExprKind, ItemTypeKind, PostfixKind, SequenceType, Span,
    StaticError, StaticErrorKind,
};

fn refused(construct: Construct, span: Span) -> Result<(), StaticError> {
    Err(StaticError {
        kind: StaticErrorKind::Unsupported(construct),
        span,
    })
}

/// A part of the tree still to be looked at.
enum Part<'a> {
    Expr(&'a Expr),
    Type(&'a SequenceType),
    Placeholder(Span),
}

/// The first refused construct of `expr` in reading order, an outer one before its operands.
/// The walk keeps its own stack, as the tree is many times as high as the text is nested.
pub(super) fn expression(expr: &Expr) -> Result<(), StaticError> {
    let mut pending = vec![Part::Expr(expr)];
    while let Some(part) = pending.pop() {
        let read = pending.len();
        match part {
            Part::Expr(expr) => look(expr, &mut pending)?,
            Part::Type(target) => sequence_type(target)?,
            Part::Placeholder(span) => refused(Construct::ArgumentPlaceholder, span)?,
        }
        // The first operand is popped first.
        pending[read..].reverse();
    }
    Ok(())
}

/// Refuses `expr` itself or appends its parts in reading order.
fn look<'a>(expr: &'a Expr, parts: &mut Vec<Part<'a>>) -> Result<(), StaticError> {
    match &expr.kind {
        ExprKind::Sequence(items)
        | ExprKind::Or(items)
        | ExprKind::And(items)
        | ExprKind::Union(items)
        | ExprKind::Path { steps: items, .. }
        | ExprKind::AxisStep {
            predicates: items, ..
        } => parts.extend(items.iter().map(Part::Expr)),
        ExprKind::For { bindings, body }
        | ExprKind::Let { bindings, body }
        | ExprKind::Quantified {
            bindings,
            satisfies: body,
            ..
        } => {
            parts.extend(bindings.iter().map(|binding| Part::Expr(&binding.value)));
            parts.push(Part::Expr(body));
        }
        ExprKind::If {
            condition,
            then,
            otherwise,
        } => parts.extend([condition, then, otherwise].map(|e| Part::Expr(e))),
        ExprKind::Comparison {
            left: first,
            right: second,
            ..
        }
        | ExprKind::Range {
            from: first,
            to: second,
        } => parts.extend([first, second].map(|e| Part::Expr(e))),
        ExprKind::Arithmetic { first, rest } => {
            parts.push(Part::Expr(first));
            parts.extend(rest.iter().map(|(_, operand)| Part::Expr(operand)));
        }
        ExprKind::IntersectExcept { first, rest } => {
            parts.push(Part::Expr(first));
            parts.extend(rest.iter().map(|(_, operand)| Part::Expr(operand)));
        }
        ExprKind::InstanceOf {
            operand,
            sequence_type,
        }
        | ExprKind::TreatAs {
            operand,
            sequence_type,
        } => parts.extend([Part::Expr(operand), Part::Type(sequence_type)]),
        ExprKind::CastableAs { operand, .. }
        | ExprKind::CastAs { operand, .. }
        | ExprKind::Unary { operand, .. } => parts.push(Part::Expr(operand)),
        ExprKind::Postfix { primary, postfixes } => {
            let applied = postfixes.iter().find_map(|postfix| match postfix.kind {
                PostfixKind::Predicate(_) => None,
                PostfixKind::Arguments(_) => Some((Construct::DynamicCall, postfix.span.end)),
                PostfixKind::Lookup(_) => Some((Construct::Lookup, postfix.span.end)),
            });
            if let Some((construct, end)) = applied {
                let start = expr.span.start;
                return refused(construct, Span { start, end });
            }
            parts.push(Part::Expr(primary));
            parts.extend(postfixes.iter().filter_map(|postfix| match &postfix.kind {
                PostfixKind::Predicate(predicate) => Some(Part::Expr(predicate)),
                _ => None,
            }));
        }
        ExprKind::Parenthesized(inner) => parts.extend(inner.as_deref().map(Part::Expr)),
        ExprKind::FunctionCall { arguments, .. } => {
            parts.extend(arguments.iter().map(|argument| match argument {
                Argument::Expr(argument) => Part::Expr(argument),
                Argument::Placeholder(span) => Part::Placeholder(*span),
            }));
        }
        ExprKind::Integer(_)
        | ExprKind::Decimal(_)
        | ExprKind::Double(_)
        | ExprKind::String(_)
        | ExprKind::Variable(_)
        | ExprKind::ContextItem => {}
        ExprKind::Concat(_) => return refused(Construct::StringConcatenation, expr.span),
        ExprKind::SimpleMap(_) => return refused(Construct::SimpleMap, expr.span),
        ExprKind::Arrow { .. } => return refused(Construct::Arrow, expr.span),
        ExprKind::NamedFunctionReference { .. } => {
            return refused(Construct::NamedFunctionReference, expr.span);
        }
        ExprKind::InlineFunction { .. } => return refused(Construct::InlineFunction, expr.span),
        ExprKind::MapConstructor(_) => return refused(Construct::MapConstructor, expr.span),
        ExprKind::SquareArray(_) | ExprKind::CurlyArray(_) => {
            return refused(Construct::ArrayConstructor, expr.span);
        }
        ExprKind::UnaryLookup(_) => return refused(Construct::UnaryLookup, expr.span),
    }
    Ok(())
}

/// As [`expression`], for the type tests of a sequence type.
pub(super) fn sequence_type(sequence_type: &SequenceType) -> Result<(), StaticError> {
    let Some(mut item) = sequence_type.item.as_deref() else {
        return Ok(());
    };
    while let ItemTypeKind::Parenthesized(inner) = &item.kind {
        item = inner;
    }
    match &item.kind {
        ItemTypeKind::Kind(_)
        | ItemTypeKind::AnyItem
        | ItemTypeKind::AtomicOrUnion(_)
        | ItemTypeKind::Parenthesized(_) => Ok(()),
        ItemTypeKind::AnyFunction | ItemTypeKind::Function { .. } => {
            refused(Construct::FunctionTest, item.span)
        }
        ItemTypeKind::AnyMap | ItemTypeKind::Map { .. } => refused(Construct::MapTest, item.span),
        ItemTypeKind::AnyArray | ItemTypeKind::Array(_) => refused(Construct::ArrayTest, item.span),
    }
}
