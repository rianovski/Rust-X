//! Prototype of the Rust-X Inferred Ownership System (RFC-001).
//!
//! This crate works on a small, self-contained control-flow IR so the ownership
//! rules can be tested before the frontend and Core IR exist. It implements:
//!
//! - parameter mode inference (`read` / `write` / `own`) with a fixpoint over
//!   the call graph (RFC-001 §6.2),
//! - move-state dataflow with `MaybeMoved` at joins (§5.3),
//! - loans, regions and loan liveness (§5.4), in a location-insensitive form
//!   (regions are flow-insensitive sets of loans; liveness of references is
//!   flow-sensitive). This is sound but rejects some programs that full
//!   Polonius accepts (for example RFC-001 test P5),
//! - the access checks of the permission table (§5.3) and dangling checks.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub type Local = usize;
pub type BlockId = usize;

/// A place: a local followed by a field path, e.g. `x.0.2`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place {
    pub local: Local,
    pub path: Vec<u32>,
}

impl Place {
    pub fn local(local: Local) -> Self {
        Place {
            local,
            path: vec![],
        }
    }
    pub fn field(&self, f: u32) -> Self {
        let mut path = self.path.clone();
        path.push(f);
        Place {
            local: self.local,
            path,
        }
    }
    fn is_prefix_of(&self, other: &Place) -> bool {
        self.local == other.local && other.path.starts_with(&self.path)
    }
    /// Two places overlap if one is a prefix of the other.
    pub fn overlaps(&self, other: &Place) -> bool {
        self.is_prefix_of(other) || other.is_prefix_of(self)
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "_{}", self.local)?;
        for p in &self.path {
            write!(f, ".{p}")?;
        }
        Ok(())
    }
}

