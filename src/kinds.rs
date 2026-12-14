//! Kinds: what a value may be, as a set, and what olang's operators make
//! of values of given kinds.
//!
//! Kind inference describes each value a program computes by the set of
//! kinds it may hold: a register written with an Int on one path and a
//! Float on another holds `INT | FLOAT`. Sets only grow as more of the
//! program is seen, so an inference that joins them converges. The JIT
//! infers its registers this way before it compiles a group of
//! functions; the rules here are the ones it uses, kept in one place so
//! that anything else reasoning about kinds agrees with it.
//!
//! The operator rules follow the bytecode VM's `execute_binary_op`: they
//! say which kinds a result can have when the operation succeeds. An
//! operation that raises (`"a" + 1`, `() < 2`) contributes no kind.

use crate::ast::BinaryOp;
use crate::ovm::value::ValueData;

/// A set of kinds. The empty set is "no value yet": a register nothing
/// has written, or the operands of an operation whose kinds are not
/// known so far.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Kinds(u16);

impl Kinds {
    pub const NONE: Kinds = Kinds(0);
    pub const INT: Kinds = Kinds(1);
    pub const BOOL: Kinds = Kinds(2);
    pub const UNIT: Kinds = Kinds(4);
    pub const FLOAT: Kinds = Kinds(8);
    /// A struct or record of any shape.
    pub const STRUCT: Kinds = Kinds(16);
    /// A list of any element kind and any layout.
    pub const LIST: Kinds = Kinds(32);
    pub const TUPLE: Kinds = Kinds(64);
    pub const STR: Kinds = Kinds(128);
    pub const RESULT: Kinds = Kinds(256);
    pub const MAP: Kinds = Kinds(512);

    pub const NUMBER: Kinds = Kinds(Self::INT.0 | Self::FLOAT.0);
    /// Every kind this set tracks.
    pub const ANY: Kinds = Kinds(
        Self::INT.0
            | Self::BOOL.0
            | Self::UNIT.0
            | Self::FLOAT.0
            | Self::STRUCT.0
            | Self::LIST.0
            | Self::TUPLE.0
            | Self::STR.0
            | Self::RESULT.0
            | Self::MAP.0,
    );

    pub const fn bits(self) -> u16 {
        self.0
    }

    pub const fn from_bits(bits: u16) -> Kinds {
        Kinds(bits & Self::ANY.0)
    }

    pub const fn union(self, other: Kinds) -> Kinds {
        Kinds(self.0 | other.0)
    }

    pub const fn intersection(self, other: Kinds) -> Kinds {
        Kinds(self.0 & other.0)
    }

    pub const fn without(self, other: Kinds) -> Kinds {
        Kinds(self.0 & !other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Whether every kind in `other` is in this set.
    pub const fn contains(self, other: Kinds) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether the two sets share a kind.
    pub const fn overlaps(self, other: Kinds) -> bool {
        self.0 & other.0 != 0
    }

    /// Whether the set holds exactly one kind.
    pub const fn is_single(self) -> bool {
        self.0 != 0 && self.0 & (self.0 - 1) == 0
    }

    /// The kind of a constant value. Kinds the set does not track (a
    /// function, a range, a native value) give the empty set.
    pub fn of_value(value: &ValueData) -> Kinds {
        match value {
            ValueData::Integer(_) => Kinds::INT,
            ValueData::Boolean(_) => Kinds::BOOL,
            ValueData::Unit => Kinds::UNIT,
            ValueData::Float(_) => Kinds::FLOAT,
            ValueData::String(_) => Kinds::STR,
            ValueData::List(_)
            | ValueData::IntList(_)
            | ValueData::FloatList(_)
            | ValueData::AstList(_) => Kinds::LIST,
            _ => Kinds::NONE,
        }
    }

    /// The name olang gives a single kind in its messages.
    pub fn name(self) -> Option<&'static str> {
        Some(match self {
            Kinds::INT => "Int",
            Kinds::BOOL => "Bool",
            Kinds::UNIT => "Unit",
            Kinds::FLOAT => "Float",
            Kinds::STRUCT => "Object",
            Kinds::LIST => "List",
            Kinds::TUPLE => "Tuple",
            Kinds::STR => "String",
            Kinds::RESULT => "Result",
            Kinds::MAP => "Map",
            _ => return None,
        })
    }
}

impl std::ops::BitOr for Kinds {
    type Output = Kinds;
    fn bitor(self, other: Kinds) -> Kinds {
        self.union(other)
    }
}

impl std::ops::BitOrAssign for Kinds {
    fn bitor_assign(&mut self, other: Kinds) {
        *self = self.union(other);
    }
}

impl std::ops::BitAnd for Kinds {
    type Output = Kinds;
    fn bitand(self, other: Kinds) -> Kinds {
        self.intersection(other)
    }
}

impl std::fmt::Debug for Kinds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_empty() {
            return write!(f, "Kinds(none)");
        }
        let names: Vec<&str> = (0..10)
            .map(|bit| Kinds(1 << bit))
            .filter(|k| self.contains(*k))
            .filter_map(Kinds::name)
            .collect();
        write!(f, "Kinds({})", names.join(" | "))
    }
}

