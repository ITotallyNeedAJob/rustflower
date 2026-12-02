//! Expression and statement IR shared by structuring and printing.

#[derive(Debug, Clone, PartialEq)]
pub enum Const {
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    String(String),
    Class(String),
    Null,
    Bool(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Shl,
    Shr,
    UShr,
    And,
    Or,
    /// Short-circuit `||`, reconstructed from a branch diamond.
    CondOr,
    Xor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Ge,
    Gt,
    Le,
}

impl CmpOp {
    pub fn negate(self) -> Self {
        match self {
            Self::Eq => Self::Ne,
            Self::Ne => Self::Eq,
            Self::Lt => Self::Ge,
            Self::Ge => Self::Lt,
            Self::Gt => Self::Le,
            Self::Le => Self::Gt,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Const(Const),
    Local(u16),
    PostIncrement(u16),
    Field {
        owner: String,
        name: String,
        desc: String,
        is_static: bool,
        receiver: Option<Box<Expr>>,
    },
    ArrayLoad {
        array: Box<Expr>,
        index: Box<Expr>,
        desc: String,
    },
    ArrayLength(Box<Expr>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Cmp {
        op: CmpOp,
        left: Box<Expr>,
        right: Box<Expr>,
        /// Java `==` on references cannot use numeric comparison.
        reference: bool,
    },
    Truthy(Box<Expr>),
    Neg(Box<Expr>),
    BitNot(Box<Expr>),
    Cast {
        expr: Box<Expr>,
        ty: String,
    },
    InstanceOf {
        expr: Box<Expr>,
        ty: String,
    },
    New {
        ty: String,
        desc: String,
        args: Vec<Expr>,
    },
    NewArray {
        ty: String,
        dimensions: Vec<Expr>,
    },
    ArrayInitializer {
        ty: String,
        values: Vec<Expr>,
    },
    Invoke {
        owner: String,
        name: String,
        desc: String,
        args: Vec<Expr>,
        is_static: bool,
        receiver: Option<Box<Expr>>,
    },
    Lambda {
        owner: String,
        name: String,
        desc: String,
        sam_desc: String,
        kind: u8,
        captures: Vec<Expr>,
    },
    Ternary {
        condition: Box<Expr>,
        then: Box<Expr>,
        otherwise: Box<Expr>,
    },
    Raw(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum AssignTarget {
    Local(u16),
    Field {
        owner: String,
        name: String,
        desc: String,
        is_static: bool,
        receiver: Option<Box<Expr>>,
    },
    Array {
        array: Box<Expr>,
        index: Box<Expr>,
        desc: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Expression(Expr),
    Assign { target: AssignTarget, value: Expr },
    Increment { local: u16, delta: i32 },
    Return(Option<Expr>),
    Throw(Expr),
    MonitorEnter(Expr),
    MonitorExit(Expr),
    Nop,
}

#[derive(Debug, Clone)]
pub struct LocalInfo {
    pub index: u16,
    pub name: String,
    pub descriptor: String,
    pub signature: Option<String>,
    pub start_pc: u16,
    pub length: u16,
}

impl LocalInfo {
    pub fn active_at(&self, pc: u16) -> bool {
        pc >= self.start_pc && pc < self.start_pc.saturating_add(self.length)
    }
}