/// Permission lattice: `Read < Write < Own`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mode {
    Read,
    Write,
    Own,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorrowKind {
    Read,
    Write,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stmt {
    /// Assign a fresh value to a place (re-initialises it).
    Init(Place),
    /// Read a place directly through its owner.
    Read(Place),
    /// Write a place in place through its owner.
    Write(Place),
    /// Move out of `src` (and into `dst`, if any).
    Move { src: Place, dst: Option<Place> },
    /// Explicit drop.
    Drop(Place),
    /// `dst = read/write place`: create a loan stored in reference local `dst`.
    Borrow {
        dst: Local,
        kind: BorrowKind,
        place: Place,
    },
    /// `dst = src` for reference locals: the region of `src` flows into `dst`.
    CopyRef { dst: Local, src: Local },
    /// Use a reference (keeps its loans alive).
    UseRef(Local),
    /// Call a function; each argument is passed with the callee's parameter mode.
    Call { callee: usize, args: Vec<Place> },
    /// End of a local's scope: the value is dropped and storage invalidated.
    StorageDead(Local),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Terminator {
    Goto(Vec<BlockId>),
    /// Return, optionally a reference local.
    Return(Option<Local>),
}

#[derive(Debug, Clone)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub term: Terminator,
}

#[derive(Debug, Clone)]
pub struct Function {
    pub name: String,
    /// Parameter locals with an optional explicit mode.
    pub params: Vec<(Local, Option<Mode>)>,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorKind {
    UseOfMoved,
    MaybeMoved,
    ConflictingBorrow,
    DroppedWhileBorrowed,
    ReturnsLocalReference,
    ExplicitModeTooWeak,
    /// The same place is passed twice to one call and at least one of the
    /// parameters writes or takes it (`a.pay(a, 1)`).
    AliasedArguments,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnershipError {
    pub function: String,
    pub block: BlockId,
    pub stmt: usize,
    pub kind: ErrorKind,
    /// The place the error is about, when there is one.
    pub place: Option<Place>,
    pub message: String,
}

pub struct Program {
    pub fns: Vec<Function>,
}

#[derive(Debug)]
pub struct Analysis {
    /// Inferred mode per function per parameter.
    pub modes: Vec<Vec<Mode>>,
    pub errors: Vec<OwnershipError>,
}

pub fn analyze(program: &Program) -> Analysis {
    let modes = infer_modes(program);
    let mut errors = Vec::new();
    for (fi, f) in program.fns.iter().enumerate() {
        for (pi, (_, explicit)) in f.params.iter().enumerate() {
            if let Some(m) = explicit {
                let needed = required_mode(program, &modes, fi, pi);
                if needed > *m {
                    errors.push(OwnershipError {
                        function: f.name.clone(),
                        block: 0,
                        stmt: 0,
                        kind: ErrorKind::ExplicitModeTooWeak,
                        place: Some(Place::local(f.params[pi].0)),
                        message: format!(
                            "parameter {pi} is declared {m:?} but the body needs {needed:?}"
                        ),
                    });
                }
            }
        }
        errors.extend(check_function(&modes, f));
    }
    Analysis { modes, errors }
}

// ---------------------------------------------------------------------------
// Mode inference (RFC-001 §6.2)
// ---------------------------------------------------------------------------

/// The permission an access needs on its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    Write,
    Init,
    Consume,
    BorrowRead,
    BorrowWrite,
}

impl Access {
    fn mode(self) -> Mode {
        match self {
            Access::Read | Access::BorrowRead => Mode::Read,
            Access::Write | Access::Init | Access::BorrowWrite => Mode::Write,
            Access::Consume => Mode::Own,
        }
    }
}

fn mode_access(m: Mode) -> Access {
    match m {
        Mode::Read => Access::Read,
        Mode::Write => Access::Write,
        Mode::Own => Access::Consume,
    }
}

/// Accesses performed by a statement, given the current parameter modes.
fn accesses(stmt: &Stmt, modes: &[Vec<Mode>]) -> Vec<(Access, Place)> {
    match stmt {
        Stmt::Init(p) => vec![(Access::Init, p.clone())],
        Stmt::Read(p) => vec![(Access::Read, p.clone())],
        Stmt::Write(p) => vec![(Access::Write, p.clone())],
        Stmt::Move { src, dst } => {
            let mut v = vec![(Access::Consume, src.clone())];
            if let Some(d) = dst {
                v.push((Access::Init, d.clone()));
            }
            v
        }
        Stmt::Drop(p) => vec![(Access::Consume, p.clone())],
        Stmt::Borrow { kind, place, .. } => vec![(
            match kind {
                BorrowKind::Read => Access::BorrowRead,
                BorrowKind::Write => Access::BorrowWrite,
            },
            place.clone(),
        )],
        Stmt::Call { callee, args } => args
            .iter()
            .enumerate()
            .map(|(i, a)| (mode_access(modes[*callee][i]), a.clone()))
            .collect(),
        Stmt::CopyRef { .. } | Stmt::UseRef(_) | Stmt::StorageDead(_) => vec![],
    }
}

fn required_mode(program: &Program, modes: &[Vec<Mode>], fi: usize, pi: usize) -> Mode {
    let f = &program.fns[fi];
    let local = f.params[pi].0;
    let mut m = Mode::Read;
    for b in &f.blocks {
        for s in &b.stmts {
            for (a, p) in accesses(s, modes) {
                if p.local == local {
                    m = m.max(a.mode());
                }
            }
        }
    }
    m
}

/// Infers parameter modes by iterating to a fixpoint. Modes only increase and
/// the lattice has height 3, so this terminates.
pub fn infer_modes(program: &Program) -> Vec<Vec<Mode>> {
    let mut modes: Vec<Vec<Mode>> = program
        .fns
        .iter()
        .map(|f| {
            f.params
                .iter()
                .map(|(_, m)| m.unwrap_or(Mode::Read))
                .collect()
        })
        .collect();
    loop {
        let mut changed = false;
        for fi in 0..program.fns.len() {
            for pi in 0..program.fns[fi].params.len() {
                if program.fns[fi].params[pi].1.is_some() {
                    continue; // explicit modes are a boundary
                }
                let m = required_mode(program, &modes, fi, pi);
                if m > modes[fi][pi] {
                    modes[fi][pi] = m;
                    changed = true;
                }
            }
        }
        if !changed {
            return modes;
        }
    }
}

// ---------------------------------------------------------------------------
// Per-function checking
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Loan {
    kind: BorrowKind,
    place: Place,
    at: (BlockId, usize),
}

fn predecessors(f: &Function) -> Vec<Vec<BlockId>> {
    let mut preds = vec![vec![]; f.blocks.len()];
    for (i, b) in f.blocks.iter().enumerate() {
        if let Terminator::Goto(succs) = &b.term {
            for &s in succs {
                preds[s].push(i);
            }
        }
    }
    preds
}

fn successors(b: &Block) -> &[BlockId] {
    match &b.term {
        Terminator::Goto(s) => s,
        Terminator::Return(_) => &[],
    }
}

/// Backward liveness of reference locals. Returns, for every statement,
/// the set of locals live *after* it.
fn ref_liveness(f: &Function) -> Vec<Vec<BTreeSet<Local>>> {
    let mut live_in: Vec<BTreeSet<Local>> = vec![BTreeSet::new(); f.blocks.len()];
    let mut after: Vec<Vec<BTreeSet<Local>>> = f
        .blocks
        .iter()
        .map(|b| vec![BTreeSet::new(); b.stmts.len()])
        .collect();
    loop {
        let mut changed = false;
        for bi in (0..f.blocks.len()).rev() {
            let b = &f.blocks[bi];
            let mut live: BTreeSet<Local> = BTreeSet::new();
            for &s in successors(b) {
                live.extend(live_in[s].iter().copied());
            }
            if let Terminator::Return(Some(r)) = b.term {
                live.insert(r);
            }
            for si in (0..b.stmts.len()).rev() {
                after[bi][si] = live.clone();
                match &b.stmts[si] {
                    Stmt::Borrow { dst, .. } => {
                        live.remove(dst);
                    }
                    Stmt::CopyRef { dst, src } => {
                        live.remove(dst);
                        live.insert(*src);
                    }
                    Stmt::UseRef(l) => {
                        live.insert(*l);
                    }
                    Stmt::StorageDead(l) => {
                        live.remove(l);
                    }
                    _ => {}
                }
            }
            if live != live_in[bi] {
                live_in[bi] = live;
                changed = true;
            }
        }
        if !changed {
            return after;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MoveState {
    Moved,
    Maybe,
}

type MoveMap = BTreeMap<Place, MoveState>;

fn join(a: &MoveMap, b: &MoveMap) -> MoveMap {
    let mut out = MoveMap::new();
    for k in a.keys().chain(b.keys()) {
        let s = match (a.get(k), b.get(k)) {
            (Some(MoveState::Moved), Some(MoveState::Moved)) => MoveState::Moved,
            _ => MoveState::Maybe,
        };
        out.insert(k.clone(), s);
    }
    out
}

fn conflicts(access: Access, loan: BorrowKind) -> bool {
    match access {
        Access::Read | Access::BorrowRead => loan == BorrowKind::Write,
        Access::Write | Access::Init | Access::Consume | Access::BorrowWrite => true,
    }
}

fn check_function(modes: &[Vec<Mode>], f: &Function) -> Vec<OwnershipError> {
    let mut errors = Vec::new();
    let mut err = |bi: usize, si: usize, kind: ErrorKind, place: &Place, message: String| {
        let e = OwnershipError {
            function: f.name.clone(),
            block: bi,
            stmt: si,
            kind,
            place: Some(place.clone()),
            message,
        };
        if !errors.contains(&e) {
            errors.push(e);
        }
    };

    let params: BTreeSet<Local> = f.params.iter().map(|(l, _)| *l).collect();

    // Loans and flow-insensitive regions.
    let mut loans: Vec<Loan> = Vec::new();
    let mut loan_at: BTreeMap<(BlockId, usize), usize> = BTreeMap::new();
    let mut region: BTreeMap<Local, BTreeSet<usize>> = BTreeMap::new();
    let mut flows: Vec<(Local, Local)> = Vec::new();
    for (bi, b) in f.blocks.iter().enumerate() {
        for (si, s) in b.stmts.iter().enumerate() {
            match s {
                Stmt::Borrow { dst, kind, place } => {
                    let id = loans.len();
                    loans.push(Loan {
                        kind: *kind,
                        place: place.clone(),
                        at: (bi, si),
                    });
                    loan_at.insert((bi, si), id);
                    region.entry(*dst).or_default().insert(id);
                }
                Stmt::CopyRef { dst, src } => flows.push((*src, *dst)),
                _ => {}
            }
        }
    }
    loop {
        let mut changed = false;
        for (src, dst) in &flows {
            let add: BTreeSet<usize> = region.get(src).cloned().unwrap_or_default();
            let entry = region.entry(*dst).or_default();
            for l in add {
                changed |= entry.insert(l);
            }
        }
        if !changed {
            break;
        }
    }
    let live_after = ref_liveness(f);
    let live_loans = |bi: usize, si: usize| -> BTreeSet<usize> {
        live_after[bi][si]
            .iter()
            .flat_map(|l| region.get(l).cloned().unwrap_or_default())
            .collect()
    };

    // Forward move-state dataflow.
    let preds = predecessors(f);
    let mut entry: Vec<Option<MoveMap>> = vec![None; f.blocks.len()];
    entry[0] = Some(MoveMap::new());
    let mut block_out: Vec<Option<MoveMap>> = vec![None; f.blocks.len()];
    let transfer = |state: &mut MoveMap, s: &Stmt| {
        for (a, p) in accesses(s, modes) {
            match a {
                Access::Init => state.retain(|q, _| !p.is_prefix_of(q)),
                Access::Consume => {
                    state.insert(p.clone(), MoveState::Moved);
                }
                _ => {}
            }
        }
        if let Stmt::StorageDead(l) = s {
            state.insert(Place::local(*l), MoveState::Moved);
        }
    };
    loop {
        let mut changed = false;
        for bi in 0..f.blocks.len() {
            let inp = if bi == 0 {
                Some(MoveMap::new())
            } else {
                preds[bi]
                    .iter()
                    .filter_map(|&p| block_out[p].clone())
                    .reduce(|a, b| join(&a, &b))
            };
            let Some(mut st) = inp else { continue };
            entry[bi] = Some(st.clone());
            for s in &f.blocks[bi].stmts {
                transfer(&mut st, s);
            }
            if block_out[bi].as_ref() != Some(&st) {
                block_out[bi] = Some(st);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Checks.
    for (bi, b) in f.blocks.iter().enumerate() {
        let Some(mut st) = entry[bi].clone() else {
            continue;
        };
        for (si, s) in b.stmts.iter().enumerate() {
            let live = live_loans(bi, si);
            let own_loan = loan_at.get(&(bi, si)).copied();

            for (a, p) in accesses(s, modes) {
                // use of moved / maybe moved (not for re-initialisation)
                if a != Access::Init {
                    for (q, ms) in &st {
                        if q.overlaps(&p) {
                            let (kind, word) = match ms {
                                MoveState::Moved => (ErrorKind::UseOfMoved, "has been moved"),
                                MoveState::Maybe => (ErrorKind::MaybeMoved, "may have been moved"),
                            };
                            err(bi, si, kind, &p, format!("use of {p}: {q} {word}"));
                        }
                    }
                }
                // conflicts with live loans
                for &l in &live {
                    if Some(l) == own_loan {
                        continue;
                    }
                    let loan = &loans[l];
                    if loan.place.overlaps(&p) && conflicts(a, loan.kind) {
                        err(
                            bi,
                            si,
                            ErrorKind::ConflictingBorrow,
                            &p,
                            format!(
                                "{a:?} of {p} while it is borrowed ({:?} loan at bb{}[{}])",
                                loan.kind, loan.at.0, loan.at.1
                            ),
                        );
                    }
                }
            }

            // one call must not receive overlapping places unless all are read
            if let Stmt::Call { callee, args } = s {
                for i in 0..args.len() {
                    for j in i + 1..args.len() {
                        let (mi, mj) = (modes[*callee][i], modes[*callee][j]);
                        if args[i].overlaps(&args[j]) && (mi != Mode::Read || mj != Mode::Read) {
                            err(
                                bi,
                                si,
                                ErrorKind::AliasedArguments,
                                &args[j],
                                format!(
                                    "{} is passed as {mi:?} and {mj:?} to the same call",
                                    args[j]
                                ),
                            );
                        }
                    }
                }
            }

            if let Stmt::StorageDead(local) = s {
                for &l in &live {
                    if loans[l].place.local == *local {
                        err(
                            bi,
                            si,
                            ErrorKind::DroppedWhileBorrowed,
                            &Place::local(*local),
                            format!("_{local} goes out of scope while still borrowed"),
                        );
                    }
                }
            }
            transfer(&mut st, s);
        }
        if let Terminator::Return(Some(r)) = b.term {
            for &l in region.get(&r).into_iter().flatten() {
                if !params.contains(&loans[l].place.local) {
                    err(
                        bi,
                        b.stmts.len(),
                        ErrorKind::ReturnsLocalReference,
                        &loans[l].place,
                        format!("returns a reference to local {}", loans[l].place),
                    );
                }
            }
        }
    }
    errors
}

#[cfg(test)]
mod tests;