/// The kinds `+ - * / %` give on numbers: Float when either side may be
/// a Float (an Int meeting a Float is promoted), Int when both sides may
/// be Ints. Non-number kinds on either side are ignored. A Float on one
/// side is enough to give a Float, so the answer does not wait for the
/// other side's kinds to be known.
pub fn arithmetic(lhs: Kinds, rhs: Kinds) -> Kinds {
    let mut out = Kinds::NONE;
    let (lhs, rhs) = (lhs & Kinds::NUMBER, rhs & Kinds::NUMBER);
    if (lhs | rhs).overlaps(Kinds::FLOAT) {
        out |= Kinds::FLOAT;
    }
    if lhs.overlaps(Kinds::INT) && rhs.overlaps(Kinds::INT) {
        out |= Kinds::INT;
    }
    out
}

/// The kinds a binary operation gives when its operands have the given
/// kinds and it does not raise.
///
/// `+` adds numbers and joins two Strings or two Lists (a String and a
/// number raise). Comparisons, `&&` and `||` give a Bool. `a ?? b` gives
/// `a`'s kinds without `()`, and `b`'s when `a` may be `()`. `@` is
/// defined by native values, so it may give anything.
pub fn binary(op: &BinaryOp, lhs: Kinds, rhs: Kinds) -> Kinds {
    match op {
        BinaryOp::Add => {
            let mut out = arithmetic(lhs, rhs);
            if lhs.overlaps(Kinds::STR) && rhs.overlaps(Kinds::STR) {
                out |= Kinds::STR;
            }
            if lhs.overlaps(Kinds::LIST) && rhs.overlaps(Kinds::LIST) {
                out |= Kinds::LIST;
            }
            out
        }
        BinaryOp::Subtract | BinaryOp::Multiply | BinaryOp::Divide | BinaryOp::Modulo => {
            arithmetic(lhs, rhs)
        }
        BinaryOp::Equal
        | BinaryOp::NotEqual
        | BinaryOp::LessThan
        | BinaryOp::LessThanEqual
        | BinaryOp::GreaterThan
        | BinaryOp::GreaterThanEqual
        | BinaryOp::And
        | BinaryOp::Or => {
            if lhs.is_empty() || rhs.is_empty() {
                Kinds::NONE
            } else {
                Kinds::BOOL
            }
        }
        BinaryOp::Coalesce => {
            let present = lhs.without(Kinds::UNIT);
            if lhs.overlaps(Kinds::UNIT) {
                present | rhs
            } else {
                present
            }
        }
        BinaryOp::MatMul => Kinds::ANY,
    }
}

/// The kinds unary minus gives: a number keeps its kind.
pub fn negate(operand: Kinds) -> Kinds {
    operand & Kinds::NUMBER
}

/// The kinds a call of a numeric builtin gives for numbers of the given
/// kinds, or None for a name this module has no rule for (or the wrong
/// number of arguments). Only the number cases are described: a String
/// passed to `to_int` is parsed, and that is not a number rule.
///
/// - `abs` keeps its argument's kind; `to_int` gives an Int and
///   `to_float` a Float.
/// - `clamp` gives a Float when any argument may be a Float, an Int when
///   every argument may be an Int.
/// - `math.floor`, `ceil`, `round` and `trunc` give an Int; `math.pow`
///   follows the arithmetic rule (two Ints give an Int); the rest of
///   `math`'s float functions give a Float, and its Int operations
///   (`math.wrapping_add` and the like) an Int.
pub fn call(name: &str, args: &[Kinds]) -> Option<Kinds> {
    let numbers: Vec<Kinds> = args.iter().map(|k| *k & Kinds::NUMBER).collect();
    Some(match (name, numbers.as_slice()) {
        ("abs", [a]) => *a,
        ("to_int", [_]) => Kinds::INT,
        ("to_float", [_]) => Kinds::FLOAT,
        ("clamp", [_, _, _]) => {
            let any = numbers.iter().fold(Kinds::NONE, |acc, k| acc | *k);
            let all = numbers.iter().fold(Kinds::NUMBER, |acc, k| acc & *k);
            (any & Kinds::FLOAT) | (all & Kinds::INT)
        }
        ("math.floor" | "math.ceil" | "math.round" | "math.trunc", [_]) => Kinds::INT,
        ("math.pow", [a, b]) => arithmetic(*a, *b),
        _ => {
            let float_math = crate::ovm::bytecode::BytecodeVm::FLOAT_MATH;
            let int_ops = crate::stdlib::math::INT_OPS;
            let fits = |table: &[(&str, usize)]| {
                table
                    .iter()
                    .any(|(n, arity)| *n == name && *arity == args.len())
            };
            if fits(float_math) {
                Kinds::FLOAT
            } else if fits(int_ops) {
                Kinds::INT
            } else {
                return None;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_promotes_and_keeps_ints() {
        assert_eq!(arithmetic(Kinds::INT, Kinds::INT), Kinds::INT);
        assert_eq!(arithmetic(Kinds::INT, Kinds::FLOAT), Kinds::FLOAT);
        assert_eq!(arithmetic(Kinds::NUMBER, Kinds::INT), Kinds::NUMBER);
        assert_eq!(arithmetic(Kinds::STR, Kinds::INT), Kinds::NONE);
    }

    #[test]
    fn binary_rules() {
        assert_eq!(binary(&BinaryOp::Add, Kinds::STR, Kinds::STR), Kinds::STR);
        assert_eq!(binary(&BinaryOp::Add, Kinds::STR, Kinds::INT), Kinds::NONE);
        assert_eq!(
            binary(&BinaryOp::Add, Kinds::LIST, Kinds::LIST),
            Kinds::LIST
        );
        assert_eq!(
            binary(&BinaryOp::Subtract, Kinds::LIST, Kinds::LIST),
            Kinds::NONE
        );
        assert_eq!(
            binary(&BinaryOp::LessThan, Kinds::INT, Kinds::FLOAT),
            Kinds::BOOL
        );
        assert_eq!(
            binary(&BinaryOp::Coalesce, Kinds::INT | Kinds::UNIT, Kinds::FLOAT),
            Kinds::NUMBER
        );
        assert_eq!(
            binary(&BinaryOp::Coalesce, Kinds::STR, Kinds::INT),
            Kinds::STR
        );
    }

    #[test]
    fn numeric_calls() {
        assert_eq!(call("abs", &[Kinds::FLOAT]), Some(Kinds::FLOAT));
        assert_eq!(
            call("clamp", &[Kinds::INT, Kinds::INT, Kinds::FLOAT]),
            Some(Kinds::FLOAT)
        );
        assert_eq!(
            call("clamp", &[Kinds::INT, Kinds::INT, Kinds::INT]),
            Some(Kinds::INT)
        );
        assert_eq!(call("math.round", &[Kinds::FLOAT]), Some(Kinds::INT));
        assert_eq!(
            call("math.pow", &[Kinds::INT, Kinds::INT]),
            Some(Kinds::INT)
        );
        assert_eq!(call("math.sqrt", &[Kinds::INT]), Some(Kinds::FLOAT));
        assert_eq!(
            call("math.wrapping_add", &[Kinds::INT, Kinds::INT]),
            Some(Kinds::INT)
        );
        assert_eq!(call("math.sqrt", &[Kinds::INT, Kinds::INT]), None);
        assert_eq!(call("println", &[Kinds::INT]), None);
    }

    #[test]
    fn set_operations() {
        assert!(Kinds::INT.is_single());
        assert!(!Kinds::NUMBER.is_single());
        assert!(!Kinds::NONE.is_single());
        assert!(Kinds::NUMBER.contains(Kinds::FLOAT));
        assert_eq!(Kinds::from_bits(u16::MAX), Kinds::ANY);
        assert_eq!(format!("{:?}", Kinds::NUMBER), "Kinds(Int | Float)");
    }
}
